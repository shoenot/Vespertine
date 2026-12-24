use alloc::sync::Arc;
use vespertine_abi::Signal;
use vpacket::packet::encode_u64_value;
use crate::StdResult;
use crate::env;
use crate::net::protocol::BELL;
use crate::net::protocol::BELL_RIGHTS;
use crate::net::protocol::EVENT_RIGHTS;
use crate::net::protocol::Hello;
use crate::net::protocol::MAX_HOST_LEN;
use crate::net::protocol::NETWORK_SERVICE;
use crate::net::protocol::OP_CLOSE;
use crate::net::protocol::OP_HELLO;
use crate::net::protocol::OP_OPEN;
use crate::net::protocol::Open;
use crate::net::protocol::Opened;
use crate::net::protocol::POOL_RIGHTS;
use crate::net::protocol::REGION_RIGHTS;
use crate::net::protocol::VERSION;
use crate::net::protocol::region;
use crate::packet::CallError;
use crate::packet::ServiceClient;

use crate::Error;
use crate::net::protocol::Failure;
use crate::portal::accept_handle;
use crate::portal::offer_handle;
use crate::portal::revoke_offer;
use crate::proc::Waiter;
use crate::vmo::SharedVmo;
use crate::vmo::Vmo;
use crate::{event::Event, socket::Socket, vmo::MemoryPool};
use crate::sync::Mutex;

pub(super) struct Session {
    control: Mutex<ServiceClient<Socket>>,
    socket: Socket,
    bell: Event,
    lost: Event,
    _pool: MemoryPool,
}

pub(super) struct Lease {
    pub session: Arc<Session>,
    id: u32,
}

fn rpc_error(error: CallError) -> Error {
    match error {
        CallError::Remote { code, .. } => Failure::from_code(code.get()).into(),
        other => other.into(),
    }
}

impl Session {
    pub fn connect(limit: usize) -> StdResult<Arc<Self>> {
        let socket = NETWORK_SERVICE.open_socket(env::root(), env::cwd())?;
        let handle = socket.handle();
        let mut client = ServiceClient::from_transport(Socket::borrow_handle(handle));

        let pool = MemoryPool::create(limit)?;
        let bell = Event::create()?;

        let hello = Hello {
            version: VERSION,
            pool: offer_handle(handle, pool.handle(), POOL_RIGHTS)?,
            bell: offer_handle(handle, bell.handle(), BELL_RIGHTS)?,
        };

        client.call(OP_HELLO, Some(&hello.encode()?)).map_err(rpc_error)?;
        Ok(Arc::new(Self { control: Mutex::new(client), socket, bell, lost: Event::create()?, _pool: pool }))
    }

    fn fail(&self) {
        let _ = self.lost.update(Signal::USER_0, Signal::new());
    }

    pub fn ring(&self) -> StdResult<()> {
        self.bell.update(BELL, Signal::new()).inspect_err(|_| self.fail())
    }

    pub fn wait(&self, event: &Event, signal: Signal) -> StdResult<()> {
        let mut wait = Waiter::new()
            .on(event.handle(), signal)
            .on(self.socket.handle(), Signal::PEER_CLOSED)
            .on(self.lost.handle(), Signal::USER_0);

        wait.wait()?;

        if wait.ready(1) || wait.ready(2) {
            return Err(Error::broken_socket("network service disconnected".into()));
        }
        Ok(())
    }

    pub fn open(self: &Arc<Self>, host: &str, port: u16) -> StdResult<(Lease, Event, Arc<SharedVmo>)> {
        if host.is_empty() || host.len() > MAX_HOST_LEN || host.contains('\0') || port == 0 {
            return Err(Error::invalid_argument("invalid TCP host or port".into()));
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
                if client.session_handle().is_err() { self.fail() };
            }
            result?
        };

        let lease = Lease { session: Arc::clone(self), id: opened.id };
        let id = accept_handle(handle, opened.region, REGION_RIGHTS)?;
        let region = SharedVmo::from_vmo(Vmo::from_handle(id, region::LEN))?;
        Ok((lease, event, Arc::new(region)))
    }

    pub(super) fn failure_sources(&self) -> [(vespertine_abi::HandleID, Signal); 2] {
        [
            (self.socket.handle(), Signal::PEER_CLOSED),
            (self.lost.handle(), Signal::USER_0),
        ]
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        let mut client = self.session.control.lock();
        let id = encode_u64_value(u64::from(self.id));
        if client.call(OP_CLOSE, Some(&id)).is_err() && client.session_handle().is_err() {
            self.session.fail();
        }
    }
}
