use vespertine_abi::HandleID;
use vsys::{
    NO_DEADLINE,
    sys_close,
    sys_take,
};

use crate::StdResult;

#[derive(Debug)]
pub struct Interrupt {
    handle: HandleID,
}

impl Interrupt {
    pub(crate) fn from_handle(handle: HandleID) -> Self { Self { handle } }

    pub fn handle(&self) -> HandleID { self.handle }

    /// deliveries since the last take, resetting the count. 0 if none, never blocks
    pub fn take(&self) -> StdResult<u64> { self.take_until(0) }

    /// blocks until at least one delivery, then takes the count
    pub fn wait(&self) -> StdResult<u64> { self.take_until(NO_DEADLINE) }

    fn take_until(&self, deadline_ns: u64) -> StdResult<u64> {
        let mut count = [0u64];
        let taken = sys_take(self.handle, &mut count, deadline_ns)?;
        Ok(if taken == 0 { 0 } else { count[0] })
    }
}

impl Drop for Interrupt {
    fn drop(&mut self) { let _ = sys_close(self.handle); }
}
