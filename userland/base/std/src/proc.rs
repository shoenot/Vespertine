extern crate alloc;
use alloc::vec::Vec;

use vespertine_abi::{
    AccessRights,
    HandleID,
    Invocation,
    ProcOp,
    Signal,
    WaitItem,
    WaitOp,
};
use vsys::{
    sys_invoke,
    sys_wait_many_until,
};

use crate::time::get_monotonic_time;
use crate::{
    Error,
    env,
};

pub fn push_handle(target: HandleID, handle: HandleID, rights: AccessRights) -> Result<HandleID, Error> {
    push_handle_with_descendants(target, handle, rights, AccessRights::new())
}

pub fn push_handle_with_descendants(
    target: HandleID,
    handle: HandleID,
    rights: AccessRights,
    descendant_rights: AccessRights,
) -> Result<HandleID, Error> {
    let op = ProcOp::InsertHandle { source_handle: handle, rights, descendant_rights };
    let id = sys_invoke(target, &Invocation::Proc(op)).map_err(Error::from)?;
    Ok(HandleID(id))
}

pub struct Waiter {
    items: Vec<WaitItem>,
}

impl Waiter {
    pub fn new() -> Self { Waiter { items: Vec::new() } }

    pub fn wait(&mut self) -> Result<(), Error> {
        let op = WaitOp::Many { items_ptr: self.items.as_mut_ptr() as usize, count: self.items.len() };
        sys_invoke(env::self_handle(), &Invocation::Wait(op)).map_err(Error::from)?;
        Ok(())
    }

    pub fn ready(&self, idx: usize) -> bool { self.items.get(idx).map(|item| item.pending.contains(item.signal)).unwrap_or(false) }

    pub fn ready_with(&self, idx: usize, signal: Signal) -> bool {
        self.items.get(idx).map(|item| item.pending.contains(signal)).unwrap_or(false)
    }

    pub fn on(mut self, handle: HandleID, signal: Signal) -> Self {
        self.items.push(WaitItem { handle, signal, pending: Signal(0) });
        self
    }

    pub fn readable(self, handle: HandleID) -> Self { self.on(handle, Signal::READABLE) }

    pub fn writeable(self, handle: HandleID) -> Self { self.on(handle, Signal::WRITABLE) }

    pub fn clear(&mut self) {
        for item in &mut self.items {
            item.pending = Signal(0);
        }
    }

    pub fn wait_until(&mut self, deadline_ns: usize) -> Result<usize, Error> {
        let len = self.items.len();
        sys_wait_many_until(env::self_handle(), &mut self.items, len, deadline_ns).map_err(Error::from)
    }
}

pub fn wait_until(handle: HandleID, signals: Signal, deadline_ns: usize) -> Result<Signal, Error> {
    let mut waiter = Waiter::new().on(handle, signals);
    if waiter.wait_until(deadline_ns)? == 0 {
        return Ok(Signal(0));
    };
    Ok(waiter.items[0].pending)
}

pub fn wait_for(handle: HandleID, signals: Signal, duration_ns: usize) -> Result<Signal, Error> {
    let now_ns = get_monotonic_time()?;
    wait_until(handle, signals, now_ns.saturating_add(duration_ns))
}
