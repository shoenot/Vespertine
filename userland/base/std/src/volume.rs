use vespertine_abi::{AccessRights, HandleID, Invocation, UserID, VolumeOp};
use vsys::{sys_close, sys_export_subtree, sys_invoke, sys_mount_volume};

use crate::{Error, Namespace, fs::Path};

#[derive(Clone, Copy, Debug)]
pub struct DiskUsage {
    pub total_bytes: u64,
    pub used_bytes: u64,
}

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

    pub fn export_subtree_for_user(
        &self,
        namespace: &Namespace,
        path: &Path<'_>,
        ceiling: AccessRights,
        user: UserID,
    ) -> Result<SubtreeGrant, Error> {
        path.validate().map_err(Error::from)?;
        let bytes = path.as_str().as_bytes();
        let op = VolumeOp::ExportSubtreeForUser {
            namespace: namespace.handle(),
            path_ptr: bytes.as_ptr() as usize,
            path_len: bytes.len(),
            ceiling,
            user,
        };
        let handle = sys_invoke(self.handle, &Invocation::Volume(op))?;
        Ok(SubtreeGrant(HandleID(handle)))
    }

    pub fn disk_usage(&self) -> Result<DiskUsage, Error> {
        let mut words = [0u64; 2];
        let op = VolumeOp::GetDiskUsage {
            buffer_ptr: words.as_mut_ptr() as usize,
        };

        let written = sys_invoke(self.handle, &Invocation::Volume(op))?;
        if written != size_of_val(&words) {
            return Err(Error::io("incomplete volume disk-usage result".into()));
        }

        Ok(DiskUsage {
            total_bytes: u64::from_le(words[0]),
            used_bytes: u64::from_le(words[1]),
        })
    }
}

pub struct SubtreeGrant(pub(crate) HandleID);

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
