use alloc::vec::Vec;

use vespertine_abi::{
    HandleID,
    Signal,
    WaitItem,
};
use vsys::{
    sys_get_monotonic_time,
    sys_wait_many,
    sys_wait_many_until,
};

use crate::Error;

pub struct Waiter {
    items: Vec<WaitItem>,
}

impl Waiter {
    pub fn new() -> Self { Self { items: Vec::new() } }

    pub fn on(mut self, handle: HandleID, signal: Signal) -> Self {
        self.items.push(WaitItem { handle, signal, pending: Signal(0) });
        self
    }

    pub fn readable(self, handle: HandleID) -> Self { self.on(handle, Signal::READABLE) }

    pub fn writeable(self, handle: HandleID) -> Self { self.on(handle, Signal::WRITABLE) }

    pub fn wait(&mut self) -> Result<(), Error> {
        let len = self.items.len();
        sys_wait_many(&mut self.items, len)?;
        Ok(())
    }

    /// how many items are ready, 0 once the deadline passes
    pub fn wait_until(&mut self, deadline_ns: usize) -> Result<usize, Error> {
        let len = self.items.len();
        Ok(sys_wait_many_until(&mut self.items, len, deadline_ns as u64)?)
    }

    pub fn ready(&self, idx: usize) -> bool { self.items.get(idx).is_some_and(|item| item.pending.contains(item.signal)) }

    pub fn ready_with(&self, idx: usize, signal: Signal) -> bool {
        self.items.get(idx).is_some_and(|item| item.pending.contains(signal))
    }

    pub fn clear(&mut self) {
        for item in &mut self.items {
            item.pending = Signal(0);
        }
    }
}

/// the signals raised, empty once the deadline passes
pub fn wait_until(handle: HandleID, signals: Signal, deadline_ns: usize) -> Result<Signal, Error> {
    let mut waiter = Waiter::new().on(handle, signals);
    if waiter.wait_until(deadline_ns)? == 0 {
        return Ok(Signal(0));
    }
    Ok(waiter.items[0].pending)
}

pub fn wait_for(handle: HandleID, signals: Signal, duration_ns: usize) -> Result<Signal, Error> {
    wait_until(handle, signals, sys_get_monotonic_time()?.saturating_add(duration_ns))
}
