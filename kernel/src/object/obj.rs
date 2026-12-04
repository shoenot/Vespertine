use alloc::boxed::Box;
use alloc::sync::Arc;
use core::fmt::Debug;
use core::pin::Pin;
use core::task::{
    Context,
    Poll,
    Waker,
};

use async_trait::async_trait;
use vespertine_abi::{
    AccessRights,
    Invocation,
    ObjectType,
    Signal,
    UserID,
};

use crate::executor::waiter::AsyncWaiter;
use crate::memory::vmo::AnonymousVmo;
use crate::object::invoke::{
    InvocationError,
    InvokeContext,
};
use crate::security::permissions::FilePermissions;

#[async_trait]
pub trait KernelDirectory: Send + Sync {
    async fn lookup_child(&self, name: &str) -> Result<Arc<dyn KernelObject>, InvocationError>;

    async fn create_child_file(&self, _name: &str, _owner: UserID) -> Result<Arc<dyn KernelObject>, InvocationError> {
        Err(InvocationError::UnsupportedOperation)
    }

    async fn create_child_dir(&self, _name: &str, _owner: UserID) -> Result<Arc<dyn KernelObject>, InvocationError> {
        Err(InvocationError::UnsupportedOperation)
    }

    async fn link_child(&self, _name: &str, _object: Arc<dyn KernelObject>) -> Result<(), InvocationError> {
        Err(InvocationError::UnsupportedOperation)
    }

    async fn unlink_child(&self, _name: &str) -> Result<(), InvocationError> { Err(InvocationError::UnsupportedOperation) }

    async fn remove_child_dir(&self, _name: &str) -> Result<(), InvocationError> {
        Err(InvocationError::UnsupportedOperation)
    }

    async fn rename_child(&self, _name: &str, _destination: &dyn KernelObject, _destination_name: &str, _destination_rights: AccessRights) -> Result<(), InvocationError> {
        Err(InvocationError::UnsupportedOperation)
    }

    async fn validate_parent(&self, _parent: &dyn KernelObject) -> Result<(), InvocationError> {
        Ok(())
    }
}

#[derive(Debug, Clone, Copy)]
pub struct FileAccessSnapshot {
    pub permissions: FilePermissions,
    pub ownership_generation: u64,
}

#[derive(Debug, Clone, Copy)]
pub enum FileMetadataChange {
    Permissions(u16),
    Owner(UserID),
}

#[async_trait]
pub trait KernelFile: KernelObject {
    /// read permissions and the generation from the same committed state
    fn access_snapshot(&self) -> FileAccessSnapshot;

    /// a successful owner change publishes the new owner and generation together
    async fn change_metadata(&self, change: FileMetadataChange, opened_generation: u64) -> Result<(), InvocationError>;
}

#[async_trait]
pub trait KernelObject: Send + Sync + Debug {
    async fn invoke(&self, invocation: Invocation, calling_rights: AccessRights, ctx: InvokeContext<'_>) -> Result<usize, InvocationError>;

    fn type_name(&self) -> &'static str { "Unknown" }

    fn as_any(&self) -> &dyn core::any::Any { &() }

    fn current_signals(&self) -> Signal { Signal(0) }

    fn register_waiter(&self, _requested: Signal, _waiter: &Arc<AsyncWaiter>, _waker: &Waker) -> Result<(), InvocationError> {
        Err(InvocationError::UnsupportedOperation)
    }

    fn object_type(&self) -> ObjectType { ObjectType::Other }

    fn permissions(&self) -> Option<FilePermissions> { None }

    fn as_directory(&self) -> Option<&dyn KernelDirectory> { None }

    async fn copy_file_into_vmo(&self, _offset: usize, _bytes: usize, _backing: &AnonymousVmo) -> Result<(), InvocationError> {
        Err(InvocationError::UnsupportedOperation)
    }
}

pub fn matching_signals(current: Signal, requested: Signal) -> Signal { current & requested }

pub struct ObjectWaitFuture<'a> {
    object: &'a dyn KernelObject,
    requested: Signal,
    waiter: Arc<AsyncWaiter>,
}

impl<'a> ObjectWaitFuture<'a> {
    pub fn new(object: &'a dyn KernelObject, requested: Signal) -> Self { Self { object, requested, waiter: AsyncWaiter::new() } }
}

impl Drop for ObjectWaitFuture<'_> {
    fn drop(&mut self) { self.waiter.deactivate(); }
}

impl Future for ObjectWaitFuture<'_> {
    type Output = Result<usize, InvocationError>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.get_mut();

        if matching_signals(this.object.current_signals(), this.requested) != Signal(0) {
            return Poll::Ready(Ok(0));
        }

        if let Err(error) = this.object.register_waiter(this.requested, &this.waiter, cx.waker()) {
            return Poll::Ready(Err(error));
        }

        if matching_signals(this.object.current_signals(), this.requested) != Signal(0) {
            this.waiter.deactivate();
            Poll::Ready(Ok(0))
        } else {
            Poll::Pending
        }
    }
}

#[derive(Debug)]
pub struct HandleEntry {
    pub rights: AccessRights,
    pub object: Arc<dyn KernelObject>,
}
