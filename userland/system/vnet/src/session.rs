use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::Arc;

use vasync::socket::AsyncSocket;
use vasync::{
    Handle,
    race,
};
use vespertine_abi::packet::{
    KIND_REPLY,
    KIND_TYPE_DESCRIPTION,
};
use vstd::event::Event;
use vstd::log::SystemLog;
use vstd::packet::record::encode_description;
use vstd::packet::{
    Packet,
    PacketRef,
    Reply,
    ReplyBody,
    ServicePacketReader,
    decode_request,
    decode_u64_value,
    encode_reply,
};
use vstd::portal::{
    accept_handle,
    offer_handle,
};
use vstd::socket::Socket;
use vstd::vmo::{
    MemoryPool,
    SharedVmo,
};
use vstd::{
    Error,
    StdResult,
    env,
};

use std::net::IpAddr;
use crate::connection::{
    Connection,
    failure,
};
use crate::lwip::dns;
use vstd::net::protocol::{
    BELL,
    BELL_RIGHTS,
    EVENT_RIGHTS,
    Failure,
    Hello,
    OP_CLOSE,
    OP_HELLO,
    OP_OPEN,
    OP_RESOLVE,
    Open,
    Opened,
    POOL_RIGHTS,
    REGION_RIGHTS,
    REPLY_RECORDS,
    Resolve,
    Resolved,
    VERSION,
    region,
};
use crate::limits::SessionBudget;
use crate::stack::Stack;

enum Wake {
    Control(Option<Packet>),
    Bell,
}

/// what HELLO brings
struct Client {
    pool: MemoryPool,
    bell: Event,
}

pub struct Session {
    handle: Handle,
    control: AsyncSocket,
    reader: ServicePacketReader,
    client: Option<Client>,
    connections: BTreeMap<u32, Rc<Connection>>,
    stack: Stack,
    budget: SessionBudget,
    log: Rc<SystemLog>,
    described: bool,
    next_id: u32,
}

impl Session {
    pub fn new(handle: &Handle, socket: Socket, stack: Stack, budget: SessionBudget, log: Rc<SystemLog>) -> Self {
        Self {
            handle: handle.clone(),
            control: AsyncSocket::new(socket, handle),
            reader: ServicePacketReader::service(),
            client: None,
            connections: BTreeMap::new(),
            stack,
            budget,
            log,
            described: false,
            next_id: 1,
        }
    }

    pub async fn run(mut self) -> StdResult<()> {
        loop {
            match self.next().await? {
                Wake::Control(Some(packet)) => self.answer(packet).await?,
                Wake::Control(None) => return Ok(()),
                Wake::Bell => {
                    if let Some(client) = &self.client {
                        client.bell.clear()?;
                        self.connections.values().for_each(|conn| conn.wake());
                    }
                },
            }
        }
    }

    async fn next(&mut self) -> StdResult<Wake> {
        let Self { handle, control, reader, client, .. } = self;
        let on_control = async { control.read_packet(reader).await.map(Wake::Control) };
        match client {
            Some(client) => {
                let on_bell = async { handle.ready(client.bell.handle(), BELL).await.map(|()| Wake::Bell) };
                race(on_control, on_bell).await
            },
            None => on_control.await,
        }
    }

    async fn answer(&mut self, packet: Packet) -> StdResult<()> {
        let request = decode_request(packet.as_ref())?;
        let result = match request.operation {
            OP_HELLO => self.hello(request.arguments),
            OP_OPEN => self.open(request.arguments),
            OP_CLOSE => self.close(request.arguments),
            OP_RESOLVE => self.resolve(request.arguments).await,
            _ => Err(Failure::InvalidRequest),
        };

        if !self.described && result.is_ok() {
            for record in REPLY_RECORDS {
                let description = encode_description(record.id, record.name, record.version, record.fields)?;
                self.control.write_packet(PacketRef::new(KIND_TYPE_DESCRIPTION, &description)).await?;
            }
            self.described = true;
        }
        let message = result.as_ref().err().map(|&failure| Error::from(failure).message).unwrap_or_default();
        let body = match &result {
            Ok(value) => ReplyBody::Success(value),
            Err(failure) => ReplyBody::Failure { code: failure.code(), message: &message },
        };
        let reply = encode_reply(Reply { id: request.id, body })?;
        self.control.write_packet(PacketRef::new(KIND_REPLY, &reply)).await
    }

    fn hello(&mut self, arguments: &[u8]) -> Result<Vec<u8>, Failure> {
        let hello = Hello::decode(arguments).map_err(|_| Failure::InvalidRequest)?;
        if hello.version != VERSION {
            return Err(Failure::VersionMismatch);
        }
        if self.client.is_some() {
            return Err(Failure::InvalidRequest);
        }
        let session = self.control.socket().handle();
        let pool = accept_handle(session, hello.pool, POOL_RIGHTS).map_err(|_| Failure::InvalidRequest)?;
        let pool = MemoryPool::from_handle(pool.into_id());
        let bell = accept_handle(session, hello.bell, BELL_RIGHTS).map_err(|_| Failure::InvalidRequest)?;
        self.client = Some(Client { pool, bell: Event::from_handle(bell.into_id()) });
        Ok(Vec::new())
    }

    fn open(&mut self, arguments: &[u8]) -> Result<Vec<u8>, Failure> {
        let Some(client) = &self.client else { return Err(Failure::InvalidRequest) };
        let open = Open::decode(arguments).map_err(|_| Failure::InvalidRequest)?;
        let (record, active) = self.budget.reserve().ok_or(Failure::TooManyConnections)?;
        let id = self.next_id;
        self.next_id = id.checked_add(1).ok_or(Failure::Internal)?;
        let session = self.control.socket().handle();
        let event = accept_handle(session, open.event, EVENT_RIGHTS).map_err(|_| Failure::InvalidRequest)?;
        let event = Event::from_handle(event.into_id());
        let vmo = client.pool.allocate(region::LEN).map_err(|_| Failure::TooManyConnections)?;
        let region = Arc::new(SharedVmo::from_vmo(vmo, env::self_handle()).map_err(|_| Failure::Internal)?);
        let offer = offer_handle(session, region.vmo().handle(), REGION_RIGHTS).map_err(|_| Failure::Internal)?;

        let opened = Opened { id, region: offer }.encode().map_err(|_| Failure::Internal)?;
        let connection = Connection::start(self.stack.clone(), open, region, event, record, active, Rc::clone(&self.log));
        self.connections.insert(id, connection);
        Ok(opened)
    }

    async fn resolve(&self, arguments: &[u8]) -> Result<Vec<u8>, Failure> {
        if self.client.is_some() {
            return Err(Failure::InvalidRequest);
        }
        let resolve = Resolve::decode(arguments).map_err(|_| Failure::InvalidRequest)?;
        let address = dns::resolve_ipv4(&resolve.host, &self.stack).map_err(failure)?.await.map_err(failure)?;
        Resolved { addresses: vec![IpAddr::V4(address)] }.encode().map_err(|_| Failure::Internal)
    }

    fn close(&mut self, arguments: &[u8]) -> Result<Vec<u8>, Failure> {
        let id = decode_u64_value(arguments).ok().and_then(|id| u32::try_from(id).ok()).ok_or(Failure::InvalidRequest)?;
        self.connections.remove(&id).ok_or(Failure::InvalidRequest)?.close();
        Ok(Vec::new())
    }
}

impl Drop for Session {
    fn drop(&mut self) { self.connections.values().for_each(|connection| connection.close()); }
}
