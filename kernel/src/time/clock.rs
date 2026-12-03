use core::sync::atomic::Ordering;

use vespertine_common::datetime::datetime_to_epoch;

use crate::cpu::current_core_mut;
use crate::executor::async_sleep::sleep_async_ns;
use crate::executor::syscall_bridge::block_on;
use crate::sched::dispatch::wake_thread;
use crate::sched::priority::ThreadPriority;
use crate::sync::KernelOnceCell;

static BOOT_RTC_TIMESTAMP: KernelOnceCell<i64> = KernelOnceCell::new();
static BOOT_TIMESTAMP: KernelOnceCell<i64> = KernelOnceCell::new();

pub fn get_rtc_unix_timestamp() -> i64 { datetime_to_epoch(hal::timer::read_rtc()) }

pub fn init_realtime() {
    BOOT_RTC_TIMESTAMP.get_or_init(|| get_rtc_unix_timestamp());
    BOOT_TIMESTAMP.get_or_init(|| get_time() as i64);
}

pub fn get_boot_time() -> i64 { *BOOT_RTC_TIMESTAMP }

pub fn get_uptime_ns() -> i64 {
    let elapsed_ticks = (get_time() as i64 - *BOOT_TIMESTAMP).max(0) as u128;
    let fq = hal::timer::counter_frequency() as u128;
    ((elapsed_ticks * 1_000_000_000) / fq) as i64
}

/// Convert a deadline in the uptime clock domain to the hardware counter.
pub fn uptime_deadline_ticks(ns: usize) -> usize {
    let ticks = (ns as u128 * hal::timer::counter_frequency() as u128).div_ceil(1_000_000_000);
    (*BOOT_TIMESTAMP as usize).saturating_add(usize::try_from(ticks).unwrap_or(usize::MAX))
}

// add time passed between boot timestamp and current timestamp to boot rtc timestamp
// this is because rtc is not very accurate
pub fn get_realtime() -> (i64, i64) {
    let current_time = get_time() as i64;
    let elapsed_ticks = current_time - *BOOT_TIMESTAMP;
    let frequency = hal::timer::counter_frequency() as i64;

    let seconds_passed = elapsed_ticks / frequency;
    let remainder_ticks = elapsed_ticks % frequency;
    let total_seconds = *BOOT_RTC_TIMESTAMP + seconds_passed;
    let nanos = (remainder_ticks * 1_000_000_000) / frequency;

    (total_seconds, nanos)
}

pub fn arm_sleep_ns(ns: usize) { hal::timer::arm_relative_ns(ns); }

pub fn arm_sleep_ticks(ticks: usize) { hal::timer::arm_relative_ticks(ticks); }

pub fn ns_to_ticks(ns: usize) -> usize { hal::timer::ns_to_ticks(ns) }

// time since timer started, in nanoseconds
pub fn get_time() -> usize { hal::timer::read_counter() }

// compares the current quantum and the next callout and sets timer to the earlier of the two.
pub fn update_hardware_timer() {
    let core_data = current_core_mut();
    let current_time = get_time();

    let mut next_event = unsafe {
        if !core_data.scheduler.current_thread.is_null() && (*core_data.scheduler.current_thread).effective_priority != ThreadPriority::IDLE
        {
            (*core_data.scheduler.current_thread).quantum_expiry
        } else {
            usize::MAX
        }
    };

    let mut arm_hardware = true;

    {
        let queue = core_data.callout_queue.lock();
        if let Some(earliest) = queue.peek() {
            if earliest.wake_time < next_event {
                next_event = earliest.wake_time;
            }

            if earliest.wake_time <= current_time {
                arm_hardware = false;
            }
        }
    }

    if !arm_hardware {
        let td_tcb_ptr = core_data.timer_daemon_tcb;
        if !td_tcb_ptr.is_null() {
            core_data.timer_daemon_awoken.store(true, Ordering::Release);
            wake_thread(td_tcb_ptr);
        }
    }

    if arm_hardware && next_event != usize::MAX {
        let diff = next_event.saturating_sub(current_time).max(1);
        arm_sleep_ticks(diff);
    } else if arm_hardware {
        hal::timer::stop();
    }
}

pub fn sleep(ns: usize) { block_on(sleep_async_ns(ns)) }
