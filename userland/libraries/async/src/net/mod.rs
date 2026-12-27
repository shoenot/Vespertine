use std::io;
use std::task::{Context, Poll};

use vespertine_abi::Signal;
use vstd::net::{Network, TcpStream};
use vstd::net::protocol::{
    READABLE,
    WRITABLE,
};
use vstd::{
    Error,
    StdResult,
};

use crate::poll::{PollIo, Wait, io_error, poll_io};
use crate::readiness::{
    Readiness,
    would_block,
};
use crate::{
    AsyncRead,
    AsyncWrite,
    Handle,
    race,
};

pub struct AsyncTcpStream {
    stream: TcpStream,
    handle: Handle,
}

impl AsyncTcpStream {
    pub fn new(stream: TcpStream, handle: &Handle) -> Self { Self { stream, handle: handle.clone() } }

    pub async fn connect(network: &Network, host: &str, port: u16, handle: &Handle) -> StdResult<Self> {
        let this = Self::new(network.start(host, port)?, handle);
        this.io(WRITABLE, || this.stream.try_open().map(|()| 0)).await?;
        Ok(this)
    }

    pub fn stream(&self) -> &TcpStream { &self.stream }

    pub fn into_inner(self) -> TcpStream { self.stream }

    pub fn finish(&self) -> StdResult<()> { Ok(self.stream.finish()?) }

    async fn io(&self, signal: Signal, mut attempt: impl FnMut() -> Result<usize, vstd::net::Error> + Unpin) -> StdResult<usize> {
        let progress = Readiness::new(&self.handle, self.stream.event().handle(), signal, || would_block(attempt().map_err(Error::from)));

        let disconnected = async {
            let [(a, sa), (b, sb)] = self.stream.session_failure_sources();
            race(self.handle.ready(a, sa), self.handle.ready(b, sb)).await?;
            Err(Error::broken_socket("network service disconnected".into()))
        };
        race(progress, disconnected).await
    }
}

impl AsyncRead for AsyncTcpStream {
    async fn read(&self, buf: &mut [u8]) -> StdResult<usize> { self.io(READABLE, || self.stream.try_read(buf)).await }
}

impl AsyncWrite for AsyncTcpStream {
    async fn write(&self, buf: &[u8]) -> StdResult<usize> { self.io(WRITABLE, || self.stream.try_write(buf)).await }
}

pub struct TcpIo {
    stream: TcpStream,
    handle: Handle,
    reading: Option<Wait>,
    writing: Option<Wait>,
}

/// done when signal is raised or the service goes away. trying again tells which
fn wait_for(stream: &TcpStream, handle: &Handle, signal: Signal) -> Wait {
    let (stream, handle) = (stream.clone(), handle.clone());
    Box::pin(async move {
        let [(a, sa), (b, sb)] = stream.session_failure_sources();
        let lost = race(handle.ready(a, sa), handle.ready(b, sb));
        race(handle.ready(stream.event().handle(), signal), lost).await
    })
}

impl PollIo for TcpIo {
    fn poll_read(&mut self, cx: &mut Context<'_>, buf: &mut [u8]) -> Poll<io::Result<usize>> {
        let Self { stream, handle, reading, .. } = self;
        poll_io(reading, cx, || wait_for(stream, handle, READABLE), || Ok(stream.try_read(buf)?))
    }

    fn poll_write(&mut self, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        let Self { stream, handle, writing, .. } = self;
        poll_io(writing, cx, || wait_for(stream, handle, WRITABLE), || Ok(stream.try_write(buf)?))
    }

    /// every write already rings vnet
    fn poll_flush(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_finish(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(self.stream.finish().map_err(|e| io_error(e.into())))
    }
}
