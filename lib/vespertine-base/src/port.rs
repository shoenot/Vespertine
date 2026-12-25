use vespertine_abi::{
    HandleID,
    PortEvent,
    Signal,
};
use vsys::{
    NO_DEADLINE,
    sys_create_port,
    sys_port_subscribe,
    sys_take,
};

use crate::{
    Error,
    Handle,
};

#[derive(Debug)]
pub struct Port(Handle);

#[derive(Debug)]
#[must_use = "dropping a Subscription unsubscribes immediately"]
pub struct Subscription {
    _handle: Handle,
}

impl Port {
    /// `pool` pays for the subscriptions
    pub fn new(pool: HandleID, capacity: usize) -> Result<Self, Error> { Ok(Self(Handle::from_id(sys_create_port(pool, capacity)?))) }

    pub fn handle(&self) -> HandleID { self.0.id() }

    pub fn subscribe(&self, source: HandleID, signals: Signal, cookie: u64) -> Result<Subscription, Error> {
        let handle = sys_port_subscribe(self.handle(), source, signals, cookie)?;
        Ok(Subscription { _handle: Handle::from_id(handle) })
    }

    pub fn wait(&self, events: &mut [PortEvent]) -> Result<usize, Error> { self.wait_until(events, NO_DEADLINE) }

    pub fn wait_until(&self, events: &mut [PortEvent], deadline_ns: u64) -> Result<usize, Error> {
        Ok(sys_take(self.handle(), events, deadline_ns)?)
    }
}
