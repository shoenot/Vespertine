use core::mem::size_of;
use core::ptr;

use vespertine_abi::tag::CAP_SYSINFO;
use vespertine_abi::{
    AccessRights,
    HandleID,
    Invocation,
    SYSINFO_SNAPSHOT_SIZE,
    SysError,
    SysInfoSnapshot,
    View,
};
use vsys::sys_invoke;

use crate::Status;
use crate::service::{
    resolve_path,
    with_service,
};

fn read_snapshot(handle: HandleID) -> Result<SysInfoSnapshot, SysError> {
    let mut snapshot = SysInfoSnapshot::zeroed();
    let op = Invocation::Describe { view: View::System, buffer_ptr: ptr::from_mut(&mut snapshot) as usize, len: SYSINFO_SNAPSHOT_SIZE };

    let written = sys_invoke(handle, &op)?;
    if written != SYSINFO_SNAPSHOT_SIZE ||
        snapshot.struct_size as usize != SYSINFO_SNAPSHOT_SIZE ||
        snapshot.abi_version != crate::VESPERTINE_SYSINFO_ABI
    {
        return Err(SysError::Io);
    }

    Ok(snapshot)
}

/// writes a sysinfo snapshot on success. pass sizeof(*out) as out_size
/// returns VESPERTINE_OK on success or a native vespertine error code
/// on failure, *out is unchanged
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vespertine_system_get_snapshot(out: *mut SysInfoSnapshot, out_size: usize) -> Status {
    if out.is_null() || !out.is_aligned() {
        return SysError::InvalidPointer as u32;
    };
    if out_size < size_of::<SysInfoSnapshot>() {
        return SysError::InvalidArgument as u32;
    };
    let rights = AccessRights::READ;
    let result = with_service(CAP_SYSINFO, rights, |package| resolve_path(package, "/Services/System", rights), read_snapshot);
    match result {
        Ok(snapshot) => {
            unsafe { out.write(snapshot) };
            SysError::Success as u32
        },
        Err(error) => error as u32,
    }
}
