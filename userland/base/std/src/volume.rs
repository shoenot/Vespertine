use vespertine_abi::{AccessRights, HandleID, VolumeOp};
use vsys::{sys_close, sys_export_subtree, sys_mount_volume};

use crate::{Error, Namespace, fs::Path};


#[derive(Clone, Copy)]
pub struct Volume {
    handle: HandleID
}

impl Volume {
    pub fn borrow_handle(handle: HandleID) -> Self {
        Self { handle }
    }

    pub fn mount(&self, ceiling: AccessRights) -> Result<SubtreeGrant, Error> {
        let handle = sys_mount_volume(self.handle, ceiling)?;
        Ok(SubtreeGrant(handle))
    }

    pub fn export_subtree(&self, namespace: &Namespace, path: &Path<'_>, ceiling: AccessRights) -> Result<SubtreeGrant, Error> {
        let path_bytes = path.as_str().as_bytes();
        let handle = sys_export_subtree(
            self.handle, namespace.handle(), path_bytes.as_ptr(), path_bytes.len(), ceiling
        )?;
        Ok(SubtreeGrant(handle))
    }
}

pub struct SubtreeGrant(HandleID);

impl SubtreeGrant {
    pub fn handle(&self) -> HandleID {
        self.0
    }
}

impl Drop for SubtreeGrant {
    fn drop(&mut self) {
        let _ = sys_close(self.0);
    }
}
