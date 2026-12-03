extern crate alloc;

use vespertine_abi::packet::{PUBLISH_HAS_DISPLAY, PUBLISH_NONBLOCK};
use vespertine_abi::tag::CAP_SOCKFAC;
use vespertine_abi::{AccessRights, HandleID, Signal};
use vpacket::packet::PacketRef;
use vrt::once::OnceCell;
use vsys::{
    sys_close, sys_create_packet_pipe, sys_create_socket, sys_publish_packet, sys_read, sys_socket_try_read, sys_wait, sys_write
};

use crate::Error;
use crate::broker::Broker;
use crate::fs::{
    Path,
    resolve,
};
use crate::io::{
    Read,
    Write,
};

pub struct SocketFactory {
    handle: HandleID,
}

impl SocketFactory {
    pub fn request() -> Result<Self, Error> {
        let broker_handle = resolve(&Path::new("/System/Services/Socket"), AccessRights::READ).map_err(Error::from)?;
        let broker = Broker::from_handle(broker_handle);
        let handle = broker.request(CAP_SOCKFAC, AccessRights::CREATE)?;
        Ok(Self { handle })
    }

    pub fn new_pair(&self) -> Result<(Socket, Socket), Error> {
        let (h1, h2) = sys_create_socket(self.handle).map_err(Error::from)?;
        Ok((Socket { handle: Some(h1), owned: true }, Socket { handle: Some(h2), owned: true }))
    }

    pub fn new_packet_pipe(&self) -> Result<(Socket, Socket), Error> {
        let (source, sink) = sys_create_packet_pipe(self.handle).map_err(Error::from)?;
        Ok((Socket::from_handle(source), Socket::from_handle(sink)))
    }
}

impl Drop for SocketFactory {
    fn drop(&mut self) { let _ = sys_close(self.handle); }
}

static SOCKET_FACTORY: OnceCell<SocketFactory> = OnceCell::new();

fn socket_factory() -> Result<&'static SocketFactory, Error> { 
    SOCKET_FACTORY.get_or_try_init(SocketFactory::request) 
}

pub struct Socket {
    handle: Option<HandleID>,
    owned: bool,
}

impl Socket {
    pub fn new_pair() -> Result<(Socket, Socket), Error> { socket_factory()?.new_pair() }

    pub fn new_packet_pipe() -> Result<(Socket, Socket), Error> { socket_factory()?.new_packet_pipe() }

    pub fn from_handle(handle: HandleID) -> Self { Socket { handle: Some(handle), owned: true } }

    pub fn borrow_handle(handle: HandleID) -> Self { Socket { handle: Some(handle), owned: false } }

    pub fn handle(&self) -> HandleID { self.handle.expect("Socket already closed") }

    pub fn wait(&self, signal: Signal) -> Result<(), Error> {
        sys_wait(self.handle(), signal).map_err(Error::from)?;
        Ok(())
    }

    pub fn close(mut self) {
        if let Some(handle) = self.handle.take() {
            let _ = sys_close(handle);
        }
    }

    pub fn publish_packet(&self, packet: PacketRef<'_>, nonblocking: bool) -> Result<(), Error> {
        let mut flags = 0;
        if nonblocking {
            flags |= PUBLISH_NONBLOCK;
        }

        let (display_ptr, display_len) = match packet.display {
            Some(display) => {
                flags |= PUBLISH_HAS_DISPLAY;
                let ptr = if display.is_empty() { 0 } else { display.as_ptr() as usize };
                (ptr, display.len())
            },
            None => (0, 0),
        };

        let payload_ptr = if packet.payload.is_empty() {
            0
        } else {
            packet.payload.as_ptr() as usize
        };

        sys_publish_packet(
            self.handle(),
            packet.kind,
            flags,
            display_ptr,
            display_len,
            payload_ptr,
            packet.payload.len(),
        )
        .map(|_| ())
        .map_err(Error::from)
    }

    pub fn try_reader(&self) -> SocketTryReader<'_> {
        SocketTryReader(self)
    }
}

impl Read for Socket {
    type Error = Error;

    fn read(&self, buf: &mut [u8]) -> Result<usize, Error> { sys_read(self.handle(), buf.as_mut_ptr(), buf.len(), 0).map_err(Error::from) }
}

impl Write for Socket {
    type Error = Error;

    fn write(&self, buf: &[u8]) -> Result<usize, Error> { sys_write(self.handle(), buf.as_ptr(), buf.len(), 0).map_err(Error::from) }
}

impl Drop for Socket {
    fn drop(&mut self) {
        if self.owned {
            if let Some(handle) = self.handle.take() {
                let _ = sys_close(handle);
            }
        }
    }
}

pub struct SocketTryReader<'a>(&'a Socket);

impl Read for SocketTryReader<'_> {
    type Error = Error;

    fn read(&self, buf: &mut [u8]) -> Result<usize, Self::Error> {
        sys_socket_try_read(self.0.handle(), buf.as_ptr(), buf.len()).map_err(Error::from)
    }
}
