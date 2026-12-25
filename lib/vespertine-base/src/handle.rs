use core::mem::ManuallyDrop;

use vespertine_abi::HandleID;
use vsys::sys_close;

/// an owned kernel handle, closed on drop
#[derive(Debug)]
pub struct Handle(HandleID);

impl Handle {
    /// takes ownership, the caller must not close `id` afterwards
    pub fn from_id(id: HandleID) -> Self { Self(id) }

    pub fn id(&self) -> HandleID { self.0 }

    /// gives up ownership without closing
    pub fn into_id(self) -> HandleID { ManuallyDrop::new(self).0 }
}

impl Drop for Handle {
    fn drop(&mut self) { let _ = sys_close(self.0); }
}
