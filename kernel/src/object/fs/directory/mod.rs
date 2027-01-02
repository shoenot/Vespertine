use vespertine_abi::View;

use crate::object::fs::file::FileObj;
use crate::object::fs::watch::Changes;
use crate::object::vfs::FileDescription;
use crate::object::{
    HandleAuthority, HandleEntry, InvocationResult, KObj, reply,
};
use crate::storage::fs::backing::{
    CommitAt, Identity, Mount, RemoveKind,
};
mod backing;
use alloc::boxed::Box;
use alloc::collections::btree_map::BTreeMap;
use alloc::string::ToString;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::borrow::Borrow;
use core::str;

use async_trait::async_trait;
use vespertine_abi::op::DirectoryOp;
use vespertine_abi::packet::{
    KIND_ITEM,
    KIND_TYPE_DESCRIPTION,
    TYPE_FIRST_RECORD,
};
use vespertine_abi::{
    AccessRights,
    Delegation,
    DirEntryType,
    FileStat,
    FilesystemFlags,
    FilesystemKind,
    FsStats,
    HandleID,
    Invocation,
    ObjectType,
    STAT_DEVICE_INITRD,
};
use vpacket::packet::record::{
    Field,
    NUMBER,
    TEXT,
    encode_description,
    encode_record,
};
use vpacket::packet::{
    RecordDescriptor,
    ReplyBody,
    encode_item,
};

use crate::memory::PAGE_SIZE_4K;
use crate::object::invoke::output::{
    encode_file_stat,
    encode_fs_stat,
};
use crate::object::invoke::{
    InvocationError,
    InvokeContext,
};
use crate::object::ipc::stream::{
    write_list_frame,
    write_list_reply,
};
use crate::object::obj::KernelObject;
use crate::process::current_process;
use crate::storage::fs::backing::{
    NAME_MAX,
    Name,
};
use crate::sync::{
    RwLock,
    RwLockWriteGuard,
};

const DIR_ENTRY: RecordDescriptor = RecordDescriptor {
    id: TYPE_FIRST_RECORD,
    name: "vespertine.os.DirEntry",
    version: 1,
    fields: &[("name", TEXT), ("kind", NUMBER), ("next", NUMBER)],
};

const FILE_RIGHTS: AccessRights = AccessRights::READ.union(AccessRights::EXECUTE);

#[derive(Debug, Clone)]
struct Published {
    object: crate::object::KObj,
    rights: AccessRights,
    delegation: Delegation,
    id: Identity,
}

impl Published {
    fn new(entry: HandleEntry) -> Self {
        Self { object: entry.object, rights: entry.authority.rights, delegation: entry.authority.delegation, id: Arc::new(()) }
    }
}

#[derive(Debug, Clone)]
enum Child {
    Directory(Arc<Directory>),
    File(Arc<FileObj>),
    Object(Published),
    Mount(Mount),
}

#[derive(Debug)]
struct Entries {
    names: BTreeMap<Filename, Child>,
    removed: bool,
}

impl Entries {
    fn check_live(&self) -> InvocationResult<()> { if self.removed { Err(InvocationError::PathNotFound) } else { Ok(()) } }
}

/// one epoch for a whole tree, held for writing during an edit so a reader cannot sample a partial one
#[derive(Debug)]
struct TreeClock(RwLock<u64>);

impl TreeClock {
    fn begin_edit(&self, at: CommitAt) -> InvocationResult<RwLockWriteGuard<'_, u64>> {
        let epoch = self.0.write();
        if let CommitAt::Epoch(expected) = at &&
            *epoch != expected
        {
            return Err(InvocationError::StalePrecondition);
        }
        Ok(epoch)
    }
}

#[derive(Debug)]
pub struct Directory {
    clock: Arc<TreeClock>,
    entries: RwLock<Entries>,
    changes: Arc<Changes>,
}

#[derive(Debug, Eq, PartialEq, PartialOrd, Ord)]
pub struct Filename {
    pub name: Box<str>,
}

impl Borrow<str> for Filename {
    fn borrow(&self) -> &str { &self.name }
}

impl PartialEq<str> for Filename {
    fn eq(&self, other: &str) -> bool { &*self.name == other }
}

