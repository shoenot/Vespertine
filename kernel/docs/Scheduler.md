# Scheduler

Vespertine schedules threads. Each CPU has its own `SchedulerState`:

```rust
pub struct SchedulerState {
    pub core_logical_id: usize,

    pub queue_length: AtomicUsize,
    pub ready_queue_heads: [*mut Thread; 32],
    pub ready_queue_tails: [*mut Thread; 32],
    pub active_priorities: u32,

    pub sleep_queue_head: *mut Thread,
    pub mailbox: TicketLock<TCBQueue>,
    pub idle_thread: *mut Thread,

    pub current_thread: *mut Thread,
}
```

A thread control block (`Thread`) holds its execution context, assigned CPU, base and effective priorities, and atomic state. The four states are Ready, Running, Blocked and Terminated.

The local ready queues are lockless because each CPU owns its own queues and mutates them with local interrupts disabled. The queues are intrusive linked lists. On the owning CPU, enqueue and dequeue can update the queue directly. Other CPUs hand work to a CPU through a mailbox protected by a ticket lock. A remote wakeup queues the ready thread in the assigned CPU's mailbox and sends a reschedule IPI. The receiving CPU drains its mailbox into its local ready queues when it schedules. 

### Scheduler flow:

1. Disable local interrupts. If there is a pending work-steal request, remove a low-priority, migratable ready thread that is *not pinned*, change the thread's assigned CPU and deliver it to the requester's mailbox. (Work is only donated if there are at least two ready threads and if there is a migratable candidate)
2. Drain the mailbox, then select the highest priority eligible thread from the ready queues:
	-  If a different thread from the current one is ready, put the current thread at the tail of its effective priority queue if its still runnable and is a regular thread.
	- If there was no ready candidate, keep the current thread running if possible.
	- Else, fall back to the idle thread. If possible, send a work steal request to a remote CPU after sampling their queue lengths, and send an IPI.
3. Refresh the next thread's quantum deadline when required, set its kernel stack, and set the hardware timer. If the selected thread differs from the current one, switch address spaces as needed, set the user thread pointer, and do a context switch. 

The CPU with the smallest ready + mailbox count is selected when spawning new threads.

A terminated running thread is handed off for reclamation after switching away from its stack. The reaper thread drains the locked graveyard queue, waits for outstanding thread pins, releases resources and publishes completion for thread joiners.
