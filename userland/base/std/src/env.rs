use alloc::string::String;
use alloc::vec::Vec;
use core::ffi::{
    CStr,
    c_char,
};

use vespertine_abi::{
    AccessRights,
    CapabilityGrant,
    CapabilityID,
    HandleID,
    ProcessInitPackage,
};
use vrt::get_init_pkg;

extern crate alloc;

fn pkg() -> &'static ProcessInitPackage {
    let ptr = get_init_pkg();
    if ptr.is_null() {
        panic!("Uninitialized Process Environment: cannot find ProcessInitPackage");
    }
    unsafe { &*ptr }
}

/// Caller-provided spelling. Never use this for authorization.
pub fn invocation_name() -> String {
    let p = pkg();
    if p.argc == 0 {
        return String::new();
    }
    unsafe { CStr::from_ptr((*p.argv).cast()).to_string_lossy().into_owned() }
}

pub fn executable_path() -> Option<String> {
    let path = pkg().exec_path;
    if path.is_null() {
        return None;
    }
    Some(unsafe { CStr::from_ptr(path.cast()).to_string_lossy().into_owned() })
}

/// User arguments, excluding the invocation name.
pub fn args() -> Vec<String> {
    let p = pkg();
    let mut ret = Vec::with_capacity(p.argc.saturating_sub(1));

    for i in 1..p.argc {
        unsafe {
            let arg_ptr = *p.argv.add(i);
            if !arg_ptr.is_null() {
                let c_str = CStr::from_ptr(arg_ptr as *const c_char);
                ret.push(c_str.to_string_lossy().into_owned());
            }
        }
    }
    ret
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

pub fn cwd_rights() -> AccessRights { pkg().cwd_rights }

pub fn cwd_descendant_rights() -> AccessRights { pkg().cwd_descendant_rights }

pub fn task_group() -> HandleID { pkg().task_group_handle }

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
