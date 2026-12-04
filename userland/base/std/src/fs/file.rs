use core::ops::Drop;

use vespertine_abi::{
    AccessRights,
    FileStat,
    HandleID, UserID,
};
use vsys::{
    sys_change_owner, sys_change_permissions, sys_close, sys_create_file, sys_file_sync, sys_read, sys_seek, sys_stat, sys_write
};

use crate::auth::AuthClient;
use crate::fs::resolve;
use crate::io::{
    Read,
    Write,
};
pub use crate::path::*;
use crate::{
    Error,
    ErrorKind,
};

extern crate alloc;

pub enum SeekFrom {
    Start(usize),
    Current(i64),
    End(i64),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Permissions {
    pub owner: AccessRights,
    pub others: AccessRights,
}

pub struct File {
    handle: HandleID,
}

impl File {
    pub fn open(path: &Path<'_>) -> Result<Self, Error> { Self::open_with_rights(path, AccessRights::READ) }

    pub fn open_with_rights(path: &Path<'_>, rights: AccessRights) -> Result<Self, Error> {
        resolve(path, rights).map(File::from_handle).map_err(|error| error.context(format_args!("cannot open file '{}'", path.as_str())))
    }

    pub fn handle(&self) -> HandleID { self.handle }

    pub fn from_handle(handle: HandleID) -> Self { Self { handle } }

    pub fn stat(&self) -> Result<FileStat, Error> {
        let mut stat = FileStat::zeroed();
        sys_stat(self.handle, &mut stat)?;
        Ok(stat)
    }

    pub fn seek(&self, from: SeekFrom) -> Result<usize, Error> {
        let (offset, whence) = match from {
            SeekFrom::Start(offset) => {
                (i64::try_from(offset).map_err(|_| Error { kind: ErrorKind::InvalidArgument, message: "".into() })?, 0)
            },
            SeekFrom::Current(offset) => (offset, 1),
            SeekFrom::End(offset) => (offset, 2),
        };
        sys_seek(self.handle, offset, whence).map_err(Error::from)
    }

    pub fn create(path: &Path<'_>) -> Result<Self, Error> {
        let context = |error: Error| error.context(format_args!("cannot create file '{}'", path.as_str()));

        let (parent_path, dir_name) = split_parent_name(path).map_err(|error| context(error.into()))?;
        let parent = resolve(&parent_path.as_path(), AccessRights::CREATE).map_err(context)?;

        let res = sys_create_file(parent, dir_name).map(File::from_handle);
        let _ = sys_close(parent);

        res.map_err(|error| context(error.into()))
    }

    pub fn read_at(&self, buf: &mut [u8], offset: usize) -> Result<usize, Error> {
        sys_read(self.handle, buf.as_mut_ptr(), buf.len(), offset).map_err(Error::from)
    }

    pub fn write_at(&self, buf: &[u8], offset: usize) -> Result<usize, Error> {
        sys_write(self.handle, buf.as_ptr(), buf.len(), offset).map_err(Error::from)
    }

    pub fn sync(&self) -> Result<(), Error> {
        sys_file_sync(self.handle).map_err(Error::from)
    }

    pub fn permissions(&self) -> Result<Permissions, Error> {
        let stat = self.stat()?;
        if stat.mode & 0o170000 != 0o100000 {
            return Err(Error::unsupported_operation("permissions are only supported on regular files".into()));
        }
        Ok(Permissions {
            owner: AccessRights::from_file_mode_bits(((stat.mode >> 6) & 0o7) as u16),
            others: AccessRights::from_file_mode_bits((stat.mode & 0o7) as u16),
        })
    }

    pub fn set_permissions(&self, permissions: Permissions) -> Result<(), Error> {
        let invalid_rights = || {
            Error::invalid_argument("file permissions accept only READ, WRITE and EXECUTE".into())
        };
        let owner = permissions.owner.to_file_mode_bits().ok_or_else(invalid_rights)?;
        let others = permissions.others.to_file_mode_bits().ok_or_else(invalid_rights)?;
        sys_change_permissions(self.handle, (owner << 6) | others).map_err(Error::from)
    }

    pub fn set_owner(&self, owner: UserID) -> Result<(), Error> {
        sys_change_owner(self.handle, owner).map_err(Error::from)
    }
}

impl Read for File {
    type Error = Error;

    fn read(&self, buf: &mut [u8]) -> Result<usize, Error> {
        sys_read(self.handle, buf.as_mut_ptr(), buf.len(), usize::MAX).map_err(Error::from)
    }
}

impl Write for File {
    type Error = Error;

    fn write(&self, buf: &[u8]) -> Result<usize, Error> { sys_write(self.handle, buf.as_ptr(), buf.len(), usize::MAX).map_err(Error::from) }
}

impl Drop for File {
    fn drop(&mut self) { let _ = sys_close(self.handle); }
}
