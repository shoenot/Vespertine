use vespertine_abi::{
    AccessRights,
    HandleID,
    Invocation,
    VolumeOp,
};
use vsys::{
    sys_close,
    sys_export_subtree,
    sys_invoke,
    sys_mount_volume,
};

use crate::fs::Path;
use crate::{
    Error,
    Namespace,
};

#[derive(Clone, Copy, Debug)]
pub struct DiskUsage {
    pub total_bytes: u64,
    pub used_bytes: u64,
}

#[derive(Clone, Copy)]
pub struct Volume {
    handle: HandleID,
}

impl Volume {
    pub fn borrow_handle(handle: HandleID) -> Self { Self { handle } }

    pub fn mount(&self, ceiling: AccessRights) -> Result<SubtreeGrant, Error> {
        let handle = sys_mount_volume(self.handle, ceiling)?;
        Ok(SubtreeGrant(handle))
    }

    pub fn export_subtree(&self, namespace: &Namespace, path: &Path<'_>, ceiling: AccessRights) -> Result<SubtreeGrant, Error> {
        let path_bytes = path.as_str().as_bytes();
        let handle = sys_export_subtree(self.handle, namespace.handle(), path_bytes.as_ptr(), path_bytes.len(), ceiling)?;
        Ok(SubtreeGrant(handle))
    }

    pub fn disk_usage(&self) -> Result<DiskUsage, Error> {
        let mut words = [0u64; 2];
        let op = VolumeOp::GetDiskUsage { buffer_ptr: words.as_mut_ptr() as usize };

        let written = sys_invoke(self.handle, &Invocation::Volume(op))?;
        if written != size_of_val(&words) {
            return Err(Error::io("incomplete volume disk-usage result".into()));
        }

        Ok(DiskUsage { total_bytes: u64::from_le(words[0]), used_bytes: u64::from_le(words[1]) })
    }
}

pub struct SubtreeGrant(pub(crate) HandleID);

impl SubtreeGrant {
    pub fn handle(&self) -> HandleID { self.0 }
}

impl Drop for SubtreeGrant {
    fn drop(&mut self) { let _ = sys_close(self.0); }
}

pub use vpacket::volume::VolumeInfo;
use vpacket::volume::VOLUME_INFO_SIZE;
use vespertine_abi::VolumeInventoryOp;

#[derive(Clone, Copy)]
pub struct VolumeInventory {
    handle: HandleID,
}

impl VolumeInventory {
    pub fn borrow_handle(handle: HandleID) -> Self { Self { handle } }

    fn invoke(&self, op: VolumeInventoryOp) -> Result<usize, Error> {
        Ok(sys_invoke(self.handle, &Invocation::VolumeInventory(op))?)
    }

    pub fn count(&self) -> Result<usize, Error> {
        self.invoke(VolumeInventoryOp::Count)
    }

    pub fn describe(&self, index: usize) -> Result<VolumeInfo, Error> {
        let mut bytes = [0; VOLUME_INFO_SIZE];
        let written = self.invoke(VolumeInventoryOp::Describe {
            index,
            buffer_ptr: bytes.as_mut_ptr() as usize,
            len: bytes.len(),
        })?;
        if written != bytes.len() {
            return Err(Error::invalid_encoding("invalid Describe reply length".into()));
        }
        Ok(VolumeInfo::decode(&bytes)?)
    }

    pub fn acquire(&self, attachment: u64) -> Result<HandleID, Error> {
        Ok(HandleID(self.invoke(VolumeInventoryOp::Acquire { attachment: attachment as usize })?))
    }

    pub fn create_system_info(&self, attachment: u64) -> Result<HandleID, Error> {
        let raw = self.invoke(VolumeInventoryOp::CreateSystemInfo { attachment: attachment as usize })?;
        Ok(HandleID(raw))
    }
}