impl PartialOrd<str> for Filename {
    fn partial_cmp(&self, other: &str) -> Option<core::cmp::Ordering> { self.name.as_ref().partial_cmp(other) }
}

impl Filename {
    pub unsafe fn from_buffer(ctx: InvokeContext<'_>, ptr: usize, len: usize) -> Result<Self, InvocationError> {
        if len > NAME_MAX {
            return Err(InvocationError::NameTooLong);
        }
        let mut filename = [0u8; NAME_MAX];
        let name_bytes = &mut filename[..len];
        unsafe { ctx.read_buffer(ptr, name_bytes)? };
        Ok(Self { name: Box::from(str::from_utf8(name_bytes)?) })
    }
}

pub fn validate_child_name(name: &str) -> Result<(), InvocationError> { Name::new(name).map(|_| ()) }

#[async_trait]
impl KernelObject for Directory {
    async fn invoke(&self, invocation: Invocation, authority: HandleAuthority, ctx: InvokeContext<'_>) -> Result<usize, InvocationError> {
        match invocation {
            Invocation::Directory(DirectoryOp::Link { name, name_len, handle_id }) => {
                let filename = unsafe { Filename::from_buffer(ctx, name, name_len)? };
                let entry = publishable(ctx, handle_id)?;
                self.insert(Name::new(&filename.name)?, Child::Object(Published::new(entry)), CommitAt::HeldDirectory)?;
                Ok(0)
            },
            Invocation::Directory(DirectoryOp::Unlink { name, name_len }) => {
                let filename = unsafe { Filename::from_buffer(ctx, name, name_len)? };
                self.remove(Name::new(&filename.name)?, RemoveKind::File, CommitAt::HeldDirectory)?;
                Ok(0)
            },
            Invocation::Directory(DirectoryOp::Lookup { name, name_len }) => {
                let filename = unsafe { Filename::from_buffer(ctx, name, name_len)? };
                let (object, rights, delegation): (KObj, _, _) = match self.child(Name::new(&filename.name)?)? {
                    Child::Directory(_) | Child::Mount(_) => return Err(InvocationError::IsDirectory),
                    Child::File(file) => (Arc::new(FileDescription::new(file)), FILE_RIGHTS, Delegation::Inheritable),
                    Child::Object(item) => (item.object, item.rights, item.delegation),
                };
                let proc = current_process().ok_or(InvocationError::InvalidHandle)?;
                let granted = HandleAuthority::direct(rights, delegation.min(authority.delegation));
                Ok(proc.handles.write().insert_with_authority(object, granted).0)
            },
            Invocation::Directory(DirectoryOp::List { offset, sink, request_id }) => {
                self.list_contents(offset, ctx.handle(sink)?.object.clone(), request_id).await
            },
            Invocation::Describe { view: View::Stat, buffer_ptr, len } => {
                let stat = self.stat_value();

                unsafe { reply(ctx, buffer_ptr, len, &encode_file_stat(&stat)) }
            },
            Invocation::Describe { view: View::FsStats, buffer_ptr, len } => {
                let mut stat = FsStats::zeroed();
                stat.filesystem_kind = FilesystemKind::Ramfs;
                stat.flags = FilesystemFlags::READ_ONLY;
                unsafe { reply(ctx, buffer_ptr, len, &encode_fs_stat(&stat)) }
            },
            _ => Err(InvocationError::UnsupportedOperation),
        }
    }

    fn as_any(&self) -> &dyn core::any::Any { self }

    fn type_name(&self) -> &'static str { "Directory" }

    fn object_type(&self) -> ObjectType { ObjectType::Directory }
}

pub(crate) fn publishable(ctx: InvokeContext<'_>, handle: HandleID) -> InvocationResult<HandleEntry> {
    let source = ctx.handle(handle)?;
    let entry = source.transferred(source.authority.rights, AccessRights::new())?;
    if matches!(entry.object.object_type(), ObjectType::Directory | ObjectType::Symlink) {
        return Err(InvocationError::UnsupportedOperation);
    }
    Ok(entry)
}

impl Directory {
    pub fn new() -> Self { Self::in_tree(Arc::new(TreeClock(RwLock::new(0)))) }

