# Process and thread lifecycle

A process owns an address space, a handle table, credentials, and a default memory pool. Its threads share those resources. Each thread has its own context and kernel stack, and the scheduler runs threads independently. The `ProcessControlBlock` tracks both how many threads are active and how many still need to be reaped.

```rust
pub struct ProcessControlBlock {
    pub proc_id: usize,
    pub proc_name: String,
    pub credentials: Credentials,

    pub handles: RwLock<HandleTable>,
    pub vmm: RwLock<Option<VirtMemManager>>,
    pub memory: Arc<VmAccounting>,
    pub default_pool: Arc<MemPool>,
    pub root_addr: usize,

    threads: IrqTicketLock<Vec<*mut Thread>>,
    pub active_threads: AtomicUsize,
    unreaped_threads: AtomicUsize,

    pub lifecycle: IrqTicketLock<LifecycleState>,
    pub completion_waiters: IrqTicketLock<WaiterList>,

    pub futexes: FutexTable,
}

```

`ProcManOp::Spawn` takes an executable handle, credentials, and the handles the child should start with. The executable handle must grant `READ | EXECUTE`. The kernel creates a fresh handle table containing the child's root, working directory, and optionally sink, source, and any explicit capability grants. The caller can grant rights it already holds, and it receives the child's process handle. An immediate launch delivers `ChildExited` to the creator.

With `start_suspended`, the kernel holds the initial thread off the ready queues. Plain `ProcOp::Resume` starts it without subscribing to exit notifications and remains idempotent. `ProcOp::ResumeAsChild` installs a weak reference to its caller and starts the thread under the same lifecycle lock. It fails if the thread was already started or termination won the race. A launcher client can therefore record the returned handle in its child table before requesting notification. The recipient survives image replacement. Completion waiters wake before notification, and exit status remains available through the process handle.

The ELF loader creates mappings for the loadable segments and copies their file data into anonymous backing. The kernel prepares the initial user stack with argc, argv, env (empty for now) and an auxiliary vector that points to Vespertine's `ProcessInitPackage`. The package gives the runtime its startup handles and grants. If the ELF specifies an interpreter, the kernel loads it and starts the first thread at the interpreter's entry point. Otherwise, it starts at the executable's entry point. 

### Threads
A running process can create another thread by invoking `ProcOp::SpawnThread` on its self handle. It supplies the entry point, argument, stack size and priority. The new thread gets attached to a `ThreadObject`, the handle to which gets returned to the calling process. The process can then invoke on that handle for operations such as join and kill. 

A thread can exit on its own. Process wide exit, a kill request or a fatal userspace fault can put the process into a `Terminating` state. The kernel requests cancellation of its remaining threads. Interruptible kernel waits can wake and unwind, and active syscalls can reach the kernel return path before the scheduler retires its thread. When the last active thread exists, the process becomes `Terminated`, leaves the process registry, and has its handle table cleared. Existing process handles can still report their exit statuses.
