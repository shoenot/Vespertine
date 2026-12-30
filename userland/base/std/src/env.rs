use std::path::PathBuf;
use crate::{
    Error,
    StdResult,
};

use vespertine_abi::{
    AccessRights,
    CapabilityGrant,
    CapabilityID,
    HandleID,
    ProcessInitPackage,
};

fn pkg() -> &'static ProcessInitPackage {
    let pkg = std::os::vespertine::init_package().cast::<ProcessInitPackage>();
    unsafe { pkg.as_ref() }.expect("Uninitialized Process Environment: cannot find ProcessInitPackage")
}

pub fn sink() -> HandleID { pkg().sink_handle }

pub fn source() -> HandleID { pkg().source_handle }

pub fn report() -> HandleID { pkg().report_handle }

pub fn root() -> HandleID { pkg().root_handle }

pub fn cwd() -> HandleID { pkg().cwd_handle }

pub fn self_handle() -> HandleID { pkg().self_handle }

pub fn capabilities() -> &'static [CapabilityGrant] { pkg().capabilities() }

pub fn memory_pool() -> HandleID { pkg().memory_pool_handle }

pub fn root_rights() -> AccessRights { pkg().root_rights }

pub fn root_descendant_rights() -> AccessRights { pkg().root_descendant_rights }

pub fn cwd_rights() -> AccessRights { AccessRights::from(std::os::vespertine::current_dir_rights().0) }

pub fn cwd_descendant_rights() -> AccessRights { AccessRights::from(std::os::vespertine::current_dir_rights().1) }

pub fn task_group() -> HandleID { pkg().task_group_handle }

pub fn bundle_data(name: &str) -> StdResult<PathBuf> {
    let program = std::env::current_exe()?;
    let bundle = program.ancestors().nth(2).ok_or_else(|| Error::not_found("not running from a bundle".into()))?;
    Ok(bundle.join("data").join(name))
}

pub fn startup_bytes() -> &'static [u8] {
    let p = pkg();
    if p.startup_len == 0 || p.startup_ptr.is_null() {
        return &[];
    }

    unsafe { core::slice::from_raw_parts(p.startup_ptr, p.startup_len) }
}

pub fn capability(capability: CapabilityID) -> Option<CapabilityGrant> {
    capabilities().iter().copied().find(|g| g.capability == capability)
}
