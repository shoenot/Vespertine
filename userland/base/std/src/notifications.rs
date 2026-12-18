use vespertine_abi::{
    HandleID,
    ProcSignalSet,
};
use vsys::{
    NO_DEADLINE,
    sys_claim_notifications,
    sys_close,
    sys_set_notification_mask,
    sys_take,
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
        let mut pending = [ProcSignalSet::EMPTY];
        match sys_take(self.handle, &mut pending, 0)? {
            0 => Ok(None),
            _ => Ok(Some(pending[0])),
        }
    }

    /// blocks until at least one request is pending, then takes them all
    pub fn recv(&self) -> Result<ProcSignalSet, Error> {
        let mut pending = [ProcSignalSet::EMPTY];
        sys_take(self.handle, &mut pending, NO_DEADLINE)?;
        Ok(pending[0])
    }
}

impl Drop for Notifications {
    fn drop(&mut self) { let _ = sys_close(self.handle); }
}
