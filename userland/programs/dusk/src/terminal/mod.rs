use core::cell::RefCell;

use vrt::mutex::Mutex;
use vstd::packet::{PacketByteReader, PacketOutput, PipelineReadError, PipelineReader, Presentation};
use vstd::{Error, HandleReader, HandleWriter, Read, Write, env};
use vstd::socket::Socket;

pub type TerminalReader = PacketByteReader<HandleReader>;

static OUTPUT: Mutex<Option<PacketOutput<Socket>>> = Mutex::new(None);

pub struct TerminalWriter;

impl Write for TerminalWriter {
    type Error = Error;

    fn write(&self, bytes: &[u8]) -> Result<usize, Error> {
        let mut output = OUTPUT.lock();
        let output = output.get_or_insert_with(PacketOutput::stdout);
        output.write_bytes(bytes)?;
        Ok(bytes.len())
    }
}

macro_rules! terminal_println {
    ($($arg:tt)*) => {{
        let text = ::alloc::format!("{}\n", core::format_args!($($arg)*));
        let _ = vstd::Write::write_all(&$crate::terminal::TerminalWriter, text.as_bytes());
    }};
}

pub(crate) use terminal_println;
