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
    VmAccounting,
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
use crate::process::thread_object::ThreadObject;
use crate::sched::dispatch::{
    create_user_tcb,
    enqueue_new_user_thread,
    request_thread_termination,
};
use crate::sched::priority::ThreadPriority;
use crate::sched::{
    Thread,
    ThreadPin,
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

pub type Process = Arc<ProcessControlBlock>;

#[repr(C)]
#[derive(Debug)]
pub struct ProcessControlBlock {
    pub proc_id: usize,
    pub proc_name: String,
    pub credentials: Credentials,

    pub handles: RwLock<HandleTable>,
    pub vmm: RwLock<Option<VirtMemManager>>,
    pub memory: Arc<VmAccounting>,
    pub default_pool: Arc<MemPool>,
    pub root_addr: usize,

    // Bootstrap registration and scheduler retirement must not sleep.
    threads: IrqTicketLock<Vec<*mut Thread>>,
    pub active_threads: AtomicUsize,
    unreaped_threads: AtomicUsize,

    pub lifecycle: IrqTicketLock<LifecycleState>,
    pub completion_waiters: IrqTicketLock<WaiterList>,

    pub futexes: FutexTable,
}

unsafe impl Send for ProcessControlBlock {}
unsafe impl Sync for ProcessControlBlock {}

#[derive(Debug)]
pub struct LifecycleState {
    phase: ProcLifecycle,
    initial_thread: Option<*mut Thread>,
    notification_claim: Option<NotificationClaim>,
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

struct WaitManyFuture<'a> {
    ctx: InvokeContext<'a>,
    items_ptr: usize,
    bytes: Vec<u8>,
    objects: Vec<(Signal, Arc<dyn KernelObject>)>,
    waiter: Arc<AsyncWaiter>,
    timeout: Option<AsyncSleep>,
}

impl Drop for WaitManyFuture<'_> {
    fn drop(&mut self) { self.waiter.deactivate(); }
}

