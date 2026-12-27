//! Resolver diagnostics for authority that a refactor could quietly widen:
//! create slots and the empty directory bindings that hold a child's cwd.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec;
use core::any::Any;
use core::fmt;
use core::num::NonZeroUsize;
use core::sync::atomic::{
    AtomicU64,
    Ordering,
};

use async_trait::async_trait;
use vespertine_abi::{
    FileStat,
    Invocation,
    PathOp,
    UserID,
};

use super::*;
use crate::klogln;
use crate::object::invoke::InvokeContext;
use crate::object::{
    HandleAuthority,
    KernelObject,
};
use crate::storage::fs::backing::{
    AncestryClock, BackingDirectory, CommitAt, CreateKind, Page, RemoveKind, RenameOptions,
};
use crate::sync::RwLock;

const RW: R = R::READ.union(R::WRITE);
const OWNER: UserID = UserID(1);

pub(crate) async fn run() {
    klogln!(Info, "Test/Resolver", "A slot creates exactly its own name");
    test_slot_creates_one_name().await;
    klogln!(Info, "Test/Resolver", "A slot can't remove or rename");
    test_slot_cannot_remove_or_rename().await;
    klogln!(Info, "Test/Resolver", "Replay through a slot checks the file's identity");
    test_slot_replay_checks_identity().await;
    klogln!(Info, "Test/Resolver", "Empty directory bindings merge and hold a cwd");
    test_directory_binding().await;
}

/// a file in the fake directory: an identity and an object to hand out
#[derive(Debug)]
struct Blob;

#[async_trait]
impl KernelObject for Blob {
    async fn invoke(&self, _: Invocation, _: HandleAuthority, _: InvokeContext<'_>) -> Result<usize> { Err(Error::UnsupportedOperation) }

    fn object_type(&self) -> ObjectType { ObjectType::File }
}

/// a flat in-memory directory of files, enough to drive the resolver through a slot
struct MemState {
    epoch: AtomicU64,
    files: RwLock<BTreeMap<String, (Identity, KObj)>>,
}

impl fmt::Debug for MemState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { f.write_str("MemState") }
}

impl MemState {
    fn new(names: &[&str]) -> Arc<Self> {
        let state = Arc::new(Self { epoch: AtomicU64::new(0), files: RwLock::new(BTreeMap::new()) });
        for name in names {
            state.put(name);
        }
        state
    }

    /// (re)create `name` as a new file with a new identity
    fn put(&self, name: &str) {
        let id: Identity = Arc::new(());
        let object: KObj = Arc::new(Blob);
        self.files.write().insert(String::from(name), (id, object));
        self.epoch.fetch_add(1, Ordering::AcqRel);
    }

    fn has(&self, name: &str) -> bool { self.files.read().contains_key(name) }

    fn dir(self: &Arc<Self>) -> DirRef { Arc::new(MemDir(self.clone())) }
}

#[async_trait]
impl AncestryClock for MemState {
    async fn epoch(&self) -> Result<u64> { Ok(self.epoch.load(Ordering::Acquire)) }
}

#[derive(Debug)]
struct MemDir(Arc<MemState>);

impl MemDir {
    fn opened(&self, name: &str, available: Authority, request: OpenRequest) -> Result<BackingOpened> {
        let files = self.0.files.read();
        let (id, object) = files.get(name).ok_or(Error::PathNotFound)?;
        let rights = request.authorize(ObjectType::File, Authority::new(available.below & RW, NONE))?;
        Ok(BackingOpened {
            value: OpenValue::Object { id: id.clone(), description: object.clone(), delegation: Delegation::Inheritable },
            rights,
        })
    }
}

#[async_trait]
impl BackingDirectory for MemDir {
    fn as_any(&self) -> &dyn Any { self }

    fn clock(&self) -> ClockRef { self.0.clone() }

    async fn check_live(&self) -> Result<()> { Ok(()) }

    async fn authorize_directory(&self, available: Authority, request: OpenRequest) -> Result<Authority> {
        request.authorize(ObjectType::Directory, available)
    }

    async fn lookup(&self, name: Name<'_>, parent: Authority) -> Result<BackingEntry> {
        parent.here.err_if_no(R::TRAVERSE)?;
        let files = self.0.files.read();
        let (id, _) = files.get(name.as_str()).ok_or(Error::PathNotFound)?;
        Ok(BackingEntry::Object { id: id.clone(), kind: ObjectType::File })
    }

