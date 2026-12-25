use std::sync::Arc;

use vespertine_abi::Signal;
use vpacket::packet::encode_u64_value;

use crate::event::Event;
use crate::net::protocol::{
    BELL,
    BELL_RIGHTS,
    EVENT_RIGHTS,
    Failure,
    Hello,
    MAX_HOST_LEN,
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
use crate::packet::{
    CallError,
    ServiceClient,
};
use crate::portal::{
    accept_handle,
    offer_handle,
    revoke_offer,
};
use crate::proc::Waiter;
use crate::socket::Socket;
use std::sync::nonpoison::Mutex;
use crate::vmo::{
    MemoryPool,
    SharedVmo,
    Vmo,
};
use crate::{
    Error,
    StdResult,
    env,
};

pub(super) struct Session {
    control: Mutex<ServiceClient<Arc<Socket>>>,
    socket: Arc<Socket>,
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
        let socket = Arc::new(NETWORK_SERVICE.open_socket(env::root(), env::cwd())?);
        let handle = socket.handle();
        let mut client = ServiceClient::from_transport(Arc::clone(&socket));

        let pool = MemoryPool::create(env::memory_pool(), limit)?;
        let bell = Event::create()?;

        let hello = Hello {
            version: VERSION,
            pool: offer_handle(handle, pool.handle(), POOL_RIGHTS)?,
            bell: offer_handle(handle, bell.handle(), BELL_RIGHTS)?,
        };

        client.call(OP_HELLO, Some(&hello.encode()?)).map_err(rpc_error)?;
        Ok(Arc::new(Self { control: Mutex::new(client), socket, bell, lost: Event::create()?, _pool: pool }))
    }

    fn fail(&self) { let _ = self.lost.update(Signal::USER_0, Signal::new()); }

    pub fn ring(&self) -> StdResult<()> { Ok(self.bell.update(BELL, Signal::new()).inspect_err(|_| self.fail())?) }

    pub fn wait(&self, event: &Event, signal: Signal) -> StdResult<()> {
        let mut wait =
            Waiter::new().on(event.handle(), signal).on(self.socket.handle(), Signal::PEER_CLOSED).on(self.lost.handle(), Signal::USER_0);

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
                if !client.is_open() {
                    self.fail()
                };
            }
            result?
        };

        let lease = Lease { session: Arc::clone(self), id: opened.id };
        let id = accept_handle(handle, opened.region, REGION_RIGHTS)?;
        let region = SharedVmo::from_vmo(Vmo::from_handle(id, region::LEN), env::self_handle())?;
        Ok((lease, event, Arc::new(region)))
    }

    pub(super) fn failure_sources(&self) -> [(vespertine_abi::HandleID, Signal); 2] {
        [(self.socket.handle(), Signal::PEER_CLOSED), (self.lost.handle(), Signal::USER_0)]
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        let mut client = self.session.control.lock();
        let id = encode_u64_value(u64::from(self.id));
        if client.call(OP_CLOSE, Some(&id)).is_err() && !client.is_open() {
            self.session.fail();
        }
    }
}
