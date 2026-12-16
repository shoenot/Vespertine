use crate::object::HandleAuthority;
use alloc::boxed::Box;
use alloc::sync::Arc;
use core::task::Waker;

use async_trait::async_trait;
use vespertine_abi::{
    AccessRights,
    Invocation,
    Signal,
    ThreadOp,
    WaitOp,
};

use crate::cpu::current_core_mut;
use crate::executor::waiter::{
    AsyncWaiter,
    WaiterList,
    wake_all,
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
use crate::sched::dispatch::request_thread_termination;
use crate::sched::{
    Thread,
    ThreadPin,
};
use crate::sync::IrqTicketLock;

#[derive(Debug)]
struct LiveTcb(*mut Thread);

unsafe impl Send for LiveTcb {}

#[derive(Debug)]
pub struct ThreadObject {
    tid: usize,
    live: IrqTicketLock<Option<LiveTcb>>,
    completion: IrqTicketLock<ThreadCompletion>,
}

#[derive(Debug)]
struct ThreadCompletion {
    exit_code: Option<u32>,
    waiters: WaiterList,
}

impl ThreadObject {
    /// the caller must supply a valid tcb that has never been enqueued and attach at most one obj to it
    pub unsafe fn attach(tcb: *mut Thread) -> Arc<Self> {
        let object = Arc::new(Self {
            tid: unsafe { (*tcb).thread_id },
            live: IrqTicketLock::new(Some(LiveTcb(tcb))),
            completion: IrqTicketLock::new(ThreadCompletion { exit_code: None, waiters: WaiterList::new() }),
        });

        unsafe { (*tcb).handle = Some(Arc::clone(&object)) };
        object
    }

    pub fn detach(&self) { *self.live.lock() = None; }

    fn request_kill(&self) {
        let pin = {
            let live = self.live.lock();
            let Some(tcb) = live.as_ref() else { return };
            unsafe { ThreadPin::acquire_protected(tcb.0) }
        };
        request_thread_termination(&pin);
    }

    pub fn publish_exited(&self, exit_code: u32) {
        let wakers = {
            let mut completion = self.completion.lock();
            assert!(completion.exit_code.is_none(), "thread exited twice");
            completion.exit_code = Some(exit_code);
            completion.waiters.take_wakers()
        };
        wake_all(wakers);
    }
}

#[async_trait]
impl KernelObject for ThreadObject {
    async fn invoke(&self, invocation: Invocation, authority: HandleAuthority, ctx: InvokeContext<'_>) -> Result<usize, InvocationError> {
        let calling_rights = authority.rights;
        match invocation {
            Invocation::Thread(ThreadOp::Kill) => {
                calling_rights.err_if_no(AccessRights::WRITE)?;
                self.request_kill();
                Ok(0)
            },
            Invocation::Thread(ThreadOp::Join) => {
                calling_rights.err_if_no(AccessRights::READ)?;
                let current = current_core_mut().scheduler.get_current_thread();
                if unsafe { current.as_ref() }.is_some_and(|thread| thread.thread_id == self.tid) {
                    return Err(InvocationError::InvalidArgument);
                }

                ctx.wait(ObjectWaitFuture::new(self, Signal::TERMINATED)).await?;
                let code = self.completion.lock().exit_code.expect("ready thread has no exit code");
                Ok(code as usize)
            },
            Invocation::Thread(ThreadOp::GetID) => {
                calling_rights.err_if_no(AccessRights::READ)?;
                Ok(self.tid)
            },
            Invocation::Wait(WaitOp::One(signal)) if signal == Signal::TERMINATED => {
                calling_rights.err_if_no(AccessRights::READ)?;
                ctx.wait(ObjectWaitFuture::new(self, signal)).await
            },
            _ => Err(InvocationError::UnsupportedOperation),
        }
    }

    fn type_name(&self) -> &'static str { "Thread" }

    fn current_signals(&self) -> Signal { if self.completion.lock().exit_code.is_some() { Signal::TERMINATED } else { Signal(0) } }

    fn register_waiter(&self, requested: Signal, waiter: &Arc<AsyncWaiter>, waker: &Waker) -> Result<(), InvocationError> {
        if requested != Signal::TERMINATED {
            return Err(InvocationError::UnsupportedOperation);
        };

        let mut completion = self.completion.lock();
        if completion.exit_code.is_none() {
            completion.waiters.register(waiter, waker);
        }
        Ok(())
    }
}
