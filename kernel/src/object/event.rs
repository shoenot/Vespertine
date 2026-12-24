use alloc::boxed::Box;
use alloc::sync::Arc;
use core::task::Waker;

use async_trait::async_trait;
use vespertine_abi::{
    Invocation,
    Signal,
};

use crate::executor::waiter::{
    AsyncWaiter,
    WaiterList,
    wake_all,
};
use crate::memory::pool::{
    PoolReservation,
    PoolState,
};
use crate::object::HandleAuthority;
use crate::object::invoke::{
    InvocationError,
    InvokeContext,
};
use crate::object::obj::{
    KernelObject,
    ObjectWaitFuture,
};
use crate::sync::IrqTicketLock;

pub(crate) const USER_SIGNALS: Signal = Signal(Signal::USER_0.0 | Signal::USER_1.0 | Signal::USER_2.0);

#[derive(Debug)]
struct EventState {
    signals: Signal,
    waiters: WaiterList,
}

#[derive(Debug)]
pub(crate) struct Event {
    state: IrqTicketLock<EventState>,
    _memory: PoolReservation,
}

impl Event {
    pub fn new(pool: &Arc<PoolState>) -> Result<Self, InvocationError> {
        Ok(Self {
            state: IrqTicketLock::new(EventState { signals: Signal(0), waiters: WaiterList::new() }),
            _memory: pool.reserve(size_of::<Self>())?,
        })
    }

    fn validate(signals: Signal) -> Result<(), InvocationError> {
        if signals.bits() & !USER_SIGNALS.bits() != 0 {
            return Err(InvocationError::InvalidArgument);
        }
        Ok(())
    }

    fn update(&self, set: Signal, clear: Signal) -> Result<(), InvocationError> {
        Self::validate(set)?;
        Self::validate(clear)?;
        let wakers = {
            let mut state = self.state.lock();
            let old = state.signals.bits();
            let new = (old & !clear.bits()) | set.bits();
            state.signals = Signal(new);
            if new & !old == 0 {
                return Ok(());
            }
            state.waiters.take_wakers()
        };
        wake_all(wakers);
        Ok(())
    }
}

#[async_trait]
impl KernelObject for Event {
    fn type_name(&self) -> &'static str { "Event" }

    fn current_signals(&self) -> Signal { self.state.lock().signals }

    fn register_waiter(&self, requested: Signal, waiter: &Arc<AsyncWaiter>, waker: &Waker) -> Result<(), InvocationError> {
        Self::validate(requested)?;
        self.state.lock().waiters.register(waiter, waker);
        Ok(())
    }

    async fn invoke(&self, invocation: Invocation, _authority: HandleAuthority, ctx: InvokeContext<'_>) -> Result<usize, InvocationError> {
        match invocation {
            Invocation::SetEvent { set, clear } => {
                self.update(set, clear)?;
                Ok(0)
            },
            Invocation::Wait(signals) => {
                Self::validate(signals)?;
                ctx.wait(ObjectWaitFuture::new(self, signals)).await
            },
            _ => Err(InvocationError::UnsupportedOperation),
        }
    }
}
