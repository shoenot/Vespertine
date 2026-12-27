use vespertine_abi::{
    AccessRights,
    CapabilityID,
};

use crate::fs::{
    OpenRequest,
    PathBase,
};
use crate::{
    Error,
    Socket,
    portal,
};

/// where a service is published, and what to ask it for
#[derive(Debug, Clone, Copy)]
pub struct ServiceDescriptor {
    pub path: &'static str,
    pub capability: CapabilityID,
    pub rights: AccessRights,
}

impl ServiceDescriptor {
    /// starts a session with the service
    pub fn connect(&self, base: PathBase) -> Result<Socket, Error> {
        let portal = base.open(self.path, OpenRequest::any(AccessRights::READ))?;
        Ok(portal::connect(portal.id(), self.capability, self.rights)?.into())
    }
}
