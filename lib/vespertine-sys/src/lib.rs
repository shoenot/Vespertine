#![no_std]
#![no_main]

mod syscall;
pub use syscall::*;
pub use vespertine_abi::SysError;

pub type SyscallResult<T, E = SysError> = core::result::Result<T, E>;
