use alloc::sync::Arc;
use core::ptr::null_mut;
use core::sync::atomic::{
    AtomicUsize,
    Ordering,
};

use hal::interrupts::{
    disable_interrupts,
    enable_interrupts,
};

use crate::cpu::{
    KernelCoreData,
    current_core_mut,
};
use crate::impl_queue_methods;
use crate::object::interrupt::InterruptInner;
use crate::process::KERNEL_PROCESS;
use crate::sched::ThreadState;
use crate::sched::dispatch::{
    cancel_block_if_awoken,
    create_tcb,
    wake_thread,
};
use crate::sched::priority::ThreadPriority;
use crate::sched::scheduler::ScheduleReason;

const DEFERRED_SLOTS: usize = 256;

pub struct DeferredQueue {
    head: *mut InterruptInner,
    tail: *mut InterruptInner,
    queue_length: AtomicUsize,
}

unsafe impl Send for DeferredQueue {}

impl DeferredQueue {
    pub const fn new() -> Self { Self { head: null_mut(), tail: null_mut(), queue_length: AtomicUsize::new(0) } }
}

impl_queue_methods!(DeferredQueue, InterruptInner, head, tail, shared);

/// called by a handler with interrupts off
pub(crate) fn defer(item: *const InterruptInner) {
    let core = current_core_mut();
    core.deferred_interrupts.lock().push(item.cast_mut());
    core.interrupt_worker_awoken.store(true, Ordering::Release);
    if !core.interrupt_worker_tcb.is_null() {
        wake_thread(core.interrupt_worker_tcb);
    }
}

pub extern "C" fn interrupt_worker(_arg: usize) -> ! {
    loop {
        current_core_mut().interrupt_worker_awoken.store(false, Ordering::Release);

        loop {
            let item = current_core_mut().deferred_interrupts.lock().pop();
            if item.is_null() {
                break;
            };
            let inner = unsafe { Arc::from_raw(item) }; // the queue's reference, released after delivery
            inner.deliver();
        }

        disable_interrupts();
        let thread = unsafe { &*current_core_mut().scheduler.current_thread };
        thread.transition(ThreadState::Running, ThreadState::Blocked).expect("interrupt worker was not running");
        if cancel_block_if_awoken(thread, &current_core_mut().interrupt_worker_awoken) {
            enable_interrupts();
            continue;
        }
        current_core_mut().scheduler.schedule(ScheduleReason::Blocked);
        enable_interrupts();
    }
}

pub fn init_interrupt_worker(data_ptr: *mut KernelCoreData) {
    assert!(!data_ptr.is_null(), "interrupt worker core data was null");
    unsafe {
        let core_data = &mut *data_ptr;
        let tcb = create_tcb(interrupt_worker as *const () as usize, 0, ThreadPriority::HIGH, KERNEL_PROCESS.clone()).unwrap();
        (*tcb).pin_to_core(core_data.logical_id);
        core_data.interrupt_worker_tcb = tcb;
        core_data.scheduler.push(tcb);
    }
}
