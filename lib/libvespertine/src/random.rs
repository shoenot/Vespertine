use vespertine_abi::SysError;
use vsys::sys_get_random;

use crate::Status;

/// fills buffer[0..len] with random bytes, waiting until the kernel
/// generator is ready. len 0 just waits.
/// returns VESPERTINE_OK or a native vespertine error code
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vespertine_get_random(buffer: *mut u8, len: usize) -> Status {
    if len == 0 {
        return match sys_get_random(&mut []) {
            Ok(_) => SysError::Success as u32,
            Err(e) => e as u32,
        };
    }
    if buffer.is_null() {
        return SysError::InvalidPointer as u32;
    };
    let mut rest = unsafe { core::slice::from_raw_parts_mut(buffer, len) };
    while !rest.is_empty() {
        match sys_get_random(rest) {
            Ok(0) => return SysError::Io as u32,
            Ok(n) => rest = &mut rest[n..],
            Err(error) => return error as u32,
        }
    }
    SysError::Success as u32
}
