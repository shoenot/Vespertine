use alloc::sync::Arc;

use vespertine_abi::{
    HandleID,
    Signal,
};
use vpacket::io::IoError;
use vpacket::packet::{
    CallError,
    ServiceClient,
    encode_u64_value,
};
use vsys::SysError;

use super::protocol::{
    BELL,
    BELL_RIGHTS,
    EVENT_RIGHTS,
    Failure,
    Hello,
    NETWORK_SERVICE,
    OP_CLOSE,
    OP_HELLO,
    OP_OPEN,
    Open,
    Opened,
    POOL_RIGHTS,
    REGION_RIGHTS,
    VERSION,
    region,
};
use crate::event::Event;
use crate::fs::PathBase;
use crate::net::protocol::check_host;
use crate::portal::{
    accept_handle,
    offer_handle,
    revoke_offer,
};
use crate::vmo::{
    MemoryPool,
    SharedVmo,
    Vmo,
};
use crate::wait::Waiter;
use crate::{
    Error,
    Mutex,
    Socket,
};

#[derive(Debug, Clone, Copy)]
pub struct Access {
    pub base: PathBase,
    pub memory_pool: HandleID,
    pub process: HandleID,
}

/// a connection to the network service, shared between streams
pub struct Session {
    control: Mutex<ServiceClient<Arc<Socket>>>,
    socket: Arc<Socket>,
    bell: Event,
    lost: Event,
    process: HandleID,
    _pool: MemoryPool,
}

/// an open connection's id, closed on drop
pub(super) struct Lease {
    pub session: Arc<Session>,
    id: u32,
}

pub(super) fn rpc_error(error: CallError<Error>) -> Error {
    match error {
        CallError::Io(Error::Sys(SysError::BrokenPipe) | Error::Stream(IoError::UnexpectedEof { .. })) => Error::Disconnected,
        CallError::Io(error) => error,
        CallError::Protocol(error) => error.into(),
        CallError::Remote { code, .. } => Failure::from_code(code.get()).into(),
        CallError::Closed => Error::Disconnected,
    }
}

impl Session {
    /// connections opened through this session use at most `limit` bytes
    pub fn connect(access: Access, limit: usize) -> Result<Arc<Self>, Error> {
        Self::start(NETWORK_SERVICE.connect(access.base)?, access, limit)
    }

    /// like `connect`, over a portal session that is already open
    pub fn start(socket: Socket, access: Access, limit: usize) -> Result<Arc<Self>, Error> {
        let socket = Arc::new(socket);
        let handle = socket.handle();
        let mut client = ServiceClient::from_transport(Arc::clone(&socket));

        let pool = MemoryPool::create(access.memory_pool, limit)?;
        let bell = Event::create()?;

        let hello = Hello {
            version: VERSION,
            pool: offer_handle(handle, pool.handle(), POOL_RIGHTS)?,
            bell: offer_handle(handle, bell.handle(), BELL_RIGHTS)?,
        };

        client.call(OP_HELLO, Some(&hello.encode()?)).map_err(rpc_error)?;
        Ok(Arc::new(Self { control: Mutex::new(client), socket, bell, lost: Event::create()?, process: access.process, _pool: pool }))
    }

    /// false once the service has gone away, after which every call fails
    pub fn is_alive(&self) -> bool { matches!(self.failure_waiter().wait_until(0), Ok(0)) }

    /// what to wait on, besides a stream's own event, to notice the service going away
    pub fn failure_sources(&self) -> [(HandleID, Signal); 2] {
        [(self.socket.handle(), Signal::PEER_CLOSED), (self.lost.handle(), Signal::USER_0)]
    }

    fn failure_waiter(&self) -> Waiter {
        let [(socket, closed), (lost, failed)] = self.failure_sources();
        Waiter::new().on(socket, closed).on(lost, failed)
    }

    fn fail(&self) { let _ = self.lost.update(Signal::USER_0, Signal::new()); }

    pub(super) fn ring(&self) -> Result<(), Error> { self.bell.update(BELL, Signal::new()).inspect_err(|_| self.fail()) }

    /// fails with `TimedOut` once the deadline passes. a raised signal wins over the service being gone,
    /// as what it left behind can still be read
    pub(super) fn wait(&self, event: &Event, signal: Signal, deadline_ns: u64) -> Result<(), Error> {
        let mut wait = self.failure_waiter().on(event.handle(), signal);

        if wait.wait_until(deadline_ns as usize)? == 0 {
            return Err(SysError::TimedOut.into());
        }
        if wait.ready(2) { Ok(()) } else { Err(Error::Disconnected) }
    }

    pub(super) fn open(self: &Arc<Self>, host: &str, port: u16) -> Result<(Lease, Event, Arc<SharedVmo>), Error> {
        check_host(host)?;
        if port == 0 {
            return Err(vpacket::Error::invalid_argument("invalid TCP port".into()).into());
        }

        let event = Event::create()?;
        let handle = self.socket.handle();

        let opened = {
            let mut client = self.control.lock();
            let offer = offer_handle(handle, event.handle(), EVENT_RIGHTS)?;
            let request = Open { host: host.into(), port, event: offer };
            let result = (|| {
                let reply = client.call(OP_OPEN, Some(&request.encode()?)).map_err(rpc_error)?;
                Opened::decode(reply.bytes())
            })();

            if result.is_err() {
                let _ = revoke_offer(handle, offer);
                if client.transport().is_none() {
                    self.fail()
                };
            }
            result?
        };

        // from here on, an error has to close the connection. dropping the lease takes the lock again
        let lease = Lease { session: Arc::clone(self), id: opened.id };
        let region = accept_handle(handle, opened.region, REGION_RIGHTS)?;
        let region = SharedVmo::from_vmo(Vmo::from_handle(region.into_id(), region::LEN), self.process)?;
        Ok((lease, event, Arc::new(region)))
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        let mut client = self.session.control.lock();
        let id = encode_u64_value(u64::from(self.id));
        if client.call(OP_CLOSE, Some(&id)).is_err() && client.transport().is_none() {
            self.session.fail();
        }
    }
}
