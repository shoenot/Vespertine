pub use vespertine_abi::{
    DiskInfo,
    FsStats,
    PartitionInfo,
};
use vespertine_abi::{
    AccessRights,
    HandleID,
};
use vsys::{
    sys_close,
    sys_describe,
    sys_disk_create_volume,
    sys_export_subtree,
    sys_attach_volume,
    sys_read,
};

use crate::{
    Error,
    Handle,
    Namespace,
    StdResult,
};

#[derive(Debug)]
pub struct Disk(Handle);

impl Disk {
    pub fn from_handle(handle: Handle) -> Self { Self(handle) }

    pub fn handle(&self) -> HandleID { self.0.id() }

    pub fn info(&self) -> StdResult<DiskInfo> { Ok(sys_describe::<DiskInfo>(self.handle())?) }

    /// offset and length must be whole logical blocks. returns less than asked for at the end of the disk
    pub fn read_at(&self, offset: usize, buffer: &mut [u8]) -> StdResult<usize> {
        Ok(sys_read(self.handle(), buffer.as_mut_ptr(), buffer.len(), offset)?)
    }

    /// the kernel fills in node and unit. asking again for the same partition returns the same volume
    pub fn create_volume(&self, info: &PartitionInfo) -> StdResult<Handle> {
        Ok(Handle::from_id(sys_disk_create_volume(self.handle(), info)?))
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Volume {
    handle: HandleID,
}

impl Volume {
    pub fn borrow_handle(handle: HandleID) -> Self { Self { handle } }

    pub fn attach(&self, directory: HandleID, name: &str) -> Result<(), Error> { Ok(sys_attach_volume(self.handle, directory, name)?) }

    pub fn info(&self) -> Result<PartitionInfo, Error> { Ok(sys_describe::<PartitionInfo>(self.handle)?) }

    pub fn export_subtree(&self, namespace: &Namespace, path: &str, ceiling: AccessRights) -> Result<SubtreeGrant, Error> {
        let handle = sys_export_subtree(self.handle, namespace.handle(), path.as_ptr(), path.len(), ceiling)?;
        Ok(SubtreeGrant(handle))
    }

    pub fn stats(&self) -> Result<FsStats, Error> { Ok(sys_describe::<FsStats>(self.handle)?) }
}

pub struct SubtreeGrant(pub(crate) HandleID);

impl SubtreeGrant {
    pub fn handle(&self) -> HandleID { self.0 }
}

impl Drop for SubtreeGrant {
    fn drop(&mut self) { let _ = sys_close(self.0); }
}
