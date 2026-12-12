use core::fmt;

use vespertine_abi::packet::KIND_BYTES;
use vespertine_abi::{
    FileOp,
    HandleID,
    Invocation,
};
use vsys::{
    SysError,
    sys_invoke,
    sys_publish_packet,
};

use crate::get_init_pkg;

#[derive(Clone, Copy)]
pub enum Target {
    Sink,
    Report,
}

pub struct SinkWriter {
    buf: [u8; 1024],
    pos: usize,
    target: Target,
}

impl SinkWriter {
    pub const fn new() -> Self { Self::to(Target::Sink) }

    /// writes to the report channel, or the sink if this process has none
    pub const fn report() -> Self { Self::to(Target::Report) }

    const fn to(target: Target) -> Self { Self { buf: [0u8; 1024], pos: 0, target } }

    fn handle(&self) -> HandleID {
        let pkg = get_init_pkg();
        if pkg.is_null() {
            return match self.target {
                Target::Sink => HandleID(3),
                Target::Report => HandleID(6),
            };
        }
        let pkg = unsafe { &*pkg };
        match self.target {
            Target::Report if pkg.report_handle != HandleID::NONE => pkg.report_handle,
            _ => pkg.sink_handle,
        }
    }

    fn flush(&mut self) {
        if self.pos == 0 {
            return;
        }

        let handle = self.handle();
        let buffer_ptr = self.buf.as_ptr() as usize;
        if sys_publish_packet(handle, KIND_BYTES, 0, 0, 0, buffer_ptr, self.pos) == Err(SysError::UnsupportedOperation) {
            let op = FileOp::Write { offset: 0, buffer_ptr, len: self.pos };
            let _ = sys_invoke(handle, &Invocation::File(op));
        }
        self.pos = 0;
    }
}

impl fmt::Write for SinkWriter {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let mut bytes = s.as_bytes();
        while !bytes.is_empty() {
            let space = self.buf.len() - self.pos;
            if space == 0 {
                self.flush();
                continue;
            }

            let chunk_size = core::cmp::min(bytes.len(), space);
            self.buf[self.pos..self.pos + chunk_size].copy_from_slice(&bytes[..chunk_size]);
            self.pos += chunk_size;
            bytes = &bytes[chunk_size..];
        }
        Ok(())
    }
}

impl Drop for SinkWriter {
    fn drop(&mut self) { self.flush(); }
}

#[macro_export]
macro_rules! print {
($($arg:tt)*) => {
    {
        let mut writer = $crate::sink::SinkWriter::new();
        let _ = core::fmt::write(
            &mut writer,
            core::format_args!($($arg)*)
        );
    }
};
}

#[macro_export]
macro_rules! println {
($($arg:tt)*) => { $crate::print!("{}\n", format_args!($($arg)*)) };
}

#[macro_export]
macro_rules! eprint {
($($arg:tt)*) => {
    {
        let mut writer = $crate::sink::SinkWriter::report();
        let _ = core::fmt::write(&mut writer, core::format_args!($($arg)*));
    }
};
}

#[macro_export]
macro_rules! eprintln {
($($arg:tt)*) => { $crate::eprint!("{}\n", format_args!($($arg)*)) };
}
