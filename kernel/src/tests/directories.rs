use alloc::sync::Arc;
use alloc::vec;

use vespertine_abi::op::DirectoryOp;
use vespertine_abi::{
    ACCEPT_DIRECTORY,
    AccessRights as R,
    HandleID,
    Invocation,
    LinkPolicy,
    LocalOp,
    PathOp,
    Signal,
};

use super::support::counting_waker;
use crate::executor::waiter::AsyncWaiter;
use crate::klogln;
use crate::object::KObj;
use crate::object::fs::directory::Directory;
use crate::object::invoke::{
    InvocationError as Error,
    InvokeContext,
};
use crate::object::namespace::resolver::adapter::{
    BackingGrant,
    CheckedBinding,
    ProcessNamespace,
};
use crate::object::vfs::{
    kernel_close,
    kernel_invoke,
};
use crate::process::current_process;
use crate::storage::fs::backing::Rights;

const EDIT: R = R::TRAVERSE.union(R::LIST).union(R::CREATE).union(R::REMOVE);

pub(super) async fn run() {
    klogln!(Info, "Test/Directory", "Nested directories, publishing and watches");
    test_watched_tree().await;
}

async fn invoke(handle: HandleID, op: DirectoryOp) -> Result<usize, Error> {
    kernel_invoke(handle, Invocation::Directory(op), InvokeContext::kernel()).await
}

async fn edit(root: HandleID, path: &str, edit: PathOp) -> Result<usize, Error> {
    invoke(root, DirectoryOp::EditPath { start: HandleID::NONE, path_ptr: path.as_ptr() as usize, path_len: path.len(), edit }).await
}

async fn open_directory(root: HandleID, path: &str, rights: R) -> HandleID {
    let op = DirectoryOp::OpenAny {
        start: HandleID::NONE,
        path_ptr: path.as_ptr() as usize,
        path_len: path.len(),
        accept: ACCEPT_DIRECTORY,
        rights: R::new(),
        optional: R::new(),
        directory_rights: rights,
        directory_descendants: R::new(),
        links: LinkPolicy::Reject,
    };
    HandleID(invoke(root, op).await.expect("open test directory"))
}

async fn link(dir: HandleID, name: &str, handle_id: HandleID) -> Result<usize, Error> {
    invoke(dir, DirectoryOp::Link { name: name.as_ptr() as usize, name_len: name.len(), handle_id }).await
}

async fn unlink(dir: HandleID, name: &str) -> Result<usize, Error> {
    invoke(dir, DirectoryOp::Unlink { name: name.as_ptr() as usize, name_len: name.len() }).await
}

async fn list(watch: HandleID, sink: HandleID) -> Result<usize, Error> {
    invoke(watch, DirectoryOp::List { offset: 0, sink, request_id: 1 }).await
}

fn object(handle: HandleID) -> KObj { current_process().unwrap().handles.read().resolve(handle, R::new()).unwrap() }

async fn test_watched_tree() {
    let grant = BackingGrant::issued(&Arc::new(Directory::new()), None, Rights::new(EDIT, EDIT)).await.unwrap().into_entry();
    let tree = CheckedBinding::tree("/Tree", &grant, EDIT, EDIT).unwrap();
    let namespace = ProcessNamespace::build(vec![tree]).unwrap();
    let root = current_process().unwrap().handles.write().insert_entry(namespace);
    let ctx = InvokeContext::kernel();
    let event = HandleID(kernel_invoke(HandleID::LOCAL, Invocation::Local(LocalOp::CreateEvent), ctx).await.unwrap());
    let pair = kernel_invoke(HandleID::LOCAL, Invocation::Local(LocalOp::CreateSocketPair), ctx).await.unwrap();
    let (source, sink) = (HandleID(pair & 0xffff_ffff), HandleID(pair >> 32));

    for path in ["/Tree/Network", "/Tree/Network/Inner"] {
        kernel_close(HandleID(edit(root, path, PathOp::CreateDirectory).await.unwrap())).unwrap();
    }
    assert_eq!(edit(root, "/Tree/Network", PathOp::CreateDirectory).await, Err(Error::AlreadyExists));
    assert_eq!(edit(root, "/Tree/Network", PathOp::RemoveDirectory).await, Err(Error::DirectoryNotEmpty));
    assert_eq!(edit(root, "/Tree/Network", PathOp::Unlink).await, Err(Error::IsDirectory));

    let tree = open_directory(root, "/Tree", EDIT).await;
    let network = open_directory(root, "/Tree/Network", EDIT).await;
    let reader = open_directory(root, "/Tree/Network", R::TRAVERSE | R::LIST).await;
    assert_eq!(link(reader, "Link0", event).await, Err(Error::AccessDenied));

    let watch = HandleID(invoke(reader, DirectoryOp::Watch).await.unwrap());
    let watched = object(watch);
    let stale = || watched.current_signals() == Signal::READABLE;
    assert!(stale(), "a new watch has not seen anything");
    list(watch, sink).await.unwrap();
    assert!(!stale());

    let (wakes, waker) = counting_waker();
    let waiter = AsyncWaiter::new();
    watched.register_waiter(Signal::READABLE, &waiter, &waker).unwrap();
    link(tree, "Elsewhere", event).await.unwrap();
    assert!(!stale() && wakes.count() == 0, "a change in the parent woke the watch");

    link(network, "Link0", event).await.unwrap();
    link(network, "Link1", event).await.unwrap();
    assert_eq!(link(network, "Link1", event).await, Err(Error::AlreadyExists));
    assert!(stale());
    assert_eq!(wakes.count(), 1, "a burst of changes is one wakeup");
    list(watch, sink).await.unwrap();
    assert!(!stale());

    for name in ["Link0", "Link1"] {
        unlink(network, name).await.unwrap();
    }
    edit(root, "/Tree/Network/Inner", PathOp::RemoveDirectory).await.unwrap();
    list(watch, sink).await.unwrap();
    edit(root, "/Tree/Network", PathOp::RemoveDirectory).await.unwrap();
    assert!(stale(), "removing the directory must wake its watchers");
    assert_eq!(list(watch, sink).await, Err(Error::PathNotFound));
    assert_eq!(link(network, "Link0", event).await, Err(Error::PathNotFound));

    for handle in [watch, reader, network, tree, source, sink, event, root] {
        kernel_close(handle).unwrap();
    }
}
