use alloc::format;
use alloc::sync::Arc;
use alloc::vec::Vec;
use alloc::task::Wake;
use core::sync::atomic::{
    AtomicUsize,
    Ordering,
};
use core::task::Waker;

use vespertine_abi::{
    AccessRights,
    DirectoryOp,
    HandleID,
    Invocation,
    NAMESPACE_BINDING_TREE,
    ProcManOp,
    VolumeOp,
};

use crate::object::InvocationResult;
use crate::object::invoke::InvokeContext;
use crate::object::vfs::{
    kernel_close,
    kernel_invoke,
};

pub(crate) struct WakeCounter(AtomicUsize);

impl WakeCounter {
    pub(crate) fn count(&self) -> usize { self.0.load(Ordering::Acquire) }
}

impl Wake for WakeCounter {
    fn wake(self: Arc<Self>) { self.wake_by_ref(); }

    fn wake_by_ref(self: &Arc<Self>) { self.0.fetch_add(1, Ordering::Relaxed); }
}

pub(crate) fn counting_waker() -> (Arc<WakeCounter>, Waker) {
    let counter = Arc::new(WakeCounter(AtomicUsize::new(0)));
    let waker = Arc::clone(&counter).into();
    (counter, waker)
}

/// where `disk_view` binds the boot volume
const DISK: &str = "/Volumes/Root";

/// a view holding the boot volume read-only at /Volumes/Root, the way Dawn's management view
/// does. the kernel's own root is the empty bootstrap view, so disk paths don't resolve there
pub(crate) async fn disk_view(pm: HandleID, volume: HandleID) -> HandleID {
    let ceiling = AccessRights::READ | AccessRights::EXECUTE | AccessRights::TRAVERSE | AccessRights::LIST;
    let ctx = InvokeContext::kernel();
    let tree = kernel_invoke(volume, Invocation::Volume(VolumeOp::Mount { ceiling }), ctx).await.expect("mount the boot volume");

    // one tree record: [handle u64][kind][here][path_len u16][below][path]
    let mut record = Vec::new();
    record.extend_from_slice(&(tree as u64).to_le_bytes());
    record.push(NAMESPACE_BINDING_TREE);
    record.push(ceiling.directory_operations().0);
    record.extend_from_slice(&(DISK.len() as u16).to_le_bytes());
    record.push(ceiling.0);
    record.extend_from_slice(DISK.as_bytes());

    let op = ProcManOp::CreateNamespace { bindings_ptr: record.as_ptr() as usize, bindings_len: record.len() };
    let view = kernel_invoke(pm, Invocation::ProcessManager(op), ctx).await.expect("create the diagnostics disk view");
    kernel_close(HandleID(tree)).expect("close the mounted tree");
    HandleID(view)
}

/// open `path` on the boot volume through a `disk_view`
pub(crate) async fn disk_open(view: HandleID, path: &str, rights: AccessRights) -> InvocationResult<HandleID> {
    let path = format!("{DISK}{path}");
    let op = DirectoryOp::Resolve { start: HandleID::NONE, path_ptr: path.as_ptr() as usize, path_len: path.len(), rights };
    kernel_invoke(view, Invocation::Directory(op), InvokeContext::kernel().with_kernel_buffers()).await.map(HandleID)
}