    async fn open_child(&self, name: Name<'_>, parent: Authority, request: OpenRequest) -> Result<BackingOpened> {
        parent.here.err_if_no(R::TRAVERSE)?;
        self.opened(name.as_str(), parent, request)
    }

    async fn stat(&self, _: Authority) -> Result<FileStat> { Err(Error::UnsupportedOperation) }

    async fn list(&self, _: Authority, _: usize, _: NonZeroUsize) -> Result<Page> { Err(Error::UnsupportedOperation) }

    async fn create(&self, name: Name<'_>, parent: Authority, kind: CreateKind, _: UserID, _: CommitAt) -> Result<BackingOpened> {
        parent.here.err_if_no(R::CREATE)?;
        if !matches!(kind, CreateKind::File) {
            return Err(Error::UnsupportedOperation);
        }
        if self.0.has(name.as_str()) {
            return Err(Error::AlreadyExists);
        }
        self.0.put(name.as_str());
        self.opened(name.as_str(), parent, OpenRequest::exact(None, Authority::new(parent.below & RW, NONE)))
    }

    async fn unlink(&self, name: Name<'_>, parent: Authority, _: RemoveKind, _: CommitAt) -> Result<()> {
        parent.here.err_if_no(R::REMOVE)?;
        self.0.files.write().remove(name.as_str()).ok_or(Error::PathNotFound)?;
        self.0.epoch.fetch_add(1, Ordering::AcqRel);
        Ok(())
    }

    // a slot must refuse before ever reaching the backing, so this answer would show it didn't
    async fn rename(
        &self, _: Name<'_>, _: Authority, _: &dyn BackingDirectory, _: Name<'_>, _: Authority, _: RenameOptions, _: CommitAt,
    ) -> Result<()> {
        Err(Error::UnsupportedOperation)
    }
}

fn at(path: &str) -> AbsolutePathBuf { AbsolutePathBuf::new(path).expect("test paths are valid") }

/// the same grant CheckedBinding::slot builds: TRAVERSE|CREATE on the directory, `rights` below
fn slot(path: &str, state: &Arc<MemState>, rights: R) -> Binding {
    let parent = Authority::new(R::TRAVERSE | R::CREATE, rights);
    let node = Arc::new(Node::Slot { dir: state.dir(), parent });
    let edge = Edge { node, volume: None, binding: None, ceiling: Authority::new(rights, rights), delegation: Delegation::Inheritable };
    Binding { at: at(path), source: BindingSource::Slot(SlotGrant(edge)) }
}

fn object(path: &str) -> Binding {
    let node = Arc::new(Node::Object { id: Arc::new(()), kind: ObjectType::File, description: Some(Arc::new(Blob)) });
    let edge = Edge { node, volume: None, binding: None, ceiling: Authority::new(RW, NONE), delegation: Delegation::Inheritable };
    Binding { at: at(path), source: BindingSource::Object(ObjectGrant(edge)) }
}

fn directory(path: &str) -> Binding { Binding { at: at(path), source: BindingSource::Directory } }

fn view(bindings: impl IntoIterator<Item = Binding>) -> NamespaceCap {
    let namespace = Namespace::build(bindings).expect("test views build");
    NamespaceCap { namespace, held: Authority::new(SYNTHETIC_OPS, ALL) }
}

/// the rights an open handed out, if it opened an object
fn object_rights(opened: &Result<Opened>) -> Option<R> {
    match opened {
        Ok(Opened::Object { rights, .. }) => Some(*rights),
        _ => None,
    }
}

fn file_request(rights: R) -> OpenRequest { OpenRequest::exact(None, Authority::new(rights, NONE)) }

async fn open_file(ns: &NamespaceCap, path: &str) -> Result<Opened> { ns.open(Start::Root, Path::new(path)?, file_request(RW)).await }

async fn edit(ns: &NamespaceCap, path: &str, change: PathOp) -> Result<Option<Opened>> {
    ns.edit(Start::Root, Path::new(path)?, change, OWNER).await
}

