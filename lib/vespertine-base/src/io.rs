use vespertine_abi::HandleID;
use vespertine_abi::packet::{
    PUBLISH_HAS_DISPLAY,
    PUBLISH_NONBLOCK,
};
use vpacket::io::{
    Read,
    Write,
};
use vpacket::packet::PacketRef;
use vsys::{
    sys_publish_packet,
    sys_read,
    sys_write,
};

use crate::Error;

#[derive(Debug, Clone, Copy)]
pub struct HandleReader(HandleID);

#[derive(Debug, Clone, Copy)]
pub struct HandleWriter(HandleID);

impl HandleReader {
    pub fn new(handle: HandleID) -> Self { Self(handle) }

    pub fn handle(&self) -> HandleID { self.0 }
}

impl HandleWriter {
    pub fn new(handle: HandleID) -> Self { Self(handle) }

    pub fn handle(&self) -> HandleID { self.0 }

    /// sends a whole packet at once. only packet pipes can do this
    pub fn publish_packet(&self, packet: PacketRef<'_>, nonblocking: bool) -> Result<(), Error> {
        let address = |bytes: &[u8]| if bytes.is_empty() { 0 } else { bytes.as_ptr() as usize };
        let mut flags = 0;
        if nonblocking {
            flags |= PUBLISH_NONBLOCK;
        }
        if packet.display.is_some() {
            flags |= PUBLISH_HAS_DISPLAY;
        }
        let display = packet.display.unwrap_or_default().as_bytes();

        sys_publish_packet(self.0, packet.kind, flags, address(display), display.len(), address(packet.payload), packet.payload.len())?;
        Ok(())
    }
}

impl Read for HandleReader {
    type Error = Error;

    fn read(&self, buf: &mut [u8]) -> Result<usize, Error> { Ok(sys_read(self.0, buf.as_mut_ptr(), buf.len(), usize::MAX)?) }
}

impl Write for HandleWriter {
    type Error = Error;

    fn write(&self, buf: &[u8]) -> Result<usize, Error> { Ok(sys_write(self.0, buf.as_ptr(), buf.len(), usize::MAX)?) }
}
