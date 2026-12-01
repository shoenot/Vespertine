use core::mem::size_of;
use core::ptr;

use vespertine_abi::protocol::{
    SYSINFO_SNAPSHOT_SIZE,
    SysInfoSnapshot,
};
use vespertine_abi::tag::CAP_SYSINFO;
use vespertine_abi::{
    AccessRights,
    HandleID,
    InfoOp,
    Invocation,
    SysError,
};
use vsys::sys_invoke;

use crate::service::with_service;

fn read_snapshot(handle: HandleID) -> Result<SysInfoSnapshot, SysError> {
    let mut snapshot = SysInfoSnapshot::zeroed();
    let op = Invocation::Info(InfoOp::GetSnapshot { buffer_ptr: ptr::from_mut(&mut snapshot) as usize, len: SYSINFO_SNAPSHOT_SIZE });

    let written = sys_invoke(handle, &op)?;
    if written != SYSINFO_SNAPSHOT_SIZE || snapshot.struct_size as usize != SYSINFO_SNAPSHOT_SIZE || snapshot.abi_version != 1 {
        return Err(SysError::Io);
    }

    Ok(snapshot)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vespertine_system_get_snapshot(out: *mut SysInfoSnapshot, out_size: usize) -> u32 {
    if out.is_null() || !out.is_aligned() {
        return SysError::InvalidPointer as u32;
    };
    if out_size < size_of::<SysInfoSnapshot>() {
        return SysError::InvalidArgument as u32;
    };
    let result = with_service("/System/Services/System", CAP_SYSINFO, AccessRights::READ, read_snapshot);
    match result {
        Ok(snapshot) => {
            unsafe { out.write(snapshot) };
            SysError::Success as u32
        },
        Err(error) => error as u32,
    }
}
