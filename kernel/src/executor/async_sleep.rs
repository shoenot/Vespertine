use alloc::sync::Arc;
use core::pin::Pin;
use core::task::{
    Context,
    Poll,
};

use hal::interrupts::{
    disable_interrupts,
    enable_interrupts,
    interrupts_enabled,
};

use crate::cpu::current_core_mut;
use crate::time::callout::{
    Callout,
    TimerRegistration,
};
use crate::time::{
    get_time,
    ns_to_ticks,
    update_hardware_timer,
};

pub struct AsyncSleep {
    target_ticks: usize,
    armed: bool,
    registration: Arc<TimerRegistration>,
}

impl Future for AsyncSleep {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        if self.registration.is_fired() || get_time() >= self.target_ticks {
            self.registration.cancel();
            return Poll::Ready(());
        }

        self.registration.register(cx.waker());

        if !self.armed {
            self.armed = true;

            // AsyncSleep callouts are armed on the polling CPU.
            // Futures using AsyncSleep must not migrate between executors.
            let callout = Callout { wake_time: self.target_ticks, registration: Arc::clone(&self.registration) };

            let interrupts_enabled = interrupts_enabled();
            disable_interrupts();
            current_core_mut().callout_queue.lock().push(callout);
            update_hardware_timer();
            if interrupts_enabled {
                enable_interrupts()
            };
        }

        Poll::Pending
    }
}

pub fn sleep_async(ms: usize) -> AsyncSleep { sleep_async_ns(ms.saturating_mul(1_000_000)) }

pub fn sleep_async_ns(ns: usize) -> AsyncSleep {
    sleep_until_ticks(get_time().saturating_add(ns_to_ticks(ns)))
}

pub fn sleep_until_ticks(target_ticks: usize) -> AsyncSleep {
    AsyncSleep { target_ticks, armed: false, registration: TimerRegistration::new() }
}

impl Drop for AsyncSleep {
    fn drop(&mut self) { self.registration.cancel(); }
}

#[cfg(feature = "diagnostics")]
impl AsyncSleep {
    pub(crate) fn registration(&self) -> Arc<TimerRegistration> { self.registration.clone() }
}

#[cfg(feature = "diagnostics")]
mod tests;

#[cfg(feature = "diagnostics")]
pub(super) fn run_diagnostic_tests() { tests::run(); }
