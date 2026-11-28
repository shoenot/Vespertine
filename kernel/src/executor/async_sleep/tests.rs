use core::pin::Pin;
use core::task::{
    Context,
    Poll,
};

use crate::tests::support::counting_waker;

use super::AsyncSleep;
use crate::time::callout::{
    TimerRegistration,
    dispatch_timer,
};

fn poll_sleep(sleep: &mut AsyncSleep, context: &mut Context<'_>) -> Poll<()> { Pin::new(sleep).poll(context) }

fn armed_sleep() -> AsyncSleep { AsyncSleep { target_ticks: usize::MAX, armed: true, registration: TimerRegistration::new() } }

fn test_dropping_armed_sleep_prevents_wake() {
    let mut sleep = armed_sleep();
    let registration = sleep.registration();
    let (counter, waker) = counting_waker();
    assert!(poll_sleep(&mut sleep, &mut Context::from_waker(&waker)).is_pending());

    drop(sleep);
    dispatch_timer(registration);
    assert_eq!(counter.count(), 0);
}

fn test_polling_with_new_waker_replaces_stored_waker() {
    let mut sleep = armed_sleep();
    let registration = sleep.registration();
    let (counter1, waker1) = counting_waker();
    let (counter2, waker2) = counting_waker();

    assert!(poll_sleep(&mut sleep, &mut Context::from_waker(&waker1)).is_pending());
    assert!(poll_sleep(&mut sleep, &mut Context::from_waker(&waker2)).is_pending());

    dispatch_timer(registration);
    assert_eq!(counter1.count(), 0);
    assert_eq!(counter2.count(), 1);
}

fn test_firing_timer_wakes_once() {
    let mut sleep = armed_sleep();
    let registration = sleep.registration();
    let (counter, waker) = counting_waker();
    assert!(poll_sleep(&mut sleep, &mut Context::from_waker(&waker)).is_pending());

    dispatch_timer(registration.clone());
    dispatch_timer(registration.clone());
    assert_eq!(counter.count(), 1);

    registration.cancel();
    dispatch_timer(registration);
    assert_eq!(counter.count(), 1, "cancelling an expired timer woke its waiter");
}

pub(super) fn run() {
    crate::klogln!(Info, "Test/Timer", "Drop cancels sleep");
    test_dropping_armed_sleep_prevents_wake();
    crate::klogln!(Info, "Test/Timer", "Update sleep waker");
    test_polling_with_new_waker_replaces_stored_waker();
    crate::klogln!(Info, "Test/Timer", "Sleep fires once");
    test_firing_timer_wakes_once();
}
