use vespertine_abi::HandleID;
use vsys::{
    NO_DEADLINE,
    sys_take,
};

use crate::{
    Error,
    Handle,
};

#[derive(Debug)]
pub struct Interrupt(Handle);

impl Interrupt {
    /// takes ownership, the caller must not close `handle` afterwards
    pub fn from_handle(handle: HandleID) -> Self { Self(Handle::from_id(handle)) }

    pub fn handle(&self) -> HandleID { self.0.id() }

    /// deliveries since the last take, resetting the count. 0 if none, never blocks
    pub fn take(&self) -> Result<u64, Error> { self.take_until(0) }

    /// blocks until at least one delivery, then takes the count
    pub fn wait(&self) -> Result<u64, Error> { self.take_until(NO_DEADLINE) }

    fn take_until(&self, deadline_ns: u64) -> Result<u64, Error> {
        let mut count = [0u64];
        let taken = sys_take(self.handle(), &mut count, deadline_ns)?;
        Ok(if taken == 0 { 0 } else { count[0] })
    }
}
