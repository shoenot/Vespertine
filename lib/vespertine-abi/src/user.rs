use crate::Wire;

#[repr(transparent)]
#[derive(Debug, Clone, Copy, PartialEq, PartialOrd, Eq, Ord, Hash)]
pub struct UserID(pub u16);

pub const SYSTEM_USER: UserID = UserID(0);

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Wire)]
pub enum SpawnCredentials {
    Inherit,
    User { user: UserID },
}
