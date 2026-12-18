//! Interrupt object: deliveries are counted until Acknowledge, and observers are
//! woken from the core's interrupt worker, never from the handler.

use vespertine_abi::Signal;

use crate::executor::waiter::AsyncWaiter;
use crate::object::KernelObject;
use crate::object::interrupt::Interrupt;
use crate::tests::support::{
    WakeCounter,
    counting_waker,
};
use crate::time::sleep;

/// delivery goes through this core's worker; give it a bounded time
fn wait_for(counter: &WakeCounter, at_least: usize) {
    for _ in 0..1000 {
        if counter.count() >= at_least {
            return;
        }
        sleep(1_000_000);
    }
    panic!("interrupt delivery timed out");
}

fn test_acknowledge_counts_every_delivery() {
    let interrupt = Interrupt::synthetic();
    let waiter = AsyncWaiter::new();
    let (counter, waker) = counting_waker();
    assert_eq!(interrupt.current_signals(), Signal(0));

    interrupt.register_waiter(Signal::READABLE, &waiter, &waker).unwrap();
    interrupt.fire();
    wait_for(&counter, 1);
    assert_eq!(interrupt.current_signals(), Signal::READABLE);

    // a second delivery before Acknowledge is counted, not lost
    interrupt.register_waiter(Signal::READABLE, &waiter, &waker).unwrap();
    interrupt.fire();
    wait_for(&counter, 2);
    assert_eq!(interrupt.acknowledge(), 2);
    assert_eq!(interrupt.current_signals(), Signal(0));

    // and the first delivery after Acknowledge wakes observers again
    interrupt.register_waiter(Signal::READABLE, &waiter, &waker).unwrap();
    interrupt.fire();
    wait_for(&counter, 3);
    assert_eq!(interrupt.acknowledge(), 1);

    waiter.deactivate();
}

fn test_drop_wakes_observers() {
    let interrupt = Interrupt::synthetic();
    let waiter = AsyncWaiter::new();
    let (counter, waker) = counting_waker();

    interrupt.register_waiter(Signal::READABLE, &waiter, &waker).unwrap();
    drop(interrupt);
    assert_eq!(counter.count(), 1, "dropping an interrupt must wake its observers");
    waiter.deactivate();
}

pub(super) fn run() {
    test_acknowledge_counts_every_delivery();
    test_drop_wakes_observers();
    crate::klogln!(Info, "Test/Interrupt", "Acknowledge counting and drop wake");
}
