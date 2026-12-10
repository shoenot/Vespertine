use alloc::boxed::Box;
use alloc::collections::btree_map::BTreeMap;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::future::Future;
use core::pin::Pin;
use core::sync::atomic::{
    AtomicUsize,
    Ordering,
};
use core::task::{
    Context,
    Poll,
    Waker,
};

use async_trait::async_trait;
use hal::context::user_thread_entry_stack_pointer;
use hal::cpu::set_user_thread_pointer;
use hal::usercopy::USER_SPACE_LIMIT;
use vespertine_abi::op::ProcOp;
use vespertine_abi::{
    AccessRights, HandleID, Invocation, ProcInfo, ProcSignal, ProcSignalSet, ProcState, ProcTermReason, Signal, WaitItem, WaitOp,
};
use vespertine_common::slab::PAGE_SIZE_4K;

use super::current_process;
use crate::cpu::current_core_mut;
use crate::executor::async_sleep::{
    AsyncSleep,
    sleep_async_ns,
    sleep_until_ticks,
};
use crate::executor::waiter::{
    AsyncWaiter,
    WaiterList,
    wake_all,
};
use crate::memory::vmm::{
    VirtMemManager,
    VmError,
    VmPermissions,
};
use crate::memory::vmo::{
    AnonymousVmo,
    PagedBackingStore,
};
use crate::memory::{
    ALLOCATOR,
    kernel_heap_allocated,
};
use crate::object::{HandleEntry, KObj};
use crate::object::handle::HandleTable;
use crate::object::help::RightsWrapper;
use crate::object::invoke::output::encode_proc_info;
use crate::object::invoke::{
    InvocationError,
    InvokeContext,
};
use crate::object::mempool::MemPool;
use crate::object::obj::{
    KernelObject,
    ObjectWaitFuture,
    matching_signals,
};
use crate::process::INIT_PID;
use crate::process::notifications::{
    NotificationClaim,
    NotificationReceiver,
};
use crate::process::pcb::{Process, ProcessControlBlock};
use crate::process::thread_object::ThreadObject;
use crate::sched::dispatch::{
    create_user_tcb,
    enqueue_new_user_thread,
    request_thread_termination,
};
use crate::sched::priority::ThreadPriority;
use crate::sched::{
    Thread,
    ThreadPin, UserEntry,
};
use crate::security::credentials::Credentials;
use crate::sync::{
    IrqTicketLock,
    RwLock,
};
use crate::syscall::futex::FutexTable;

pub const DEFAULT_PROCESS_MEMORY_LIMIT: usize = 64 * 1024 * 1024;
pub const DEFAULT_PROCESS_MEMORY_MAXIMUM: usize = 1024 * 1024 * 1024;

pub static GLOBAL_PID: AtomicUsize = AtomicUsize::new(0);
static PROCESS_REGISTRY: RwLock<BTreeMap<usize, Process>> = RwLock::new(BTreeMap::new());

pub fn register_process(process: &Process) { PROCESS_REGISTRY.write().insert(process.proc_id, process.clone()); }

pub fn unregister_process(pid: usize) { PROCESS_REGISTRY.write().remove(&pid); }

pub fn process_snapshot() -> Vec<Process> { PROCESS_REGISTRY.read().values().cloned().collect() }

pub fn find_process(pid: usize) -> Option<Process> { PROCESS_REGISTRY.read().get(&pid).cloned() }

pub fn get_new_pid() -> usize { GLOBAL_PID.fetch_add(1, core::sync::atomic::Ordering::Relaxed) }

#[derive(Debug)]
pub struct LifecycleState {
    pub(super) phase: ProcLifecycle,
    pub(super) initial_thread: Option<*mut Thread>,
    pub(super) notification_claim: Option<NotificationClaim>,
    pub(super) exec_in_progress: bool,
}

unsafe impl Send for LifecycleState {}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum ProcLifecycle {
    Running,
    Terminating(ProcTermination),
    Terminated(ProcTermination),
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct ProcTermination {
    pub reason: ProcTermReason,
    pub code: u32,
    pub detail: usize,
}

impl ProcTermination {
    pub const fn exited(code: u32) -> Self { Self { reason: ProcTermReason::Exited, code, detail: 0 } }

