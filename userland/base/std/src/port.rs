use vespertine_abi::{
    HandleID,
    PortEvent,
    Signal,
};
use vsys::{
    NO_DEADLINE,
    sys_close,
    sys_create_port,
    sys_port_subscribe,
    sys_take,
};

use crate::{
    StdResult,
    env,
};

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
    pub fn new(capacity: usize) -> StdResult<Self> { Ok(Self { handle: sys_create_port(env::memory_pool(), capacity)? }) }

    pub fn handle(&self) -> HandleID { self.handle }

    pub fn subscribe(&self, source: HandleID, signals: Signal, cookie: u64) -> StdResult<Subscription> {
        Ok(Subscription { handle: sys_port_subscribe(self.handle, source, signals, cookie)? })
    }

    pub fn wait(&self, events: &mut [PortEvent]) -> StdResult<usize> { Ok(sys_take(self.handle, events, NO_DEADLINE)?) }

    pub fn wait_until(&self, events: &mut [PortEvent], deadline_ns: u64) -> StdResult<usize> {
        Ok(sys_take(self.handle, events, deadline_ns)?)
    }
}

impl Drop for Port {
    fn drop(&mut self) {
        let _ = sys_close(self.handle);
    }
}
