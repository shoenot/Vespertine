use vespertine_abi::{
    HandleID,
    ProcSignalSet,
    Signal,
    SysError,
};
use vsys::{
    sys_claim_notifications,
    sys_close,
    sys_set_notification_mask,
    sys_try_take_notifications,
    sys_wait,
};

use crate::{
    Error,
    env,
};

pub struct Notifications {
    handle: HandleID,
}

impl Notifications {
    pub fn claim(caught: ProcSignalSet) -> Result<Self, Error> {
        let handle = sys_claim_notifications(env::self_handle(), caught)?;
        Ok(Self { handle })
    }

    pub fn handle(&self) -> HandleID { self.handle }

    /// replaces the caught set. pending requests that are no longer caught are discarded
    pub fn set_caught(&self, caught: ProcSignalSet) -> Result<(), Error> {
        sys_set_notification_mask(self.handle, caught)?;
        Ok(())
    }

    /// takes every pending request, none means nothing is pending
    pub fn try_take(&self) -> Result<Option<ProcSignalSet>, Error> {
        match sys_try_take_notifications(self.handle) {
            Ok(pending) => Ok(Some(pending)),
            Err(SysError::WouldBlock) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    /// blocks until at least one request is pending, then takes them all
    pub fn recv(&self) -> Result<ProcSignalSet, Error> {
        loop {
            if let Some(pending) = self.try_take()? {
                return Ok(pending);
            }
            sys_wait(self.handle, Signal::READABLE)?;
        }
    }
}

impl Drop for Notifications {
    fn drop(&mut self) { let _ = sys_close(self.handle); }
}
