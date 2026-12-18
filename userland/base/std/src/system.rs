use vespertine_abi::{
    AccessRights,
    HandleID,
    SysInfoSnapshot,
};
use vsys::{
    sys_close,
    sys_describe,
};

use crate::fs::{
    Path,
    resolve_from,
};
use crate::{
    Error,
    env,
};

// low level capability api
pub struct SystemService {
    handle: HandleID,
}

impl SystemService {
    pub fn open_from(root: HandleID, cwd: HandleID) -> Result<Self, Error> {
        let handle = resolve_from(&Path::new("/Services/System"), root, cwd, AccessRights::READ)?;
        Ok(Self { handle })
    }

    pub fn get_snapshot(&self) -> Result<SysInfoSnapshot, Error> {
        Ok(sys_describe::<SysInfoSnapshot>(self.handle)?)
    }
}

impl Drop for SystemService {
    fn drop(&mut self) { let _ = sys_close(self.handle); }
}

// high level functions
pub struct SystemInformation;

impl SystemInformation {
    pub fn snapshot() -> Result<SysInfoSnapshot, Error> { SystemService::open_from(env::root(), env::cwd())?.get_snapshot() }
}