impl<'a> WaitManyFuture<'a> {
    unsafe fn new(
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

impl ProcessControlBlock {
    pub fn new_unregistered(mut init_table: HandleTable, name: String, credentials: Credentials, default_pool: Arc<MemPool>) -> Result<Process, VmError> {
        init_table.insert_at(HandleID(4), default_pool.clone(), AccessRights::WRITE | AccessRights::CREATE | AccessRights::MUTATE);

        let vmm = VirtMemManager::try_new(&ALLOCATOR)?;
        let memory = vmm.accounting();
        let root_addr = vmm.address_space_root();

        let lifecycle =
            IrqTicketLock::new(LifecycleState { phase: ProcLifecycle::Running, initial_thread: None, notification_claim: None });

        Ok(Arc::new(Self {
            proc_id: get_new_pid(),
            proc_name: name,
            credentials,

            handles: RwLock::new(init_table),
            vmm: RwLock::new(Some(vmm)),
            memory,
            default_pool,
            root_addr,

            threads: IrqTicketLock::new(Vec::new()),
            active_threads: AtomicUsize::new(0),
            unreaped_threads: AtomicUsize::new(0),

            lifecycle,
            completion_waiters: IrqTicketLock::new(WaiterList::new()),

            futexes: FutexTable::new(),
        }))
    }

    pub fn new(init_table: HandleTable, name: String, credentials: Credentials) -> Process {
        let pool = Arc::new(MemPool::new_expandable(DEFAULT_PROCESS_MEMORY_LIMIT, DEFAULT_PROCESS_MEMORY_MAXIMUM, None));
        let proc = Self::new_unregistered(init_table, name, credentials, pool)
            .expect("cannot create kernel process address space");
        register_process(&proc);
        proc
    }

    fn require_self(&self) -> Result<Process, InvocationError> {
        let caller = current_process().ok_or(InvocationError::InvalidHandle)?;
        if !core::ptr::eq(self, Arc::as_ptr(caller)) {
            return Err(InvocationError::AccessDenied);
        };
        Ok(Arc::clone(caller))
    }

    pub fn snapshot_info(&self) -> ProcInfo {
        let phase = self.lifecycle.lock().phase;
        let (state, term_reason, term_code, term_detail) = match phase {
            ProcLifecycle::Running => (ProcState::Running, ProcTermReason::None, 0, 0),
            ProcLifecycle::Terminating(t) => (ProcState::Terminating, t.reason, t.code, t.detail),
            ProcLifecycle::Terminated(t) => (ProcState::Terminated, t.reason, t.code, t.detail),
        };

        let memory_usage = if self.proc_id == 0 {
            kernel_heap_allocated()
        } else {
            self.vmm.read().as_ref().map_or(0, |vmm| vmm.accounting().snapshot().resident_bytes)
        };

        let mut info = ProcInfo::zeroed();

        info.pid = self.proc_id;
        info.user = self.credentials.user();
        info.set_name(&self.proc_name);
        info.state = state;
        info.active_threads = self.active_threads.load(Ordering::Acquire);
        info.memory_usage = memory_usage;

        info.term_reason = term_reason;
        info.term_code = term_code;
        info.term_detail = term_detail;

        info
    }

    fn claim_notifications(&self, signals: ProcSignalSet) -> Result<usize, InvocationError> {
        let caller = current_process().ok_or(InvocationError::InvalidHandle)?;
        if !core::ptr::eq(self, Arc::as_ptr(&caller)) {
            return Err(InvocationError::AccessDenied);
        }

        let receiver = Arc::new(NotificationReceiver::new(signals));

        let mut handles = self.handles.write();
        let mut lifecycle = self.lifecycle.lock();

        if lifecycle.phase != ProcLifecycle::Running || lifecycle.notification_claim.is_some() {
            return Err(InvocationError::InvalidArgument);
        }

        let owner_handle = handles.insert(receiver.clone(), AccessRights::READ);
        lifecycle.notification_claim = Some(NotificationClaim { owner_handle, receiver });

        Ok(owner_handle.0)
    }

    fn begin_termination_locked(lifecycle: &mut LifecycleState, termination: ProcTermination) -> bool {
        if lifecycle.phase != ProcLifecycle::Running {
            return false;
        }

        lifecycle.phase = ProcLifecycle::Terminating(termination);

        if let Some(thread) = lifecycle.initial_thread.take() {
            // the scheduler retires it before running the entry point
            unsafe { enqueue_new_user_thread(thread) }
        }

        true
    }

    pub fn request_terminate(&self, termination: ProcTermination) -> bool {
        self.handles.write().seal();
        let started = {
            let mut lifecycle = self.lifecycle.lock();
            Self::begin_termination_locked(&mut lifecycle, termination)
        };

        if started {
            self.cancel_threads_for_termination();
        }

        started
    }

    fn cancel_threads_for_termination(&self) {
        for pin in self.pinned_thread_snapshot() {
            request_thread_termination(&pin);
        }
    }

    fn deliver_signal(&self, signal: ProcSignal, sender_pid: usize) {
        let mut lifecycle = self.lifecycle.lock();
        if lifecycle.phase != ProcLifecycle::Running {
            return;
        };

        if let Some(claim) = &lifecycle.notification_claim {
            if let Some(wakers) = claim.receiver.post(signal) {
                drop(lifecycle);
                wake_all(wakers);
                return;
            }
        }

        Self::begin_termination_locked(&mut lifecycle, ProcTermination::signal(signal, sender_pid));
        drop(lifecycle);
        self.cancel_threads_for_termination();
    }

    pub fn close_handle(&self, id: HandleID) -> Result<(), InvocationError> {
        let mut handles = self.handles.write();
        let removed = handles.remove(id)?;
        let mut lifecycle = self.lifecycle.lock();

        let owns_claim = lifecycle.notification_claim.as_ref().is_some_and(|claim| claim.owner_handle == id);

        let wakers = if owns_claim {
            let claim = lifecycle.notification_claim.take().unwrap();
            claim.receiver.release()
        } else {
            Vec::new()
        };

        drop(lifecycle);
        drop(handles);
        drop(removed);

        wake_all(wakers);
        Ok(())
    }

    pub fn finish_thread_exit(&self, thread: *mut Thread, normal_exit_code: u32) -> bool {
        if !self.unregister_thread(thread) {
            return false;
        }

        let prev = self.active_threads.fetch_sub(1, Ordering::AcqRel);
        if prev != 1 {
            return true;
        }

        let mut lc = self.lifecycle.lock();

        let termination = match lc.phase {
            ProcLifecycle::Running => ProcTermination::exited(normal_exit_code),
            ProcLifecycle::Terminating(t) => t,
            ProcLifecycle::Terminated(_) => return false,
        };

        lc.phase = ProcLifecycle::Terminated(termination);

        let notification_wakers = lc.notification_claim.take().map(|claim| claim.receiver.release()).unwrap_or_default();

        drop(lc);
        wake_all(notification_wakers);

        unregister_process(self.proc_id);

        let entries = {
            let mut handles = self.handles.write();
            handles.seal();
            core::mem::take(&mut handles.entries)
        };
        drop(entries);

        let wakers = self.completion_waiters.lock().take_wakers();
        wake_all(wakers);
        if INIT_PID.get() == Some(&self.proc_id) {
            panic!("init (pid {}) terminated: {:?}", self.proc_id, termination);
        }
        true
    }

    pub fn is_terminating(&self) -> bool {
        matches!(self.lifecycle.lock().phase, ProcLifecycle::Terminating(_) | ProcLifecycle::Terminated(_))
    }

    pub fn is_terminated(&self) -> bool { matches!(self.lifecycle.lock().phase, ProcLifecycle::Terminated(_)) }

    pub fn register_thread(&self, thread: *mut Thread) {
        if thread.is_null() {
            return;
        }
        let mut threads = self.threads.lock();
        if !threads.iter().any(|&cd| cd == thread) {
            threads.push(thread);
            self.unreaped_threads.fetch_add(1, Ordering::AcqRel);
            self.active_threads.fetch_add(1, Ordering::AcqRel);
        }
    }

    pub fn pinned_thread_snapshot(&self) -> Vec<ThreadPin> {
        let threads = self.threads.lock();

        threads.iter().map(|&thread| unsafe { ThreadPin::acquire_protected(thread) }).collect()
    }

    pub fn unregister_thread(&self, thread: *mut Thread) -> bool {
        let mut threads = self.threads.lock();
        let old_len = threads.len();
        threads.retain(|&cd| cd != thread);
        threads.len() != old_len
    }

    pub unsafe fn install_initial_thread(&self, thread: *mut Thread) {
        assert!(!thread.is_null());

        let mut lifecycle = self.lifecycle.lock();
        assert!(matches!(lifecycle.phase, ProcLifecycle::Running));
        assert!(lifecycle.initial_thread.is_none());
        lifecycle.initial_thread = Some(thread);
    }

    pub fn resume_initial_thread(&self) {
        let mut lifecycle = self.lifecycle.lock();
        if !matches!(lifecycle.phase, ProcLifecycle::Running) {
            return;
        };

        if let Some(thread) = lifecycle.initial_thread.take() {
            unsafe {
                enqueue_new_user_thread(thread);
            }
        }
    }

    pub fn finish_thread_reap(&self) {
        let prev = self.unreaped_threads.fetch_sub(1, Ordering::AcqRel);
        assert!(prev != 0, "unregistered thread reached the reaper");

        if prev == 1 && self.proc_id != 0 {
            debug_assert!(self.is_terminated());

            let addr_space = self.vmm.write().take();
            drop(addr_space);
        }
    }

    async fn wait_many(
        &self, ctx: InvokeContext<'_>, items_ptr: usize, count: usize, timeout: Option<AsyncSleep>,
    ) -> Result<usize, InvocationError> {
        let owner = self.require_self()?;
        ctx.wait(async {
            let wait = unsafe { WaitManyFuture::new(owner.as_ref(), ctx, items_ptr, count, timeout)? };
            wait.await
        })
        .await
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
