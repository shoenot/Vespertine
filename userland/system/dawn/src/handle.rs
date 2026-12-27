use std::fs::{
    Dir,
    File,
};
use std::os::vespertine::prelude::*;

use vespertine_abi::FileStat;
use vstd::exec::Namespace;
use vstd::fs::resolve_from;
use vstd::prelude::*;

/// a handle dawn owns. closed on drop.
#[derive(Debug)]
pub struct Owned(OwnedHandle);

impl Owned {
    pub fn new(handle: HandleID) -> Self {
        // SAFETY: every caller passes a handle it just received and gives it up here
        Self(unsafe { OwnedHandle::from_raw_handle(handle.0) })
    }

    /// open an absolute path in `view`
    pub fn open(view: &Namespace, path: &str, rights: AccessRights) -> Result<Self, Error> {
        resolve_from(path, view.handle(), HandleID::NONE, rights).map(Self::new)
    }

    pub fn id(&self) -> HandleID { HandleID(self.0.as_raw_handle()) }

    pub fn stat(&self) -> Result<FileStat, Error> { Ok(vsys::sys_describe(self.id())?) }

    /// duplicate handle with rights, `None` for HandleID::NONE
    pub fn duplicate(handle: HandleID, rights: AccessRights) -> Result<Option<Self>, Error> {
        if handle == HandleID::NONE {
            return Ok(None);
        }
        Ok(Some(Self::new(vsys::sys_duplicate(handle, rights, AccessRights::new())?)))
    }
}

impl From<vstd::Handle> for Owned {
    fn from(handle: vstd::Handle) -> Self { Self::new(handle.into_id()) }
}

impl From<Owned> for File {
    fn from(handle: Owned) -> Self { handle.0.into() }
}

impl From<File> for Owned {
    fn from(file: File) -> Self { Self(file.into()) }
}

impl From<Owned> for Dir {
    fn from(handle: Owned) -> Self { handle.0.into() }
}
