#![no_std]
#![no_main]

mod syscall;
pub use syscall::*;
pub use vespertine_abi::SysError;
pub use vespertine_abi::THREAD_NAME_LEN_MAX;

pub type SyscallResult<T, E = SysError> = core::result::Result<T, E>;
