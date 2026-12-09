use vespertine_abi::{
    AccessRights,
    UserID,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FilePermissions {
    pub owner: UserID,
    pub owner_rights: AccessRights,
    pub other_rights: AccessRights,
}
