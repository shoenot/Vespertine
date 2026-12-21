use vespertine_abi::Signal;
use vstd::socket::Socket;
use vstd::{Error, ErrorKind, Read, StdResult, Write};

use crate::Handle;
use crate::readiness::{Readiness, would_block};

pub struct AsyncSocket {
    socket: Socket,
    handle: Handle,
}

impl AsyncSocket {
    pub fn new(socket: Socket, handle: &Handle) -> Self { Self { socket, handle: handle.clone() } }

    pub fn socket(&self) -> &Socket { &self.socket }

    /// bytes read, 0 once the peer has closed
    pub async fn read(&self, buf: &mut [u8]) -> StdResult<usize> {
        let reader = self.socket.try_reader();
        Readiness::new(&self.handle, self.socket.handle(), Signal::READABLE, || would_block(reader.read(buf))).await
    }

    /// bytes written, possibly fewer than buf.len()
    pub async fn write(&self, buf: &[u8]) -> StdResult<usize> {
        let writer = self.socket.try_writer();
        let signals = Signal::WRITABLE | Signal::PEER_CLOSED;
        Readiness::new(&self.handle, self.socket.handle(), signals, || would_block(writer.write(buf))).await
    }

    pub async fn write_all(&self, mut buf: &[u8]) -> StdResult<()> {
        while !buf.is_empty() {
            let written = self.write(buf).await?;
            if written == 0 {
                return Err(Error::new(ErrorKind::WriteZero, "socket accepted no bytes".into()));
            }
            buf = &buf[written..];
        }
        Ok(())
    }
}
