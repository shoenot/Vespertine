use crate::object::{take, take_buffer};
use crate::object::HandleAuthority;
use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::future::ready;
use core::task::Waker;

use async_trait::async_trait;
use vespertine_abi::{
    HandleID,
    Invocation,
    NotificationOp,
    ProcSignal,
    ProcSignalSet,
    Signal,
};

use crate::executor::waiter::{
    AsyncWaiter,
    WaiterList,
};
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
    fn take_into(&self, buffer_ptr: usize, ctx: InvokeContext<'_>) -> Result<usize, InvocationError> {
        let pending = {
            let state = self.state.lock();
            if state.pending.is_empty() {
                return if state.released { Err(InvocationError::InvalidHandle) } else { Ok(0) };
            }
            state.pending
        };
        unsafe { ctx.write_buffer(buffer_ptr, &pending.bits().to_le_bytes())? };
        let mut state = self.state.lock();
        state.pending = ProcSignalSet::from_bits_truncate(state.pending.bits() & !pending.bits());
        Ok(1)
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

    async fn invoke(&self, invocation: Invocation, _authority: HandleAuthority, ctx: InvokeContext<'_>) -> Result<usize, InvocationError> {
        match invocation {
            Invocation::Take { buffer_ptr, item_len, max, deadline_ns } => {
                take_buffer(ctx, buffer_ptr, item_len, size_of::<ProcSignalSet>(), max)?;
                take(self, ctx, deadline_ns, || ready(self.take_into(buffer_ptr, ctx))).await
            },
            Invocation::Notification(NotificationOp::SetMask { signals }) => {
                self.set_caught(signals);
                Ok(0)
            },
            Invocation::Wait(signal) if signal == Signal::READABLE => ctx.wait(ObjectWaitFuture::new(self, signal)).await,
            _ => Err(InvocationError::UnsupportedOperation),
        }
    }
}