    pub const fn terminated(reason: u32) -> Self { Self { reason: ProcTermReason::Terminated, code: reason, detail: 0 } }

    pub const fn faulted(code: u32, detail: usize) -> Self { Self { reason: ProcTermReason::Faulted, code, detail } }

    pub const fn signal(signal: ProcSignal, sender_pid: usize) -> Self {
        Self { reason: ProcTermReason::TerminatedBySignal, code: signal as u32, detail: sender_pid }
    }

    pub const fn aborted(code: u32) -> Self { Self { reason: ProcTermReason::Aborted, code, detail: 0 } }
}

const WAIT_ITEM_LEN: usize = size_of::<WaitItem>();
const _: () = assert!(WAIT_ITEM_LEN == 16);

pub(super) struct WaitManyFuture<'a> {
    pub(super) ctx: InvokeContext<'a>,
    pub(super) items_ptr: usize,
    pub(super) bytes: Vec<u8>,
    pub(super) objects: Vec<(Signal, Arc<dyn KernelObject>)>,
    pub(super) waiter: Arc<AsyncWaiter>,
    pub(super) timeout: Option<AsyncSleep>,
}

impl Drop for WaitManyFuture<'_> {
    fn drop(&mut self) { self.waiter.deactivate(); }
}

impl<'a> WaitManyFuture<'a> {
    pub(super) unsafe fn new(
        owner: &ProcessControlBlock, ctx: InvokeContext<'a>, items_ptr: usize, count: usize, timeout: Option<AsyncSleep>,
    ) -> Result<Self, InvocationError> {
        if count > 64 || (count == 0 && timeout.is_none()) {
            return Err(InvocationError::InvalidArgument);
        };
        let len = count * WAIT_ITEM_LEN;
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(len).map_err(|_| InvocationError::OutOfMemory)?;
        bytes.resize(len, 0);
        unsafe { ctx.read_buffer(items_ptr, &mut bytes)? };

        let mut objects = Vec::new();
        objects.try_reserve_exact(count).map_err(|_| InvocationError::OutOfMemory)?;

        {
            let table = owner.handles.read();
            for item in bytes.chunks_exact(WAIT_ITEM_LEN) {
                let handle = HandleID(usize::from_le_bytes(item[..8].try_into().unwrap()));
                let signal = Signal(u32::from_le_bytes(item[8..12].try_into().unwrap()));
                if signal.bits() & !Signal::all().bits() != 0 {
                    return Err(InvocationError::InvalidArgument);
                }
                let mut required = AccessRights(0);
                if signal.contains(Signal::WRITABLE) {
                    required = required.insert(AccessRights::WRITE)
                };
                if signal.contains(Signal::READABLE) || signal.contains(Signal::TERMINATED)
                    || (signal & crate::object::event::USER_SIGNALS).bits() != 0 || signal.bits() == 0 {
                    required = required.insert(AccessRights::READ);
                }
                let entry = table.resolve_entry(handle, required)?;
                if signal.contains(Signal::PEER_CLOSED) &&
                    !entry.rights.contains(AccessRights::READ) &&
                    !entry.rights.contains(AccessRights::WRITE)
                {
                    return Err(InvocationError::AccessDenied);
                }
                objects.push((signal, Arc::clone(&entry.object)));
            }
        }

        Ok(Self { ctx, items_ptr, bytes, objects, waiter: AsyncWaiter::new(), timeout })
    }

    fn refresh_pending(&mut self) -> usize {
        let mut ready = 0;
        for (item, (signal, object)) in self.bytes.chunks_exact_mut(WAIT_ITEM_LEN).zip(&self.objects) {
            let pending = matching_signals(object.current_signals(), *signal);
            item[12..16].copy_from_slice(&pending.bits().to_le_bytes());
            ready += usize::from(pending.bits() != 0);
        }
        ready
    }

    fn finish(&self, ready: usize) -> Result<usize, InvocationError> {
        unsafe { self.ctx.write_buffer(self.items_ptr, &self.bytes)? };
        Ok(ready)
    }
}

