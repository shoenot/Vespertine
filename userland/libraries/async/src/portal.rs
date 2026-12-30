use vespertine_abi::{
    AccessRights,
    CapabilityID,
    HandleID,
    Signal,
};
use vstd::portal::try_connect;
use vstd::{
    Error,
    StdResult,
};

use crate::Handle;
use crate::readiness::{
    Readiness,
    would_block,
};

impl Handle {
    pub async fn connect(&self, portal: HandleID, capability: CapabilityID, rights: AccessRights) -> StdResult<vstd::Handle> {
        let attempt = || would_block(try_connect(portal, capability, rights).map_err(Error::from));
        Readiness::new(self, portal, Signal::CONNECTABLE, attempt).await
    }
}
