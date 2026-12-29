use alloc::boxed::Box;
use alloc::sync::Arc;
use core::sync::atomic::{
    AtomicU64,
    Ordering,
};
use core::task::Waker;

use async_trait::async_trait;
use vespertine_abi::op::DirectoryOp;
use vespertine_abi::{
    AccessRights,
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
use crate::object::fs::directory::start_backing_list;
use crate::object::invoke::{
    InvocationError,
    InvokeContext,
};
use crate::object::obj::{
    KernelObject,
    ObjectWaitFuture,
};
use crate::object::{
    HandleAuthority,
    InvocationResult,
};
use crate::storage::fs::backing::{
    DirRef,
    Rights,
};
use crate::sync::IrqTicketLock;

#[derive(Debug)]
struct ChangeState {
    generation: u64,
    waiters: WaiterList,
}

/// counts changes to the names in one directory
#[derive(Debug)]
pub struct Changes(IrqTicketLock<ChangeState>);

impl Changes {
    pub fn new() -> Arc<Self> { Arc::new(Self(IrqTicketLock::new(ChangeState { generation: 1, waiters: WaiterList::new() }))) }

    pub fn generation(&self) -> u64 { self.0.lock().generation }

    pub fn advance(&self) {
        let wakers = {
            let mut state = self.0.lock();
            state.generation += 1;
            state.waiters.take_wakers()
        };
        wake_all(wakers);
    }
}

#[derive(Debug)]
pub(crate) struct DirectoryWatch {
    dir: DirRef,
    changes: Arc<Changes>,
    seen: AtomicU64,
    _memory: PoolReservation,
}

impl DirectoryWatch {
    pub(crate) const RIGHTS: AccessRights = AccessRights::READ.union(AccessRights::LIST);

    pub(crate) async fn new(dir: DirRef, pool: &Arc<PoolState>) -> InvocationResult<Self> {
        dir.check_live().await?;
        let changes = dir.changes().ok_or(InvocationError::UnsupportedOperation)?;
        Ok(Self { dir, changes, seen: AtomicU64::new(0), _memory: pool.reserve(size_of::<Self>())? })
    }
}

#[async_trait]
impl KernelObject for DirectoryWatch {
    fn type_name(&self) -> &'static str { "DirectoryWatch" }

    fn current_signals(&self) -> Signal {
        if self.seen.load(Ordering::Acquire) == self.changes.generation() { Signal(0) } else { Signal::READABLE }
    }

    fn register_waiter(&self, requested: Signal, waiter: &Arc<AsyncWaiter>, waker: &Waker) -> InvocationResult<()> {
        if requested != Signal::READABLE {
            return Err(InvocationError::UnsupportedOperation);
        }
        self.changes.0.lock().waiters.register(waiter, waker);
        Ok(())
    }

    async fn invoke(&self, invocation: Invocation, _authority: HandleAuthority, ctx: InvokeContext<'_>) -> InvocationResult<usize> {
        match invocation {
            Invocation::Directory(DirectoryOp::List { offset, sink, request_id }) => {
                let sink = ctx.handle(sink)?.object.clone();
                // sampled before the listing, so a change during it leaves the watch readable
                let generation = self.changes.generation();
                let held = Rights::new(AccessRights::LIST, AccessRights::new());
                start_backing_list(sink, request_id, self.dir.clone(), held, offset).await?;
                if offset == 0 {
                    self.seen.fetch_max(generation, Ordering::AcqRel);
                }
                Ok(0)
            },
            Invocation::Wait(Signal::READABLE) => ctx.wait(ObjectWaitFuture::new(self, Signal::READABLE)).await,
            _ => Err(InvocationError::UnsupportedOperation),
        }
    }
}
