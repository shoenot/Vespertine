use vstd::prelude::*;

/// a handle dawn owns. closed on drop.
#[derive(Debug)]
pub struct Owned(HandleID);

impl Owned {
    pub fn new(handle: HandleID) -> Self { Self(handle) }

    pub fn id(&self) -> HandleID { self.0 }

    /// duplicate handle with rights, `None` for HandleID::NONE
    pub fn duplicate(handle: HandleID, rights: AccessRights) -> Result<Option<Self>, Error> {
        if handle == HandleID::NONE {
            return Ok(None);
        }
        Ok(Some(Self(vsys::sys_duplicate(handle, rights, AccessRights::new())?)))
    }
}

impl Drop for Owned {
    fn drop(&mut self) { let _ = vsys::sys_close(self.0); }
}
