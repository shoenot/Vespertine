use alloc::string::String;
use alloc::sync::{
    Arc,
    Weak,
};
use alloc::vec::Vec;
use core::pin::Pin;
use core::ptr::null;
use core::sync::atomic::{
    AtomicUsize,
    Ordering,
};
use core::task::{
    Context,
    Poll,
};

use hal::context::reset_extended_context;
use hal::cpu::set_user_thread_pointer;
use hal::interrupts::{
    disable_interrupts,
    enable_interrupts,
    interrupts_enabled,
};
use hal::mmu::load_cr3;
use vespertine_abi::{
    AccessRights,
    ChannelGrant,
    HandleID,
    IMAGE_REQUEST_LEN,
    ProcInfo,
    ProcOp,
    ProcSignal,
    ProcSignalSet,
    ProcState,
    ProcTermReason,
    ProcessInitPackage,
    TASK_GROUP_SLOT,
    decode_image_request,
};

use crate::cpu::current_core_mut;
use crate::executor::async_sleep::AsyncSleep;
use crate::executor::waiter::{
    AsyncWaiter,
    WaiterList,
    wake_all,
};
use crate::memory::vmm::{
    VirtMemManager,
    VmError,
};
use crate::memory::{
    ALLOCATOR,
    kernel_heap_allocated,
};
use crate::object::handle::HandleTable;
use crate::object::invoke::{
    InvocationError,
    InvokeContext,
};
use crate::object::mempool::MemPool;
use crate::object::namespace::resolver::adapter::ProcessNamespace;
use crate::object::{
    HandleAuthority,
    HandleEntry,
    KObj,
};
use crate::process::notifications::{
    NotificationClaim,
    NotificationReceiver,
};
use crate::process::procman::{
    StartupBuffers,
    copy_request,
    resolve_channel,
    resolve_grants,
};
use crate::process::task_group::TaskGroup;
use crate::process::{
    DEFAULT_PROCESS_MEMORY_LIMIT,
    DEFAULT_PROCESS_MEMORY_MAXIMUM,
    INIT_PID,
    LifecycleState,
    ProcLifecycle,
    ProcTermination,
    WaitManyFuture,
    current_process,
    get_new_pid,
    register_process,
    unregister_process,
};
use crate::program::env::ProcessEnvironment;
use crate::program::load_elf;
use crate::program::tls::PreparedStack;
use crate::sched::dispatch::{
    enqueue_new_user_thread,
    request_thread_termination,
};
use crate::sched::{
    Thread, ThreadName, ThreadPin, UserEntry,
};
use crate::security::credentials::Credentials;
use crate::sync::{
    IrqTicketLock,
    RwLock,
};
use crate::syscall::futex::FutexTable;

pub type Process = Arc<ProcessControlBlock>;

#[repr(C)]
#[derive(Debug)]
pub struct ProcessControlBlock {
    pub proc_id: usize,
    pub proc_name: IrqTicketLock<String>,
    pub credentials: Credentials,

    pub handles: RwLock<HandleTable>,
    pub vmm: RwLock<Option<VirtMemManager>>,
    pub default_pool: Arc<MemPool>,
    pub root_addr: AtomicUsize,

    // Bootstrap registration and scheduler retirement must not sleep.
    pub(super) threads: IrqTicketLock<Vec<*mut Thread>>,
    pub active_threads: AtomicUsize,
    unretired_threads: AtomicUsize,
    unreaped_threads: AtomicUsize,

    pub lifecycle: IrqTicketLock<LifecycleState>,
    pub completion_waiters: IrqTicketLock<WaiterList>,
    pub exec_waiters: IrqTicketLock<WaiterList>,

    pub futexes: FutexTable,
}

unsafe impl Send for ProcessControlBlock {}
unsafe impl Sync for ProcessControlBlock {}

/// everything exec takes from the caller's handle table
struct ExecHandles {
    executable: KObj,
    interpreter: Option<KObj>,
    root: HandleEntry,
    this: HandleEntry,
    pool: HandleEntry,
    cwd: HandleEntry,
    source: Option<HandleEntry>,
    sink: Option<HandleEntry>,
    report: Option<HandleEntry>,
    group: Option<HandleEntry>,
}

struct ExecClaim<'a> {
    process: &'a ProcessControlBlock,
    armed: bool,
}

impl Drop for ExecClaim<'_> {
    fn drop(&mut self) {
        if self.armed {
            self.process.lifecycle.lock().exec_in_progress = false;
        }
    }
}

