use vespertine_abi::SysInfoSnapshot;
use vespertine_abi::{
    AccessRights,
    HandleID,
    InfoOp,
    Invocation,
};
use vsys::{sys_close, sys_invoke};

use crate::{Error, env};
use crate::fs::{
    Path,
    resolve_from,
};

// low level capability api
pub struct SystemService {
    handle: HandleID,
}

impl SystemService {
    pub fn open_from(root: HandleID, cwd: HandleID) -> Result<Self, Error> {
        let handle = resolve_from(
            &Path::new("/Services/System"),
            root,
            cwd,
            AccessRights::READ,
        )?;
        Ok(Self { handle })
    }

    pub fn get_snapshot(&self) -> Result<SysInfoSnapshot, Error> {
        let mut info = SysInfoSnapshot::zeroed();
        let op = InfoOp::GetSnapshot { buffer_ptr: &mut info as *mut _ as usize, len: size_of::<SysInfoSnapshot>() };
        sys_invoke(self.handle, &Invocation::Info(op))?;
        Ok(info)
    }
}

impl Drop for SystemService {
    fn drop(&mut self) {
        let _ = sys_close(self.handle);
    }
}

// high level functions
pub struct SystemInformation;

impl SystemInformation {
    pub fn snapshot() -> Result<SysInfoSnapshot, Error> {
        SystemService::open_from(env::root(), env::cwd())?.get_snapshot()
    }
}
