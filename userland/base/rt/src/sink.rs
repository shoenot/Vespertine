use vespertine_abi::HandleID;
use vespertine_abi::packet::KIND_BYTES;
use vsys::{
    SysError,
    sys_publish_packet,
    sys_write,
};

use crate::get_init_pkg;

const MAX_WRITE: usize = 32 * 1024;

#[derive(Clone, Copy)]
pub enum Target {
    Sink,
    /// sink if this process has no report channel
    Report,
}

impl Target {
    fn handle(self) -> HandleID {
        let Some(pkg) = (unsafe { get_init_pkg().as_ref() }) else {
            return match self {
                Target::Sink => HandleID(3),
                Target::Report => HandleID(6),
            };
        };
        match self {
            Target::Report if pkg.report_handle != HandleID::NONE => pkg.report_handle,
            _ => pkg.sink_handle,
        }
    }

    /// writes a prefix of bytes and returns its length
    pub fn write(self, bytes: &[u8]) -> Result<usize, SysError> {
        if bytes.is_empty() { return Ok(0) };
        let handle = self.handle();
        let len = bytes.len().min(MAX_WRITE);
        match sys_publish_packet(handle, KIND_BYTES, 0, 0, 0, bytes.as_ptr() as usize, len) {
            Ok(_) => Ok(len),
            Err(SysError::UnsupportedOperation) => sys_write(handle, bytes.as_ptr(), len, usize::MAX),
            Err(error) => Err(error),
        }
    }
}