/// resolves once every thread but the execing one has been reaped
pub(super) struct OthersGone<'a> {
    process: &'a ProcessControlBlock,
    me: usize,
    waiter: Arc<AsyncWaiter>,
}

impl Future for OthersGone<'_> {
    type Output = Result<(), InvocationError>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        self.process.exec_waiters.lock().register(&self.waiter, cx.waker());
        for pin in self.process.pinned_thread_snapshot() {
            if unsafe { (*pin.as_ptr()).thread_id } != self.me {
                request_thread_termination(&pin);
            }
        }
        if self.process.unretired_threads.load(Ordering::Acquire) == 1 { Poll::Ready(Ok(())) } else { Poll::Pending }
    }
}

/// exec replacement image
struct NewImage {
    tls: Option<Arc<crate::program::tls::StaticTls>>,
    vmm: VirtMemManager,
    root: usize,
    table: HandleTable,
    claim: Option<NotificationClaim>,
    name: String,
    entry: UserEntry,
}

fn copy_entry(entry: &HandleEntry) -> Result<HandleEntry, InvocationError> { entry.derive(entry.authority) }

fn inherit_group(entry: &HandleEntry) -> Result<HandleEntry, InvocationError> {
    entry.inherited(entry.authority.rights, entry.authority.descendant_rights)
}

impl ProcessControlBlock {
    pub fn new_unregistered(
        mut init_table: HandleTable, name: String, credentials: Credentials, default_pool: Arc<MemPool>, task_group: Arc<TaskGroup>,
    ) -> Result<Process, VmError> {
        init_table.insert_at(HandleID(4), default_pool.clone(), AccessRights::WRITE | AccessRights::CREATE | AccessRights::MUTATE);

        let vmm = VirtMemManager::try_new(&ALLOCATOR)?;
        let root_addr = AtomicUsize::new(vmm.address_space_root());

        let lifecycle = IrqTicketLock::new(LifecycleState {
            phase: ProcLifecycle::Running,
            initial_thread: None,
            notification_claim: None,
            exec_in_progress: false,
            tls: None,
            task_group,
            exit_recipient: Weak::new(),
        });

        Ok(Arc::new(Self {
            proc_id: get_new_pid(),
            proc_name: IrqTicketLock::new(name),
            credentials,

            handles: RwLock::new(init_table),
            vmm: RwLock::new(Some(vmm)),
            default_pool,
            root_addr,

            threads: IrqTicketLock::new(Vec::new()),
            active_threads: AtomicUsize::new(0),
            unretired_threads: AtomicUsize::new(0),
            unreaped_threads: AtomicUsize::new(0),

            lifecycle,
            completion_waiters: IrqTicketLock::new(WaiterList::new()),
            exec_waiters: IrqTicketLock::new(WaiterList::new()),

            futexes: FutexTable::new(),
        }))
    }

    pub fn new(init_table: HandleTable, name: String, credentials: Credentials) -> Process {
        let pool = Arc::new(MemPool::new_expandable(DEFAULT_PROCESS_MEMORY_LIMIT, DEFAULT_PROCESS_MEMORY_MAXIMUM, None));
        let group = TaskGroup::new();
        let proc =
            Self::new_unregistered(init_table, name, credentials, pool, group.clone()).expect("cannot create kernel process address space");
        group.admit(&proc).expect("a new group was just opened");
        register_process(&proc);
        proc
    }

    pub(super) fn require_self(&self) -> Result<Process, InvocationError> {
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
        info.set_name(&self.proc_name.lock());
        info.state = state;
        info.active_threads = self.active_threads.load(Ordering::Acquire);
        info.memory_usage = memory_usage;

        info.term_reason = term_reason;
        info.term_code = term_code;
        info.term_detail = term_detail;

        info
    }

