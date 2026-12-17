use vespertine_abi::{HandleID, PortEvent, Signal};
use vsys::{sys_close, sys_create_port, sys_port_subscribe, sys_port_wait, sys_port_wait_until};

use crate::{StdResult, env};

pub struct Port {
    handle: HandleID,
}

#[must_use = "dropping a Subscription unsubscribes immediately"]
pub struct Subscription {
    handle: HandleID,
}

impl Drop for Subscription {
    fn drop(&mut self) { let _ = sys_close(self.handle); }
}

impl Port {
    pub fn new(capacity: usize) -> StdResult<Self> {
        Ok(Self { handle: sys_create_port(env::memory_pool(), capacity)? })
    }

    pub fn handle(&self) -> HandleID { self.handle }

    pub fn subscribe(&self, source: HandleID, signals: Signal, cookie: u64) -> StdResult<Subscription> {
        Ok(Subscription { handle: sys_port_subscribe(self.handle, source, signals, cookie)? })
    }

    pub fn wait(&self, events: &mut [PortEvent]) -> StdResult<usize> { Ok(sys_port_wait(self.handle, events)?) }

    pub fn wait_until(&self, events: &mut [PortEvent], deadline_ns: usize) -> StdResult<usize> {
        Ok(sys_port_wait_until(self.handle, events, deadline_ns)?)
    }
}
