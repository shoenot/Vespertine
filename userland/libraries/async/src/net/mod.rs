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