impl Future for WaitManyFuture<'_> {
    type Output = Result<usize, InvocationError>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.get_mut();

        let ready = this.refresh_pending();
        if ready != 0 {
            return Poll::Ready(this.finish(ready));
        };

        if let Some(timeout) = this.timeout.as_mut() {
            if Pin::new(timeout).poll(cx).is_ready() {
                return Poll::Ready(this.finish(0));
            }
        }

        for (signal, object) in &this.objects {
            if let Err(error) = object.register_waiter(*signal, &this.waiter, cx.waker()) {
                return Poll::Ready(Err(error));
            }
        }

        let ready = this.refresh_pending();
        if ready != 0 {
            return Poll::Ready(this.finish(ready));
        }

        Poll::Pending
    }
}

#[async_trait]
impl KernelObject for ProcessControlBlock {
    fn type_name(&self) -> &'static str { "Process" }

    fn as_any(&self) -> &dyn core::any::Any { self }

    async fn invoke(&self, invocation: Invocation, calling_rights: AccessRights, ctx: InvokeContext<'_>) -> Result<usize, InvocationError> {
        match invocation {
            Invocation::Proc(ProcOp::Resume) => {
                calling_rights.err_if_no(AccessRights::WRITE)?;
                self.resume_initial_thread();
                Ok(0)
            },
            Invocation::Proc(ProcOp::Terminate { reason }) => {
                calling_rights.err_if_no(AccessRights::WRITE)?;
                self.request_terminate(ProcTermination::terminated(reason));
                Ok(0)
            },
            Invocation::Proc(ProcOp::Exit { code }) => {
                calling_rights.err_if_no(AccessRights::WRITE)?;
                let owner = self.require_self()?;
                owner.request_terminate(ProcTermination::exited(code));
                Ok(0)
            },
            Invocation::Proc(ProcOp::GetInfo { info_ptr }) => {
                calling_rights.err_if_no(AccessRights::READ)?;
                let info = encode_proc_info(&self.snapshot_info());
                unsafe { ctx.write_buffer(info_ptr, &info)? };
                Ok(0)
            },
            Invocation::Proc(ProcOp::Unmap { vaddr, len }) => {
                calling_rights.err_if_no(AccessRights::MUTATE)?;
                let mut slot = self.vmm.write();
                let vmm = slot.as_mut().ok_or(InvocationError::InvalidHandle)?;
                vmm.unmap_range(vaddr, len)?;
                Ok(0)
            },
            Invocation::Proc(ProcOp::SpawnThread { entry, arg, stack_size, priority }) => {
                calling_rights.err_if_no(AccessRights::CREATE)?;
                const MIN_STACK_SIZE: usize = 16 * 1024;

                if stack_size < MIN_STACK_SIZE {
                    return Err(InvocationError::InvalidArgument);
                }

                let usable = stack_size.checked_next_multiple_of(PAGE_SIZE_4K).ok_or(InvocationError::InvalidArgument)?;
                let mapped_len = usable.checked_add(PAGE_SIZE_4K).ok_or(InvocationError::InvalidArgument)?;

                let owner = self.require_self()?;
                if entry == 0 || entry >= USER_SPACE_LIMIT {
                    return Err(InvocationError::InvalidArgument);
                }

                let backing: Arc<dyn PagedBackingStore> = AnonymousVmo::new_in_pool(mapped_len, owner.default_pool.state())?;
                let thread = {
                    let mut slot = owner.vmm.write();
                    if self.lifecycle.lock().exec_in_progress {
                        return Err(InvocationError::TextBusy);
                    }
                    let vmm = slot.as_mut().ok_or(InvocationError::InvalidHandle)?;
                    let stack = vmm.reserve_thread_stack(usable, backing)?;

                    let stack_top = stack.base + stack.len;
                    let init_stack_pointer = user_thread_entry_stack_pointer(stack_top);
                    match create_user_tcb(entry, init_stack_pointer, arg, ThreadPriority::from(priority), owner.clone()) {
                        Ok(thread) => {
                            unsafe { (*thread).managed_user_stack = Some(stack) };
                            thread
                        },
                        Err(e) => {
                            vmm.rollback_fresh_stack(&stack);
                            return Err(e.into());
                        },
                    }
                };

                let object = unsafe { ThreadObject::attach(thread) };
                let handle = owner.handles.write().insert(object, AccessRights::READ | AccessRights::WRITE);
                unsafe { enqueue_new_user_thread(thread) };
                Ok(handle.0)
            },
            Invocation::Wait(WaitOp::One(signal)) => {
                calling_rights.err_if_no(AccessRights::READ)?;
                ctx.wait(ObjectWaitFuture::new(self, signal)).await
            },
            Invocation::Wait(WaitOp::Many { items_ptr, count }) => {
                calling_rights.err_if_no(AccessRights::READ)?;
                self.wait_many(ctx, items_ptr, count, None).await.map(|_| 0)
            },
            Invocation::Wait(WaitOp::ManyTimed { items_ptr, count, timeout_ns }) => {
                calling_rights.err_if_no(AccessRights::READ)?;
                self.wait_many(ctx, items_ptr, count, Some(sleep_async_ns(timeout_ns))).await
            },
            Invocation::Wait(WaitOp::ManyUntil { items_ptr, count, deadline_ns }) => {
                calling_rights.err_if_no(AccessRights::READ)?;
                let timeout = sleep_until_ticks(crate::time::uptime_deadline_ticks(deadline_ns));
                self.wait_many(ctx, items_ptr, count, Some(timeout)).await
            },
            Invocation::Proc(ProcOp::SetFsBase { fs_base }) => {
                calling_rights.err_if_no(AccessRights::WRITE)?;
                self.require_self()?;
                if fs_base >= USER_SPACE_LIMIT {
                    return Err(InvocationError::InvalidArgument);
                };

                let thread = current_core_mut().scheduler.get_current_thread();
                if thread.is_null() {
                    return Err(InvocationError::InvalidHandle);
                };

                unsafe {
                    (*thread).fs_base = fs_base;
                    set_user_thread_pointer(fs_base);
                }
                Ok(0)
            },
            Invocation::Proc(ProcOp::InsertHandle { source_handle, rights, descendant_rights }) => {
                calling_rights.err_if_no(AccessRights::MUTATE)?;
                let caller = current_process().ok_or(InvocationError::InvalidHandle)?;
                let entry = caller.handles.read().resolve_entry(source_handle, rights)?
                    .attenuated(rights, descendant_rights)?;
                Ok(self.handles.write().insert_entry_foreign(entry)?.0)
            },
            Invocation::Proc(ProcOp::Mprotect { vaddr, len, prot }) => {
                calling_rights.err_if_no(AccessRights::MUTATE)?;
                let perms = VmPermissions::from_user_vm_flags(prot)?;
                let mut slot = self.vmm.write();
                let vmm = slot.as_mut().ok_or(InvocationError::InvalidHandle)?;
                vmm.protect_range(vaddr, len, perms)?;
                Ok(0)
            },
            Invocation::Proc(ProcOp::Abort { code }) => {
                calling_rights.err_if_no(AccessRights::WRITE)?;
                let owner = self.require_self()?;
                owner.request_terminate(ProcTermination::aborted(code));
                Ok(0)
            },
            Invocation::Proc(op @ ProcOp::Execute { .. }) => {
                calling_rights.err_if_no(AccessRights::MUTATE)?;
                let owner = self.require_self()?;
                owner.execute(ctx, op).await
            },
            Invocation::Proc(ProcOp::SendSignal { code }) => {
                calling_rights.err_if_no(AccessRights::WRITE)?;
                let sender = current_process().ok_or(InvocationError::InvalidHandle)?;
                let signal = ProcSignal::from_raw(code).ok_or(InvocationError::InvalidArgument)?;
                match signal {
                    ProcSignal::Kill => {
                        self.request_terminate(ProcTermination::signal(signal, sender.proc_id));
                    },
                    ProcSignal::Interrupt | ProcSignal::Terminate => self.deliver_signal(signal, sender.proc_id),
                }
                Ok(0)
            },
            Invocation::Proc(ProcOp::ClaimNotifications { signals }) => {
                calling_rights.err_if_no(AccessRights::WRITE)?;
                self.claim_notifications(signals)
            },
            _ => Err(InvocationError::UnsupportedOperation),
        }
    }

    fn current_signals(&self) -> Signal { if self.is_terminated() { Signal::TERMINATED } else { Signal(0) } }

    fn register_waiter(&self, requested: Signal, waiter: &Arc<AsyncWaiter>, waker: &Waker) -> Result<(), InvocationError> {
        if requested != Signal::TERMINATED {
            return Err(InvocationError::UnsupportedOperation);
        }

        self.completion_waiters.lock().register(waiter, waker);
        Ok(())
    }
}
