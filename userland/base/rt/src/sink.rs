use core::fmt;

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

    pub fn write_all(self, mut bytes: &[u8]) -> Result<(), SysError> {
        while !bytes.is_empty() {
            match self.write(bytes) {
                Ok(0) => return Err(SysError::Io),
                Ok(count) => bytes = &bytes[count..],
                Err(SysError::Interrupted) => {},
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }
}

pub struct SinkWriter {
    buf: [u8; 1024],
    pos: usize,
    target: Target,
    result: Result<(), SysError>,
}

impl SinkWriter {
    fn flush(&mut self) {
        if self.result.is_ok() {
            self.result = self.target.write_all(&self.buf[..self.pos]);
        }
        self.pos = 0;
    }
}

impl fmt::Write for SinkWriter {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let mut bytes = s.as_bytes();
        while !bytes.is_empty() {
            if self.pos == self.buf.len() {
                self.flush();
                self.result.map_err(|_| fmt::Error)?;
            }

            let count = bytes.len().min(self.buf.len() - self.pos);
            self.buf[self.pos..self.pos + count].copy_from_slice(&bytes[..count]);
            self.pos += count;
            bytes = &bytes[count..];
        }
        Ok(())
    }
}

pub fn print(target: Target, args: fmt::Arguments<'_>) -> Result<(), SysError> {
    let mut writer = SinkWriter { buf: [0; 1024], pos: 0, target, result: Ok(()) };
    let _ = fmt::write(&mut writer, args);
    writer.flush();
    writer.result
}


#[macro_export]
macro_rules! print {
($($arg:tt)*) => {
    { let _ = $crate::sink::print($crate::sink::Target::Sink, core::format_args!($($arg)*)); }
};
}

#[macro_export]
macro_rules! println {
($($arg:tt)*) => { $crate::print!("{}\n", format_args!($($arg)*)) };
}

#[macro_export]
macro_rules! eprint {
($($arg:tt)*) => {
    { let _ = $crate::sink::print($crate::sink::Target::Report, core::format_args!($($arg)*)); }
};
}

#[macro_export]
macro_rules! eprintln {
($($arg:tt)*) => { $crate::eprint!("{}\n", format_args!($($arg)*)) };
}