    pub(super) fn claim_notifications(&self, signals: ProcSignalSet) -> Result<usize, InvocationError> {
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

    pub(super) fn deliver_signal(&self, signal: ProcSignal, sender_pid: usize) {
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

        if signal.ignored_by_default() {
            return;
        }

        Self::begin_termination_locked(&mut lifecycle, ProcTermination::signal(signal, sender_pid));
        drop(lifecycle);
        self.cancel_threads_for_termination();
    }

    pub fn send_signal(&self, signal: ProcSignal, sender_pid: usize) {
        match signal {
            ProcSignal::Kill => {
                self.request_terminate(ProcTermination::signal(signal, sender_pid));
            },
            _ => self.deliver_signal(signal, sender_pid),
        }
    }

    pub(super) fn claim_initial_notifications(&self, caught: ProcSignalSet) -> HandleID {
        if caught.is_empty() {
            return HandleID::NONE;
        };
        let receiver = Arc::new(NotificationReceiver::new(caught));
        let owner_handle = self.handles.write().insert(receiver.clone(), AccessRights::READ);
        self.lifecycle.lock().notification_claim = Some(NotificationClaim { owner_handle, receiver });
        owner_handle
    }

    pub(super) fn join_group(self: &Arc<Self>, group: Arc<TaskGroup>, authority: HandleAuthority) -> Result<(), InvocationError> {
        let mut handles = self.handles.write();
        let mut lifecycle = self.lifecycle.lock();
        if lifecycle.phase != ProcLifecycle::Running {
            return Err(InvocationError::InvalidArgument);
        }
        if Arc::ptr_eq(&lifecycle.task_group, &group) {
            return Ok(());
        };

        group.admit(self)?;
        let old = core::mem::replace(&mut lifecycle.task_group, group.clone());
        handles.insert_entry_at(TASK_GROUP_SLOT, HandleEntry::new(group, authority.derived_object(authority.rights)));
        drop(lifecycle);
        drop(handles);

        wake_all(old.leave(self.proc_id));
        Ok(())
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
        let task_group = lc.task_group.clone();
        let exit_recipient = core::mem::take(&mut lc.exit_recipient);

        drop(lc);
        wake_all(notification_wakers);
        wake_all(task_group.leave(self.proc_id));

        unregister_process(self.proc_id);

        let entries = {
            let mut handles = self.handles.write();
            handles.seal();
            core::mem::take(&mut handles.entries)
        };
        drop(entries);

        let wakers = self.completion_waiters.lock().take_wakers();
        wake_all(wakers);
        if let Some(exit_recipient) = exit_recipient.upgrade() {
            exit_recipient.send_signal(ProcSignal::ChildExited, self.proc_id);
        }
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
            self.unretired_threads.fetch_add(1, Ordering::AcqRel);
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
        // Plain Resume is idempotent and leaves the original recipient intact.
        let _ = self.start_initial_thread(None);
    }

    pub(super) fn start_initial_thread(&self, recipient: Option<&Process>) -> Result<(), InvocationError> {
        let mut lifecycle = self.lifecycle.lock();
        if !matches!(lifecycle.phase, ProcLifecycle::Running) {
            return Err(InvocationError::Terminating);
        }

        // Claim the initial thread and establish delivery under the same lock
        // that serializes termination. An already started process cannot be adopted.
        let thread = lifecycle.initial_thread.take().ok_or(InvocationError::InvalidArgument)?;
        if let Some(parent) = recipient {
            lifecycle.exit_recipient = Arc::downgrade(parent);
        }
        unsafe { enqueue_new_user_thread(thread) }
        Ok(())
    }

    pub fn finish_thread_retire(&self) {
        let prev = self.unretired_threads.fetch_sub(1, Ordering::AcqRel);
        assert!(prev != 0, "unregistered thread retired");
        wake_all(self.exec_waiters.lock().take_wakers());
    }

    pub fn finish_thread_reap(&self) {
        let prev = self.unreaped_threads.fetch_sub(1, Ordering::AcqRel);
        assert!(prev != 0, "unregistered thread reached the reaper");

        if prev == 1 && self.proc_id != 0 {
            debug_assert!(self.is_terminated());

            let template = self.lifecycle.lock().tls.take();
            drop(template);
            let addr_space = self.vmm.write().take();
            drop(addr_space);
        }
    }

    pub(crate) async fn wait_many(
        &self, ctx: InvokeContext<'_>, items_ptr: usize, count: usize, timeout: Option<AsyncSleep>,
    ) -> Result<usize, InvocationError> {
        let owner = self.require_self()?;
        ctx.wait(async {
            let wait = unsafe { WaitManyFuture::new(owner.as_ref(), ctx, items_ptr, count, timeout)? };
            wait.await
        })
        .await
    }

    fn begin_exec(&self) -> Result<ExecClaim<'_>, InvocationError> {
        let _vmm = self.vmm.write();
        let mut lifecycle = self.lifecycle.lock();
        if lifecycle.phase != ProcLifecycle::Running {
            return Err(InvocationError::Terminating);
        }
        if lifecycle.exec_in_progress {
            return Err(InvocationError::WouldBlock);
        }
        lifecycle.exec_in_progress = true;
        Ok(ExecClaim { process: self, armed: true })
    }

