use crate::{
    AccessRights,
    HandleID,
};

#[repr(transparent)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct CapabilityID(pub usize);

/// Associates capability name with a handle and its granted rights in the new process.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct CapabilityGrant {
    pub id: HandleID,
    pub rights: AccessRights,
    pub descendant_rights: AccessRights,
    pub capability: CapabilityID,
}

impl CapabilityGrant {
    pub const fn direct(id: HandleID, rights: AccessRights, capability: CapabilityID) -> Self {
        Self { id, rights, descendant_rights: AccessRights::new(), capability }
    }
}
