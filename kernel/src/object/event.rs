use crate::object::HandleAuthority;
use alloc::boxed::Box;
use alloc::sync::Arc;
use core::task::Waker;

use async_trait::async_trait;
use vespertine_abi::{
    AccessRights,
    Invocation,
    Signal,
    WaitOp,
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

    fn set(&self, signals: Signal) -> Result<(), InvocationError> {
        Self::validate(signals)?;
        let wakers = {
            let mut state = self.state.lock();
            let newly_set = signals.bits() & !state.signals.bits();
            state.signals = signals;
            if newly_set == 0 {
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

    async fn invoke(&self, invocation: Invocation, authority: HandleAuthority, ctx: InvokeContext<'_>) -> Result<usize, InvocationError> {
        let rights = authority.rights;
        match invocation {
            Invocation::SetEvent { signals } => {
                rights.err_if_no(AccessRights::MUTATE)?;
                self.set(signals)?;
                Ok(0)
            },
            Invocation::Wait(WaitOp::One(signals)) => {
                rights.err_if_no(AccessRights::READ)?;
                Self::validate(signals)?;
                ctx.wait(ObjectWaitFuture::new(self, signals)).await
            },
            _ => Err(InvocationError::UnsupportedOperation),
        }
    }
}