    fn resolve_exec_handles(
        &self, exec_handle: HandleID, interpreter: HandleID, cwd: HandleID, source: ChannelGrant, sink: ChannelGrant, report: ChannelGrant,
    ) -> Result<ExecHandles, InvocationError> {
        let handles = self.handles.read();
        let slot = |id: usize| handles.get(&HandleID(id)).ok_or(InvocationError::InvalidHandle).and_then(copy_entry);
        let optional = |id: HandleID, rights: AccessRights| (id != HandleID::NONE).then(|| handles.resolve(id, rights)).transpose();
        let channel = |channel, rights| resolve_channel(&handles, channel, rights);
        let inherit = |id: HandleID| {
            let entry = handles.resolve_entry(id, AccessRights::new())?;
            entry.inherited(entry.authority.rights, entry.authority.descendant_rights)
        };

        Ok(ExecHandles {
            executable: handles.resolve(exec_handle, AccessRights::READ | AccessRights::EXECUTE)?,
            interpreter: optional(interpreter, AccessRights::READ | AccessRights::EXECUTE)?,
            root: inherit(HandleID(0))?,
            this: slot(1)?,
            pool: slot(4)?,
            cwd: inherit(cwd)?,
            source: channel(source, AccessRights::READ)?,
            sink: channel(sink, AccessRights::WRITE)?,
            report: channel(report, AccessRights::WRITE)?,
            group: handles.get(&TASK_GROUP_SLOT).map(inherit_group).transpose()?,
        })
    }

    async fn build_image(
        &self, ctx: InvokeContext<'_>, bufs: &StartupBuffers, handles: ExecHandles, caught: ProcSignalSet,
    ) -> Result<NewImage, InvocationError> {
        let ExecHandles { executable, interpreter, root, this, pool, cwd, source, sink, report, group } = handles;

        let slot = RwLock::new(Some(VirtMemManager::try_new(&ALLOCATOR).map_err(|_| InvocationError::OutOfMemory)?));
        let load = load_elf(&executable, interpreter, &slot, self.default_pool.state(), ctx).await?;

        let (root_rights, root_descendant_rights) = (root.authority.rights, root.authority.descendant_rights);
        let (cwd_rights, cwd_descendant_rights) = (cwd.authority.rights, cwd.authority.descendant_rights);
        let (has_source, has_sink, has_report) = (source.is_some(), sink.is_some(), report.is_some());

        let mut table = HandleTable::new();
        table.insert_entry_at(HandleID(0), root);
        table.insert_entry_at(HandleID(1), this);
        table.insert_entry_at(HandleID(4), pool);
        table.insert_entry_at(HandleID(5), cwd);
        if let Some(source) = source {
            table.insert_entry_at(HandleID(2), source);
        }
        if let Some(sink) = sink {
            table.insert_entry_at(HandleID(3), sink);
        }
        if let Some(report) = report {
            table.insert_entry_at(HandleID(6), report);
        }
        let task_group_handle = match group {
            Some(group) => {
                table.insert_entry_at(TASK_GROUP_SLOT, group);
                TASK_GROUP_SLOT
            },
            None => HandleID::NONE,
        };

        let grants = resolve_grants(&self.handles.read(), &mut table, &bufs.grants)?;

        let claim = (!caught.is_empty()).then(|| {
            let receiver = Arc::new(NotificationReceiver::new(caught));
            let owner_handle = table.insert(receiver.clone(), AccessRights::READ);
            NotificationClaim { owner_handle, receiver }
        });
        let notifications_handle = claim.as_ref().map_or(HandleID::NONE, |claim| claim.owner_handle);

        let stack_size = ProcessEnvironment::stack_size(&grants, &bufs.args, bufs.argc, &bufs.env, &bufs.exec_path, &bufs.startup);
        let mut prepared = PreparedStack::new(stack_size, load.tls.as_deref(), self.default_pool.state(), true)?;
        let (stack, fs_base) = prepared.reserve(slot.write().as_mut().ok_or(InvocationError::InvalidHandle)?)?;

        let initpkg = ProcessInitPackage {
            root_handle: HandleID(0),
            self_handle: HandleID(1),
            source_handle: if has_source { HandleID(2) } else { HandleID::NONE },
            sink_handle: if has_sink { HandleID(3) } else { HandleID::NONE },
            report_handle: if has_report { HandleID(6) } else { HandleID::NONE },
            memory_pool_handle: HandleID(4),
            cwd_handle: HandleID(5),

            capabilities_ptr: null(),
            capabilities_len: grants.len(),

            argc: 0,
            argv: null(),
            exec_path: null(),
            envp: null(),

            root_rights,
            root_descendant_rights,
            cwd_rights,
            cwd_descendant_rights,

            startup_ptr: null(),
            startup_len: bufs.startup.len(),
            notifications_handle,
            task_group_handle,
        };

        let (pkg_vaddr, stack_top) = ProcessEnvironment::inject(
            &prepared.vmo,
            stack.base,
            prepared.stack_end,
            &grants,
            &bufs.args,
            bufs.argc,
            &bufs.env,
            &bufs.exec_path,
            &bufs.startup,
            initpkg,
            load.entry_point,
            load.phdr_addr,
            load.phnum,
            load.base_addr,
        )?;

        let vmm = slot.write().take().ok_or(InvocationError::InvalidHandle)?;
        let root = vmm.address_space_root();

        Ok(NewImage {
            tls: load.tls,
            vmm,
            root,
            table,
            claim,
            name: bufs.name.clone(),
            // as spawn's initial thread: rsp at argc, the package in rdi
            entry: UserEntry { fs_base, ip: load.interpreter_entry.unwrap_or(load.entry_point), sp: stack_top, arg: pkg_vaddr },
        })
    }

