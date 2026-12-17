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
    AccessRights, Delegation, FsStats, HandleID, Invocation, ObjectType, Signal, TIME_NOW, TIME_OMIT, UserID
};

use crate::executor::waiter::AsyncWaiter;
use crate::memory::vmo::{
    AnonymousVmo,
    FileVmo,
};
use crate::object::event::USER_SIGNALS;
use crate::object::handle::HandleTable;
use crate::object::invoke::{
    InvocationError,
    InvokeContext,
};

pub type KObj = Arc<dyn KernelObject>;

pub type InvocationResult<T, E = InvocationError> = core::result::Result<T, E>;

#[derive(Debug, Clone, Copy)]
pub enum TimeSet {
    Omit,
    Now,
    At(i64, i64),
}

impl TimeSet {
    pub fn from_wire(sec: i64, nsec: i64) -> InvocationResult<Self> {
        match nsec {
            TIME_NOW => Ok(Self::Now),
            TIME_OMIT => Ok(Self::Omit),
            0..1_000_000_000 => Ok(Self::At(sec, nsec)),
            _ => Err(InvocationError::InvalidArgument),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub enum FileMetadataChange {
    Permissions(u16),
    Owner(UserID),
    Times { accessed: TimeSet, modified: TimeSet },
}

#[async_trait]
pub trait KernelFile: KernelObject {
    async fn change_metadata(&self, change: FileMetadataChange) -> InvocationResult<()>;

    async fn fs_stats(&self) -> InvocationResult<FsStats> { Err(InvocationError::UnsupportedOperation) }

    async fn set_times(&self, atime_s: i64, atime_ns: i64, mtime_s: i64, mtime_ns: i64) -> InvocationResult<()> {
        Err(InvocationError::UnsupportedOperation)
    }
}

#[async_trait]
pub trait KernelObject: Send + Sync + Debug {
    async fn invoke(&self, invocation: Invocation, authority: HandleAuthority, ctx: InvokeContext<'_>) -> InvocationResult<usize>;

    fn type_name(&self) -> &'static str { "Unknown" }

    fn as_any(&self) -> &dyn core::any::Any { &() }

    fn current_signals(&self) -> Signal { Signal(0) }

    fn register_waiter(&self, _requested: Signal, _waiter: &Arc<AsyncWaiter>, _waker: &Waker) -> InvocationResult<()> {
        Err(InvocationError::UnsupportedOperation)
    }

    fn object_type(&self) -> ObjectType { ObjectType::Other }

    fn page_cache(&self) -> Option<Arc<FileVmo>> { None }

    async fn copy_file_into_vmo(&self, _offset: usize, _bytes: usize, _backing: &AnonymousVmo) -> InvocationResult<()> {
        Err(InvocationError::UnsupportedOperation)
    }

    /// return a restricted representation for transfer. 
    /// None means the original object can be shared unchanged
    fn project(&self, _mode: Delegation) -> InvocationResult<Option<KObj>> {
        Ok(None)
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
    type Output = InvocationResult<usize>;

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
    pub object: KObj,
    pub authority: HandleAuthority,
}

impl HandleEntry {
    pub fn new(object: KObj, authority: HandleAuthority) -> Self { Self { object, authority } }

    pub fn direct(object: KObj, rights: AccessRights) -> Self {
        Self::new(object, HandleAuthority::direct(rights, Delegation::Inheritable))
    }

    pub fn derive(&self, requested: HandleAuthority) -> InvocationResult<Self> {
        let authority = self.authority.require(requested)?;
        Ok(Self { object: self.object.clone(), authority })
    }

    pub fn attenuated(&self, rights: AccessRights, descendant_rights: AccessRights) -> InvocationResult<Self> {
        self.derive(HandleAuthority { rights, descendant_rights, delegation: self.authority.delegation })
    }


    pub fn transferred(&self, rights: AccessRights, descendant_rights: AccessRights) -> InvocationResult<Self> {
        self.for_transfer(rights, descendant_rights, Delegation::Explicit)
    }

    pub fn inherited(&self, rights: AccessRights, descendant_rights: AccessRights) -> InvocationResult<Self> {
        self.for_transfer(rights, descendant_rights, Delegation::Inheritable)
    }

    fn for_transfer(&self, rights: AccessRights, descendant_rights: AccessRights, mode: Delegation) -> InvocationResult<Self> {
        if !self.authority.delegation.permits(mode) {
            return Err(InvocationError::AccessDenied);
        }

        let mut entry = self.attenuated(rights, descendant_rights)?;
        if let Some(projected) = self.object.project(mode)? {
            entry.object = projected;
        }

        Ok(entry)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HandleAuthority {
    pub rights: AccessRights,
    pub descendant_rights: AccessRights,
    pub delegation: Delegation,
}

impl HandleAuthority {
    pub const fn local(rights: AccessRights) -> Self { Self::direct(rights, Delegation::Local) }

    pub const fn new(rights: AccessRights, descendant_rights: AccessRights, delegation: Delegation) -> Self {
        Self { rights, descendant_rights, delegation }
    }

    pub const fn direct(rights: AccessRights, delegation: Delegation) -> Self { Self::new(rights, AccessRights::new(), delegation) }

    pub fn require(self, requested: Self) -> InvocationResult<Self> {
        if !self.rights.contains(requested.rights) ||
            !self.descendant_rights.contains(requested.descendant_rights) ||
            !self.delegation.permits(requested.delegation) {
            return Err(InvocationError::AccessDenied);
        }
        Ok(requested)
    }

    pub fn limited_by(self, ceiling: Self) -> Self {
        Self {
            rights: self.rights & ceiling.rights,
            descendant_rights: self.descendant_rights & ceiling.descendant_rights,
            delegation: self.delegation.min(ceiling.delegation),
        }
    }

    pub const fn derived_object(self, rights: AccessRights) -> Self {
        Self::direct(rights, self.delegation)
    }
}

pub(crate) fn resolve_waitable(table: &HandleTable, handle: HandleID, signal: Signal) -> InvocationResult<KObj> {
    if signal.bits() & !Signal::all().bits() != 0 {
        return Err(InvocationError::InvalidArgument);
    }
    let mut required = AccessRights(0);
    if signal.contains(Signal::WRITABLE) {
        required = required.insert(AccessRights::WRITE);
    }
    if signal.contains(Signal::READABLE) || signal.contains(Signal::TERMINATED) ||
        (signal & USER_SIGNALS).bits() != 0 || signal.bits() == 0 {
        required = required.insert(AccessRights::READ);
    }
    let entry = table.resolve_entry(handle, required)?;
    if signal.contains(Signal::PEER_CLOSED)
        && !entry.authority.rights.contains(AccessRights::READ) 
        && !entry.authority.rights.contains(AccessRights::WRITE) {
        return Err(InvocationError::AccessDenied);
    }
    Ok(Arc::clone(&entry.object))
}
