use crate::object::HandleAuthority;
use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::task::Waker;

use async_trait::async_trait;
use vespertine_abi::{
    AccessRights,
    HandleID,
    Invocation,
    NotificationOp,
    ProcSignal,
    ProcSignalSet,
    Signal,
    WaitOp,
};

use crate::executor::waiter::{
    AsyncWaiter,
    WaiterList,
};
use crate::object::help::RightsWrapper;
use crate::object::invoke::{
    InvocationError,
    InvokeContext,
};
use crate::object::obj::{
    KernelObject,
    ObjectWaitFuture,
};
use crate::sync::IrqTicketLock;

#[derive(Debug)]
pub struct NotificationReceiver {
    state: IrqTicketLock<ReceiverState>,
}

#[derive(Debug)]
pub struct NotificationClaim {
    pub(super) owner_handle: HandleID,
    pub(super) receiver: Arc<NotificationReceiver>,
}

#[derive(Debug)]
struct ReceiverState {
    pending: ProcSignalSet,
    caught: ProcSignalSet,
    released: bool,
    waiters: WaiterList,
}

impl NotificationReceiver {
    pub fn new(caught: ProcSignalSet) -> Self {
        let state =
            ReceiverState { pending: ProcSignalSet::EMPTY, caught: Self::catchable(caught), released: false, waiters: WaiterList::new() };
        Self { state: IrqTicketLock::new(state) }
    }

    fn catchable(signals: ProcSignalSet) -> ProcSignalSet { signals.without(ProcSignal::Kill) }

    /// returns and clears every pending request
    fn take(&self) -> Result<usize, InvocationError> {
        let mut state = self.state.lock();
        if !state.pending.is_empty() {
            let pending = core::mem::take(&mut state.pending);
            return Ok(pending.bits() as usize);
        }
        if state.released { Err(InvocationError::InvalidHandle) } else { Err(InvocationError::WouldBlock) }
    }

    /// replaces the caught set. pending requests that are no longer caught are discarded
    fn set_caught(&self, caught: ProcSignalSet) {
        let mut state = self.state.lock();
        state.caught = Self::catchable(caught);
        state.pending = state.pending.intersection(state.caught);
    }

    pub(super) fn release(&self) -> Vec<Waker> {
        let mut state = self.state.lock();
        state.released = true;
        state.waiters.take_wakers()
    }

    /// queues signal if the claimant catches it, none means the caller applies the default
    pub(super) fn post(&self, signal: ProcSignal) -> Option<Vec<Waker>> {
        let mut state = self.state.lock();
        if state.released || !state.caught.contains(signal) {
            return None;
        }
        let was_empty = state.pending.is_empty();
        state.pending = state.pending.with(signal);
        Some(if was_empty { state.waiters.take_wakers() } else { Vec::new() })
    }
}

#[async_trait]
impl KernelObject for NotificationReceiver {
    fn type_name(&self) -> &'static str { "NotificationReceiver" }

    fn current_signals(&self) -> Signal {
        let state = self.state.lock();
        if !state.pending.is_empty() || state.released { Signal::READABLE } else { Signal(0) }
    }

    fn register_waiter(&self, requested: Signal, waiter: &Arc<AsyncWaiter>, waker: &Waker) -> Result<(), InvocationError> {
        if requested != Signal::READABLE {
            return Err(InvocationError::UnsupportedOperation);
        };
        self.state.lock().waiters.register(waiter, waker);
        Ok(())
    }

    async fn invoke(&self, invocation: Invocation, authority: HandleAuthority, ctx: InvokeContext<'_>) -> Result<usize, InvocationError> {
        let rights = authority.rights;
        rights.err_if_no(AccessRights::READ)?;
        match invocation {
            Invocation::Notification(NotificationOp::TakeNotification) => self.take(),
            Invocation::Notification(NotificationOp::SetMask { signals }) => {
                self.set_caught(signals);
                Ok(0)
            },
            Invocation::Wait(WaitOp::One(signal)) if signal == Signal::READABLE => ctx.wait(ObjectWaitFuture::new(self, signal)).await,
            _ => Err(InvocationError::UnsupportedOperation),
        }
    }
}
