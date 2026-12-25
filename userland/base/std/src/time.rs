use vsys::sys_get_monotonic_time;

use crate::Error;

/// nanoseconds since boot, the clock kernel deadlines are on
pub fn get_monotonic_time() -> Result<usize, Error> { sys_get_monotonic_time().map_err(Error::from) }
