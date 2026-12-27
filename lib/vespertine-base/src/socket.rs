use vespertine_abi::{
    HandleID,
    Signal,
};
use vpacket::io::{
    Read,
    Write,
};
use vpacket::packet::PacketRef;
use vsys::{
    sys_create_packet_pipe,
    sys_create_socket,
    sys_read,
    sys_socket_try_read,
    sys_socket_try_write,
    sys_wait,
    sys_write,
};

use crate::{
    Error,
    Handle,
    HandleWriter,
};

/// one end of a socket or packet pipe, closed on drop
#[derive(Debug)]
pub struct Socket(Handle);

/// fails with `WouldBlock` instead of waiting
pub struct SocketTryReader<'a>(&'a Socket);

/// fails with `WouldBlock` instead of waiting
pub struct SocketTryWriter<'a>(&'a Socket);

impl Socket {
    pub fn new_pair() -> Result<(Self, Self), Error> {
        let (a, b) = sys_create_socket()?;
        Ok((Self::from_handle(a), Self::from_handle(b)))
    }

    /// (source, sink)
    pub fn new_packet_pipe() -> Result<(Self, Self), Error> {
        let (source, sink) = sys_create_packet_pipe()?;
        Ok((Self::from_handle(source), Self::from_handle(sink)))
    }

    /// takes ownership, the caller must not close `handle` afterwards
    pub fn from_handle(handle: HandleID) -> Self { Self(Handle::from_id(handle)) }

    pub fn handle(&self) -> HandleID { self.0.id() }

    pub fn into_handle(self) -> Handle { self.0 }

    pub fn wait(&self, signal: Signal) -> Result<(), Error> {
        sys_wait(self.handle(), signal)?;
        Ok(())
    }

    pub fn publish_packet(&self, packet: PacketRef<'_>, nonblocking: bool) -> Result<(), Error> {
        HandleWriter::new(self.handle()).publish_packet(packet, nonblocking)
    }

    pub fn try_reader(&self) -> SocketTryReader<'_> { SocketTryReader(self) }

    pub fn try_writer(&self) -> SocketTryWriter<'_> { SocketTryWriter(self) }
}

impl Read for Socket {
    type Error = Error;

    fn read(&self, buf: &mut [u8]) -> Result<usize, Error> { Ok(sys_read(self.handle(), buf.as_mut_ptr(), buf.len(), 0)?) }
}

impl Write for Socket {
    type Error = Error;

    fn write(&self, buf: &[u8]) -> Result<usize, Error> { Ok(sys_write(self.handle(), buf.as_ptr(), buf.len(), 0)?) }
}

impl Read for SocketTryReader<'_> {
    type Error = Error;

    fn read(&self, buf: &mut [u8]) -> Result<usize, Error> { Ok(sys_socket_try_read(self.0.handle(), buf.as_ptr(), buf.len())?) }
}

impl Write for SocketTryWriter<'_> {
    type Error = Error;

    fn write(&self, buf: &[u8]) -> Result<usize, Error> { Ok(sys_socket_try_write(self.0.handle(), buf.as_ptr(), buf.len())?) }
}

impl From<Handle> for Socket {
    fn from(handle: Handle) -> Self { Self(handle) }
}
