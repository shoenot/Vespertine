use crate::{
    AccessRights,
    HandleID,
    Wire,
};

/// controls how authority held through a handle may be delegated
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Delegation {
    /// restricted to the current application
    Local = 0,
    /// may be deliberately transferred to another application
    Explicit = 1,
    /// may be transferred explicitly or inherited automatically
    Inheritable = 2,
}

impl Delegation {
    pub const fn permits(self, requested: Self) -> bool { requested as u8 <= self as u8 }

    pub const fn transferable(self) -> bool { self.permits(Self::Explicit) }

    pub const fn inheritable(self) -> bool { self.permits(Self::Inheritable) }

    pub const fn binding_bits(self) -> u8 { (2 - self as u8) << 6 }

    pub const fn from_binding_bits(kind: u8) -> Option<Self> {
        match kind >> 6 {
            0 => Some(Self::Inheritable),
            1 => Some(Self::Explicit),
            2 => Some(Self::Local),
            _ => None,
        }
    }
}

#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Wire)]
pub enum GrantMode {
    Inherit = 0,
    Explicit = 1,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct GrantRequest {
    pub id: HandleID,
    pub rights: AccessRights,
    pub descendant_rights: AccessRights,
    pub mode: GrantMode,
    pub ceiling: Delegation,
    pub reserved: [u8; 4],
    pub capability: CapabilityID,
}

impl GrantRequest {
    pub const fn new(grant: CapabilityGrant, mode: GrantMode, ceiling: Delegation) -> Self {
        Self {
            id: grant.id,
            rights: grant.rights,
            descendant_rights: grant.descendant_rights,
            mode,
            ceiling,
            reserved: [0; 4],
            capability: grant.capability,
        }
    }
}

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