    fn in_tree(clock: Arc<TreeClock>) -> Self {
        Self { clock, entries: RwLock::new(Entries { names: BTreeMap::new(), removed: false }), changes: Changes::new() }
    }

    fn check_live(&self) -> InvocationResult<()> { self.entries.read().check_live() }

    fn child(&self, name: Name<'_>) -> InvocationResult<Child> {
        self.entries.read().names.get(name.as_str()).cloned().ok_or(InvocationError::PathNotFound)
    }

    fn insert(&self, name: Name<'_>, child: Child, at: CommitAt) -> InvocationResult<()> {
        {
            let mut epoch = self.clock.begin_edit(at)?;
            let mut entries = self.entries.write();
            entries.check_live()?;
            if entries.names.contains_key(name.as_str()) {
                return Err(InvocationError::AlreadyExists);
            }
            entries.names.insert(Filename { name: Box::from(name.as_str()) }, child);
            *epoch += 1;
        }
        self.changes.advance();
        Ok(())
    }

    fn remove(&self, name: Name<'_>, kind: RemoveKind, at: CommitAt) -> InvocationResult<()> {
        let removed = {
            let mut epoch = self.clock.begin_edit(at)?;
            let mut entries = self.entries.write();
            match (entries.names.get(name.as_str()).ok_or(InvocationError::PathNotFound)?, kind) {
                (Child::File(_) | Child::Object(_), RemoveKind::File) => {},
                (Child::Directory(dir), RemoveKind::Directory) => {
                    let mut inner = dir.entries.write();
                    if !inner.names.is_empty() {
                        return Err(InvocationError::DirectoryNotEmpty);
                    }
                    inner.removed = true;
                },
                (Child::Directory(_), RemoveKind::File) => return Err(InvocationError::IsDirectory),
                (Child::Mount(_), _) => return Err(InvocationError::ResourceBusy),
                (Child::File(_) | Child::Object(_), RemoveKind::Directory) => return Err(InvocationError::NotDirectory),
            }
            *epoch += 1;
            entries.names.remove(name.as_str())
        };
        self.changes.advance();
        if let Some(Child::Directory(dir)) = removed {
            dir.changes.advance();
        }
        Ok(())
    }

    fn stat_value(&self) -> FileStat {
        FileStat {
            object_type: ObjectType::Directory as u32,
            mode: 0x4000 | 0o755,
            user: 0,
            _group: 0,
            inode: self as *const _ as u64,
            device: STAT_DEVICE_INITRD,
            size: 0 as u64,
            block_size: PAGE_SIZE_4K as u32,
            blocks: 0,
            nlink: 1,
            atime_sec: 0,
            atime_nsec: 0,
            mtime_sec: 0,
            mtime_nsec: 0,
            ctime_sec: 0,
            ctime_nsec: 0,
        }
    }

    async fn list_contents(&self, offset: usize, endpoint: crate::object::KObj, request_id: u32) -> Result<usize, InvocationError> {
        start_directory_list(endpoint, request_id, self.list_entries(offset)?)
    }

    fn list_entries(&self, offset: usize) -> InvocationResult<Vec<ListedEntry>> {
        let entries = self.entries.read();
        entries.check_live()?;
        Ok(entries
            .names
            .iter()
            .enumerate()
            .skip(offset)
            .map(|(index, (name, child))| {
                let kind = match child {
                    Child::Directory(_) | Child::Mount(_) => DirEntryType::Directory,
                    Child::Object(published) if published.object.object_type() == ObjectType::File => DirEntryType::File,
                    Child::Object(_) => DirEntryType::Object,
                    Child::File(_) => DirEntryType::File,
                };
                ListedEntry { name: name.name.to_string(), kind, next: index + 1 }
            })
            .collect())
    }

    pub(crate) fn attach(&self, name: Name<'_>, mount: Mount) -> InvocationResult<()> {
        self.insert(name, Child::Mount(mount), CommitAt::HeldDirectory)
    }

