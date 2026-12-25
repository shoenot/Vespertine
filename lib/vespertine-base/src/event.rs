use vespertine_abi::{
    HandleID,
    Signal,
};
use vsys::{
    sys_create_event,
    sys_set_event,
    sys_update_event,
    sys_wait,
};

use crate::{
    Error,
    Handle,
};

#[derive(Debug)]
pub struct Event(Handle);

impl Event {
    pub fn create() -> Result<Self, Error> { Ok(Self::from_handle(HandleID(sys_create_event()?))) }

    /// takes ownership, the caller must not close `handle` afterwards
    pub fn from_handle(handle: HandleID) -> Self { Self(Handle::from_id(handle)) }

    pub fn handle(&self) -> HandleID { self.0.id() }

    /// replaces the whole state, bits other than USER_0 to USER_2 are rejected
    pub fn set_state(&self, signals: Signal) -> Result<(), Error> { Ok(sys_set_event(self.handle(), signals)?) }

    /// updates the state without touching the other bits
    pub fn update(&self, set: Signal, clear: Signal) -> Result<(), Error> { Ok(sys_update_event(self.handle(), set, clear)?) }

    pub fn clear(&self) -> Result<(), Error> { self.set_state(Signal::new()) }

    pub fn wait(&self, signals: Signal) -> Result<(), Error> {
        sys_wait(self.handle(), signals)?;
        Ok(())
    }
}
