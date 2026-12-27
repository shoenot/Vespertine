use vespertine_abi::{
    HandleID,
    ProcSignalSet,
};
use vsys::{
    NO_DEADLINE,
    sys_claim_notifications,
    sys_set_notification_mask,
    sys_take,
};

use crate::{
    Error,
    Handle,
};

#[derive(Debug)]
pub struct Notifications(Handle);

impl Notifications {
    pub fn claim(process: HandleID, caught: ProcSignalSet) -> Result<Self, Error> {
        Ok(Self(Handle::from_id(sys_claim_notifications(process, caught)?)))
    }

    pub fn handle(&self) -> HandleID { self.0.id() }

    /// replaces the caught set. pending requests that are no longer caught are discarded
    pub fn set_caught(&self, caught: ProcSignalSet) -> Result<(), Error> { Ok(sys_set_notification_mask(self.handle(), caught)?) }

    /// takes every pending request, none means nothing is pending
    pub fn try_take(&self) -> Result<Option<ProcSignalSet>, Error> {
        let mut pending = [ProcSignalSet::EMPTY];
        let taken = sys_take(self.handle(), &mut pending, 0)?;
        Ok((taken != 0).then_some(pending[0]))
    }

    /// blocks until at least one request is pending, then takes them all
    pub fn recv(&self) -> Result<ProcSignalSet, Error> {
        let mut pending = [ProcSignalSet::EMPTY];
        sys_take(self.handle(), &mut pending, NO_DEADLINE)?;
        Ok(pending[0])
    }
}
