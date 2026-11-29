use core::mem::forget;

use hal::interrupts::{
    disable_interrupts,
    enable_interrupts,
    interrupts_enabled,
};

use crate::cpu::current_core_mut;
use crate::sync::{
    MutexGuard,
    IrqTicketLock,
};
use crate::sched::dispatch::wake_thread;
use crate::sched::scheduler::ScheduleReason;
use crate::sched::wait::WaitQueue;
use crate::sched::{
    ThreadState,
};

struct CondVar {
    wait_queue: IrqTicketLock<WaitQueue>,
}

impl CondVar {
    pub const fn new() -> Self { Self { wait_queue: IrqTicketLock::new(WaitQueue::new()) } }

    pub fn wait<'a, T>(&self, guard: MutexGuard<'a, T>) -> MutexGuard<'a, T> {
        let int_state = interrupts_enabled();
        disable_interrupts();
        let mut queue = self.wait_queue.lock();
        let current_thread = current_core_mut().scheduler.get_current_thread();
        unsafe {
            (*current_thread).transition(ThreadState::Running, ThreadState::Blocked).expect("condvar waiter was not running")
        };
        queue.push(current_thread);

        let mutex = guard.mutex;
        forget(guard);

        mutex.unlock();
        drop(queue);

        current_core_mut().scheduler.schedule(ScheduleReason::Blocked);

        if int_state {
            enable_interrupts()
        };

        mutex.lock()
    }

    pub fn notify_one(&self) {
        let int_state = interrupts_enabled();
        disable_interrupts();
        let mut queue = self.wait_queue.lock();
        let current_thread = queue.pop();
        if !current_thread.is_null() {
            wake_thread(current_thread);
        }
        if int_state {
            enable_interrupts()
        };
    }

    pub fn notify_all(&self) {
        let int_state = interrupts_enabled();
        disable_interrupts();
        let mut queue = self.wait_queue.lock();
        loop {
            let current_thread = queue.pop();
            if current_thread.is_null() {
                break;
            }
            wake_thread(current_thread);
        }
        if int_state {
            enable_interrupts()
        };
    }
}