async fn test_slot_creates_one_name() {
    let state = MemState::new(&["secret"]);
    let ns = view([slot("/home/out.txt", &state, RW)]);

    // nothing there yet, and looking doesn't create it
    assert_eq!(open_file(&ns, "/home/out.txt").await.err(), Some(Error::PathNotFound));
    assert!(!state.has("out.txt"));

    let created = edit(&ns, "/home/out.txt", PathOp::CreateFile).await.expect("a slot creates its name");
    assert_eq!(object_rights(&created.ok_or(Error::PathNotFound)), Some(RW));
    assert!(state.has("out.txt"));

    // once created, the slot is that file
    assert_eq!(object_rights(&open_file(&ns, "/home/out.txt").await), Some(RW));
    assert_eq!(edit(&ns, "/home/out.txt", PathOp::CreateFile).await.err(), Some(Error::AlreadyExists));

    // the slot's directory is not reachable through it
    assert_eq!(open_file(&ns, "/home/secret").await.err(), Some(Error::PathNotFound));
    assert_eq!(edit(&ns, "/home/other", PathOp::CreateFile).await.err(), Some(Error::AccessDenied));
    assert!(edit(&ns, "/home/out.txt/../secret", PathOp::Unlink).await.is_err());
    assert!(!state.has("other") && state.has("secret"));

    // the slot's ceiling holds on the file that ends up there
    let read_only = view([slot("/home/secret", &state, R::READ)]);
    let opened = read_only.open(Start::Root, Path::new("/home/secret").unwrap(), file_request(RW)).await;
    assert_eq!(opened.err(), Some(Error::AccessDenied));
}

async fn test_slot_cannot_remove_or_rename() {
    let state = MemState::new(&[]);
    let ns = view([slot("/home/a", &state, RW), slot("/home/b", &state, RW)]);
    edit(&ns, "/home/a", PathOp::CreateFile).await.expect("a slot creates its name");

    assert_eq!(edit(&ns, "/home/a", PathOp::Unlink).await.err(), Some(Error::AccessDenied));
    let from = Path::new("/home/a").unwrap();
    let to = Path::new("/home/b").unwrap();
    assert_eq!(ns.rename(Start::Root, from, to, true).await, Err(Error::AccessDenied));
    assert!(state.has("a") && !state.has("b"));
}

async fn test_slot_replay_checks_identity() {
    let state = MemState::new(&[]);
    let ns = view([slot("/home/out.txt", &state, RW)]);
    let created = edit(&ns, "/home/out.txt", PathOp::CreateFile).await.unwrap().expect("create returns the file");

    let path = ns.object_path(&created).await.expect("the created file replays");
    assert_eq!(path.0.as_str(), "/home/out.txt");

    // same name, different file: a saved location must not follow the name to it
    state.put("out.txt");
    assert_eq!(ns.object_path(&created).await.err(), Some(Error::PathNotFound));
}

async fn test_directory_binding() {
    // merges with a binding beneath it, whichever is inserted first
    let ns = view([directory("/Users/Dev/Home"), object("/Users/Dev/x"), directory("/a"), object("/a/b")]);
    let _ = view([object("/c/d"), directory("/c"), directory("/c")]);

    // relative paths from a cwd held by an empty directory resolve like the caller's did
    let home = ns.open(Start::Root, Path::new("/Users/Dev/Home").unwrap(), directory_request(SYNTHETIC_OPS, NONE)).await;
    let home = home.expect("the cwd directory exists").directory().expect("and is a directory");
    let up = ns.open(Start::Cwd(&home), Path::new("../x").unwrap(), file_request(RW)).await;
    assert_eq!(object_rights(&up), Some(RW));
    let inside = ns.open(Start::Cwd(&home), Path::new("anything").unwrap(), file_request(RW)).await;
    assert_eq!(inside.err(), Some(Error::PathNotFound));

    // a directory grants nothing: no creating in it
    assert_eq!(edit(&ns, "/Users/Dev/Home/new", PathOp::CreateFile).await.err(), Some(Error::AccessDenied));

    // it can't sit on, under or at the root of the view
    for bindings in [vec![object("/f"), directory("/f")], vec![object("/f"), directory("/f/g")], vec![directory("/f"), object("/f")]] {
        assert_eq!(Namespace::build(bindings).err(), Some(Error::InvalidArgument));
    }
    assert_eq!(Namespace::build([directory("/")]).err(), Some(Error::InvalidArgument));
}