    fn commit_exec(&self, mut claim: ExecClaim<'_>, image: NewImage) -> Result<UserEntry, InvocationError> {
        let NewImage { tls, vmm, root, mut table, claim: new_claim, name, entry } = image;

        let mut handles = self.handles.write();
        let mut lifecycle = self.lifecycle.lock();

        if lifecycle.phase != ProcLifecycle::Running {
            return Err(InvocationError::Terminating);
        }

        if let Some(current) = handles.get(&TASK_GROUP_SLOT) {
            table.insert_entry_at(TASK_GROUP_SLOT, inherit_group(current)?);
        }

        let old_tls = core::mem::replace(&mut lifecycle.tls, tls);
        let old_claim = core::mem::replace(&mut lifecycle.notification_claim, new_claim);
        lifecycle.exec_in_progress = false;
        claim.armed = false;

        let old_table = core::mem::replace(&mut *handles, table);
        drop(lifecycle);
        drop(handles);

        let old_vmm = {
            let mut slot = self.vmm.write();
            let int_state = interrupts_enabled();
            disable_interrupts();
            let old = slot.replace(vmm);
            self.root_addr.store(root, Ordering::Release);
            load_cr3(root as u64);
            if int_state {
                enable_interrupts();
            }
            old
        };

        self.futexes.clear();
        *self.proc_name.lock() = name;

        wake_all(old_claim.map(|claim| claim.receiver.release()).unwrap_or_default());
        drop(old_table);
        drop(old_tls);
        drop(old_vmm); // drops the old PrivateFileVmos, which lifts ETXTBSY on the old binary

        Ok(entry)
    }

    pub(super) async fn execute(&self, ctx: InvokeContext<'_>, op: ProcOp) -> Result<usize, InvocationError> {
        let ProcOp::Execute { request_ptr, request_len } = op else {
            return Err(InvocationError::InvalidArgument);
        };

        // copy and resolve everything; a failure here changes nothing
        let request = unsafe { copy_request(ctx, request_ptr, request_len, IMAGE_REQUEST_LEN)? };
        let request = decode_image_request(&request).map_err(|_| InvocationError::InvalidArgument)?;
        let bufs = unsafe { StartupBuffers::copy_in(ctx, &request)? };
        let handles = self.resolve_exec_handles(
            request.exec_handle,
            request.interpreter,
            request.cwd_handle,
            request.source,
            request.sink,
            request.report,
        )?;

        ProcessNamespace::validate_spawn(&handles.root, &handles.cwd).await?;
        let claim = self.begin_exec()?;
        let image = self.build_image(ctx, &bufs, handles, request.caught).await?;

        let me = unsafe { (*current_core_mut().scheduler.get_current_thread()).thread_id };
        ctx.wait(OthersGone { process: self, me, waiter: AsyncWaiter::new() }).await?;

        let entry = self.commit_exec(claim, image)?;

        let thread = current_core_mut().scheduler.get_current_thread();
        unsafe {
            (*thread).fs_base = entry.fs_base;
            set_user_thread_pointer(entry.fs_base);
            reset_extended_context((*thread).extended_context);
            // a SpawnThread thread's stack belonged to the old image
            (*thread).managed_user_stack = None;
            (*thread).exec_entry = Some(entry);
            (*thread).name = ThreadName::EMPTY;
        }

        Ok(0) // dispatch_syscall sees exec_entry and never delivers this
    }
}
