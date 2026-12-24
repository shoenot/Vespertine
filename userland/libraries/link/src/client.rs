use alloc::format;
use alloc::vec::Vec;

use vasync::socket::AsyncSocket;
use vasync::{
    AsyncRead,
    AsyncWrite,
    Handle,
};
use vespertine_abi::AccessRights as R;
use vespertine_abi::packet::{
    KIND_ITEM,
    KIND_REQUEST,
};
use vespertine_abi::tag::CAP_LINK_CONNECT;
use vstd::event::Event;
use vstd::fs::{
    Path,
    resolve_from,
};
use vstd::packet::{
    Packet,
    PacketRef,
    ReplyBody,
    Request,
    ServicePacketReader,
    decode_item,
    decode_reply,
    encode_request,
};
use vstd::portal::{
    accept_handle,
    connect,
};
use vstd::socket::Socket;
use vstd::{
    Error,
    StdResult,
    env,
};
use vsys::sys_close;

use crate::control::{
    Hello,
    OP_HELLO,
    Offer,
    VERSION,
};
use crate::stack::StackEnd;

pub struct Control {
    socket: AsyncSocket,
    reader: ServicePacketReader,
    next_id: u32,
}

pub struct Session {
    pub control: Control,
    pub link: StackEnd,
    pub offer: Offer,
}

impl Control {
    pub async fn send(&mut self, operation: u32, arguments: &[u8]) -> StdResult<u32> {
        let id = self.next_id;
        self.next_id += 1;
        let bytes = encode_request(Request { id, operation, arguments })?;
        self.socket.write_packet(PacketRef::new(KIND_REQUEST, &bytes)).await?;
        Ok(id)
    }

    pub async fn next(&mut self) -> StdResult<Packet> {
        self.socket.read_packet(&mut self.reader).await?.ok_or_else(|| Error::end_of_stream("driver closed the session".into()))
    }

    pub async fn reply(&mut self, id: u32) -> StdResult<Vec<u8>> {
        loop {
            let packet = self.next().await?;
            if packet.kind == KIND_ITEM {
                continue;
            }
            let reply = decode_reply(packet.as_ref())?;
            if reply.id != id {
                return Err(Error::invalid_encoding(format!("reply to {} while waiting for {id}", reply.id)));
            }
            return match reply.body {
                ReplyBody::Success(value) => Ok(value.to_vec()),
                ReplyBody::Failure { code, message } => Err(Error::io(format!("link request {id} failed with {code}: {message}"))),
            };
        }
    }

    pub async fn call(&mut self, operation: u32, arguments: &[u8]) -> StdResult<Vec<u8>> {
        let id = self.send(operation, arguments).await?;
        self.reply(id).await
    }
}

pub fn item_of(packet: &Packet, id: u32) -> StdResult<Vec<u8>> {
    let item = decode_item(packet.as_ref())?;
    if item.id != id {
        return Err(Error::invalid_encoding(format!("item for {} while waiting for {id}", item.id)));
    }
    Ok(item.value.to_vec())
}

impl Session {
    pub async fn connect(handle: &Handle, path: &str) -> StdResult<Self> {
        let portal = resolve_from(&Path::new(path), env::root(), env::cwd(), R::READ)?;
        let session = connect(portal, CAP_LINK_CONNECT, R::READ | R::WRITE);
        let _ = sys_close(portal);
        let session = session?;
        let mut control =
            Control { socket: AsyncSocket::new(Socket::from_handle(session), handle), reader: ServicePacketReader::service(), next_id: 1 };
        let hello = Hello { version: VERSION }.encode()?;
        let offer = Offer::decode(&control.call(OP_HELLO, &hello).await?)?;
        let vmo = accept_handle(session, offer.vmo, R::READ | R::WRITE | R::MUTATE)?;
        let driver_bell = Event::from_handle(accept_handle(session, offer.driver_bell, R::READ | R::MUTATE)?);
        let stack_bell = Event::from_handle(accept_handle(session, offer.stack_bell, R::READ | R::MUTATE)?);
        let link = StackEnd::adopt(offer.buffers, vmo, driver_bell, stack_bell)?;
        Ok(Self { control, link, offer })
    }
}
