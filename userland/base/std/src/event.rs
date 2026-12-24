use vespertine_abi::{
    HandleID,
    Signal,
};
use vsys::{
    sys_close,
    sys_create_event,
    sys_set_event,
    sys_update_event,
    sys_wait,
};

use crate::StdResult;

#[derive(Debug)]
pub struct Event {
    handle: HandleID,
}

impl Event {
    pub fn create() -> StdResult<Self> { Ok(Self { handle: HandleID(sys_create_event()?) }) }

    pub fn from_handle(handle: HandleID) -> Self { Self { handle } }

    pub fn handle(&self) -> HandleID { self.handle }

    /// replaces the whole state, bits other than USER_0 to USER_2 are rejected
    pub fn set_state(&self, signals: Signal) -> StdResult<()> {
        sys_set_event(self.handle, signals)?;
        Ok(())
    }

    /// updates the state without touching the other bits
    pub fn update(&self, set: Signal, clear: Signal) -> StdResult<()> {
        sys_update_event(self.handle, set, clear)?;
        Ok(())
    }

    pub fn clear(&self) -> StdResult<()> { self.set_state(Signal::new()) }

    pub fn wait(&self, signals: Signal) -> StdResult<()> {
        sys_wait(self.handle, signals)?;
        Ok(())
    }
}

impl Drop for Event {
    fn drop(&mut self) { let _ = sys_close(self.handle); }
}
