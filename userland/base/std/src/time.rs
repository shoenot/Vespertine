use vsys::{sys_get_monotonic_time, sys_get_time, sys_sleep};
use crate::Error;

pub struct Time;

impl Time {
    pub fn now() -> Result<(usize, usize), Error> {
        sys_get_time().map_err(Error::from)
    }

    pub fn sleep_ms(ms: usize) -> Result<(), Error> {
        let ns = ms.checked_mul(1_000_000)
            .ok_or_else(|| Error::invalid_argument("Sleep argument flow converting from ms to ns".into()))?;
        sys_sleep(ns).map_err(Error::from)
    }

    pub fn sleep(ns: usize) {
        sys_sleep(ns).expect("Failed to sleep")
    }
}

// nanoseconds
pub fn get_monotonic_time() -> Result<usize, Error> {
    sys_get_monotonic_time().map_err(Error::from)
}