    pub fn add_file(&self, path: &str, bytes: &'static [u8]) -> InvocationResult<()> {
        match path.split_once('/') {
            Some((parent, rest)) => self.subdirectory(Name::new(parent)?)?.add_file(rest, bytes),
            None => self.insert(Name::new(path)?, Child::File(Arc::new(FileObj::new(bytes))), CommitAt::HeldDirectory),
        }
    }

    fn subdirectory(&self, name: Name<'_>) -> InvocationResult<Arc<Self>> {
        match self.child(name) {
            Ok(Child::Directory(dir)) => Ok(dir),
            Ok(_) => Err(InvocationError::NotDirectory),
            Err(InvocationError::PathNotFound) => {
                let dir = Arc::new(Self::in_tree(self.clock.clone()));
                self.insert(name, Child::Directory(dir.clone()), CommitAt::HeldDirectory)?;
                Ok(dir)
            },
            Err(error) => Err(error),
        }
    }
}

pub fn start_directory_list(endpoint: crate::object::KObj, request_id: u32, entries: Vec<ListedEntry>) -> Result<usize, InvocationError> {
    stream_directory_list(endpoint, request_id, entries, None)
}

pub(crate) async fn start_backing_list(
    endpoint: crate::object::KObj, request_id: u32, dir: DirRef, held: Rights, offset: usize,
) -> InvocationResult<usize> {
    let mut reader = DirectoryPages { dir, held, offset };
    let page = reader.page().await?;
    stream_directory_list(endpoint, request_id, page.entries, page.more.then_some(reader))
}

use crate::storage::fs::backing::{
    DirRef,
    ListedEntry,
    Page,
    Rights,
};
const LIST_PAGE: core::num::NonZeroUsize = core::num::NonZeroUsize::new(64).unwrap();

struct DirectoryPages {
    dir: DirRef,
    held: Rights,
    offset: usize,
}

impl DirectoryPages {
    async fn page(&mut self) -> InvocationResult<Page> {
        let page = self.dir.list(self.held, self.offset, LIST_PAGE).await?;
        let next = page.entries.last().map_or(self.offset, |entry| entry.next);
        if page.more && next <= self.offset {
            return Err(InvocationError::Io);
        }
        self.offset = next;
        Ok(page)
    }
}

fn stream_directory_list(
    endpoint: crate::object::KObj, request_id: u32, mut entries: Vec<ListedEntry>, mut rest: Option<DirectoryPages>,
) -> InvocationResult<usize> {
    let description = encode_description(DIR_ENTRY.id, DIR_ENTRY.name, DIR_ENTRY.version, DIR_ENTRY.fields)
        .map_err(|_| InvocationError::InvalidArgument)?;

    crate::executor::Executor::new().spawn(async move {
        let sink = endpoint.as_ref();
        if write_list_frame(sink, KIND_TYPE_DESCRIPTION, &description).await.is_err() {
            return;
        }

        loop {
            for ListedEntry { name, kind, next } in entries {
                let fields = [Field::Text(&name), Field::Number(kind as u64), Field::Number(next as u64)];
                let item = encode_record(DIR_ENTRY, &fields).and_then(|record| encode_item(request_id, &record));

                let payload = match item {
                    Ok(payload) => payload,
                    Err(_) => {
                        let code = core::num::NonZeroU32::new(vespertine_abi::SysError::InvalidEncoding as u32)
                            .expect("InvalidEncoding is a failure status");

                        let body = ReplyBody::Failure { code, message: "invalid directory record" };
                        let _ = write_list_reply(sink, request_id, body).await;
                        return;
                    },
                };

                if write_list_frame(sink, KIND_ITEM, &payload).await.is_err() {
                    return;
                }
            }

            let Some(mut reader) = rest.take() else { break };
            match reader.page().await {
                Ok(page) => {
                    entries = page.entries;
                    rest = page.more.then_some(reader);
                },
                Err(InvocationError::Terminating) => return,
                Err(error) => {
                    let code = core::num::NonZeroU32::new(vespertine_abi::SysError::from(error) as u32).unwrap();
                    let _ = write_list_reply(sink, request_id, ReplyBody::Failure { code, message: "directory listing failed" }).await;
                    return;
                },
            }
        }

        let _ = write_list_reply(sink, request_id, ReplyBody::Success(&[])).await;
    });

    Ok(0)
}
