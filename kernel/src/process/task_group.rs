use crate::object::HandleAuthority;
use alloc::boxed::Box;
use alloc::collections::btree_map::BTreeMap;
use alloc::sync::{
    Arc,
    Weak,
};
use alloc::vec::Vec;
use core::any::Any;
use core::sync::atomic::{
    AtomicUsize,
    Ordering,
};
use core::task::Waker;

use async_trait::async_trait;
use vespertine_abi::{
    AccessRights,
    Invocation,
    ProcSignal,
    Signal,
    TaskGroupInfo,
    TaskGroupOp,
    WaitOp,
};

use crate::executor::waiter::{
    AsyncWaiter,
    WaiterList,
};
use crate::object::InvocationResult;
use crate::object::help::RightsWrapper;
use crate::object::invoke::{
    InvocationError,
    InvokeContext,
};
use crate::object::obj::{
    KernelObject,
    ObjectWaitFuture,
};
use crate::process::{
    Process,
    ProcessControlBlock,
    ProcTermination,
    current_process,
    find_process,
};
use crate::sync::IrqTicketLock;

static NEXT_GROUP_ID: AtomicUsize = AtomicUsize::new(1);

/// a flat set of processes that are signalled and terminated together
#[derive(Debug)]
pub struct TaskGroup {
    id: usize,
    this: Weak<TaskGroup>,
    state: IrqTicketLock<GroupState>,
}

#[derive(Debug)]
struct GroupState {
    leader: Option<usize>,
    members: BTreeMap<usize, Weak<ProcessControlBlock>>,
    closed: bool,
    waiters: WaiterList,
}

impl TaskGroup {
    pub fn new() -> Arc<Self> {
        Arc::new_cyclic(|this| Self {
            id: NEXT_GROUP_ID.fetch_add(1, Ordering::Relaxed),
            this: this.clone(),
            state: IrqTicketLock::new(GroupState {
                leader: None,
                members: BTreeMap::new(),
                closed: false,
                waiters: WaiterList::new(),
            }),
        })
    }

    pub fn id(&self) -> usize { self.id }

    pub(crate) fn arc(&self) -> InvocationResult<Arc<Self>> { self.this.upgrade().ok_or(InvocationError::InvalidHandle) }

    pub(super) fn admit(&self, process: &Process) -> InvocationResult<()> {
        let mut state = self.state.lock();
        if state.closed { return Err(InvocationError::InvalidArgument) };
        state.leader.get_or_insert(process.proc_id);
        state.members.insert(process.proc_id, Arc::downgrade(process));
        Ok(())
    }

    pub(super) fn leave(&self, pid: usize) -> Vec<Waker> {
        let mut state = self.state.lock();
        state.members.remove(&pid);
        if state.members.is_empty() && !state.closed {
            state.closed = true;
            return state.waiters.take_wakers();
        }
        Vec::new()
    }

    fn members(&self) -> Vec<Process> { self.state.lock().members.values().filter_map(Weak::upgrade).collect() }

    fn info(&self) -> TaskGroupInfo {
        let state = self.state.lock();
        TaskGroupInfo { id: self.id, leader: state.leader.unwrap_or(0), members: state.members.len() }
    }
}

#[async_trait]
impl KernelObject for TaskGroup {
    fn type_name(&self) -> &'static str { "TaskGroup" }

    fn as_any(&self) -> &dyn Any { self }

    fn current_signals(&self) -> Signal { if self.state.lock().closed { Signal::TERMINATED } else { Signal(0) } }

    fn register_waiter(&self, requested: Signal, waiter: &Arc<AsyncWaiter>, waker: &Waker) -> InvocationResult<()> {
        if requested != Signal::TERMINATED {
            return Err(InvocationError::UnsupportedOperation);
        }
        self.state.lock().waiters.register(waiter, waker);
        Ok(())
    }

    async fn invoke(&self, invocation: Invocation, authority: HandleAuthority, ctx: InvokeContext<'_>) -> InvocationResult<usize> {
        let rights = authority.rights;
        match invocation {
            Invocation::TaskGroup(TaskGroupOp::Signal { code }) => {
                rights.err_if_no(AccessRights::WRITE)?;
                let signal = ProcSignal::from_raw(code).ok_or(InvocationError::InvalidArgument)?;
                let sender = current_process().map_or(0, |process| process.proc_id);
                for member in self.members() {
                    member.send_signal(signal, sender);
                }
                Ok(0)
            },
            Invocation::TaskGroup(TaskGroupOp::Terminate { reason }) => {
                rights.err_if_no(AccessRights::WRITE)?;
                for member in self.members() {
                    member.request_terminate(ProcTermination::terminated(reason));
                }
                Ok(0)
            },
            Invocation::TaskGroup(TaskGroupOp::Assign { process }) => {
                rights.err_if_no(AccessRights::MUTATE)?;
                let caller = current_process().ok_or(InvocationError::InvalidHandle)?;
                let target = {
                    let handles = caller.handles.read();
                    let entry = handles.resolve_entry(process, AccessRights::MUTATE)?;
                    let pcb = entry.object.as_any().downcast_ref::<ProcessControlBlock>().ok_or(InvocationError::TypeMismatch)?;
                    find_process(pcb.proc_id).ok_or(InvocationError::InvalidHandle)?
                };
                if !Arc::ptr_eq(&caller, &target) && !authority.delegation.transferable() {
                    return Err(InvocationError::AccessDenied);
                }
                target.join_group(self.arc()?, authority)?;
                Ok(0)
            },
            Invocation::TaskGroup(TaskGroupOp::GetInfo { info_ptr }) => {
                rights.err_if_no(AccessRights::READ)?;
                let info = self.info();
                let mut bytes = [0u8; size_of::<TaskGroupInfo>()];
                bytes[0..8].copy_from_slice(&(info.id as u64).to_le_bytes());
                bytes[8..16].copy_from_slice(&(info.leader as u64).to_le_bytes());
                bytes[16..24].copy_from_slice(&(info.members as u64).to_le_bytes());
                unsafe { ctx.write_buffer(info_ptr, &bytes)? };
                Ok(0)
            },
            Invocation::Wait(WaitOp::One(signal)) => {
                rights.err_if_no(AccessRights::READ)?;
                ctx.wait(ObjectWaitFuture::new(self, signal)).await
            },
            _ => Err(InvocationError::UnsupportedOperation),
        }
    }
}
