use core::task::Poll;

use vespertine_abi::Signal;
use vstd::packet::{Packet, PacketReader, PacketRef, PendingPacketWrite};
use vstd::socket::Socket;
use vstd::{Error, ErrorKind, Read, StdResult, Write};

use crate::{AsyncRead, AsyncWrite, Handle};
use crate::readiness::{Readiness, would_block};

pub struct AsyncSocket {
    socket: Socket,
    handle: Handle,
}

impl AsyncSocket {
    pub fn new(socket: Socket, handle: &Handle) -> Self { Self { socket, handle: handle.clone() } }

    pub fn socket(&self) -> &Socket { &self.socket }

    pub async fn read_packet<const N: usize>(&self, reader: &mut PacketReader<N>) -> StdResult<Option<Packet>> {
        let source = self.socket.try_reader();
        Readiness::new(&self.handle, self.socket.handle(), Signal::READABLE, || {
            match reader.poll_packet(&source, |error| error.kind == ErrorKind::WouldBlock)? {
                Poll::Ready(packet) => Ok(Some(packet)),
                Poll::Pending => Ok(None),
            }
        })
        .await
    }

    pub async fn write_packet(&self, packet: PacketRef<'_>) -> StdResult<()> {
        let mut pending = PendingPacketWrite::new(packet);
        let sink = self.socket.try_writer();
        let signals = Signal::WRITABLE | Signal::PEER_CLOSED;
        Readiness::new(&self.handle, self.socket.handle(), signals, || {
            match pending.poll_write(&sink, |error| error.kind == ErrorKind::WouldBlock)? {
                Poll::Ready(()) => Ok(Some(())),
                Poll::Pending => Ok(None),
            }
        })
        .await
    }
}

impl AsyncRead for AsyncSocket {
    async fn read(&self, buf: &mut [u8]) -> StdResult<usize> {
        let reader = self.socket.try_reader();

        Readiness::new(
            &self.handle,
            self.socket.handle(),
            Signal::READABLE,
            || would_block(reader.read(buf)),
        ).await
    }
}

impl AsyncWrite for AsyncSocket {
    async fn write(&self, buf: &[u8]) -> StdResult<usize> {
        let writer = self.socket.try_writer();
        let signals = Signal::WRITABLE | Signal::PEER_CLOSED;

        Readiness::new(
            &self.handle,
            self.socket.handle(),
            signals,
            || would_block(writer.write(buf)),
        ).await
    }
}
