use alloc::format;
use alloc::vec::Vec;
use core::future::Future;

use vasync::socket::AsyncSocket;
use vasync::{Handle, Runtime, race};
use vespertine_abi::packet::{KIND_ITEM, KIND_REQUEST};
use vespertine_abi::tag::CAP_LINK_CONNECT;
use vespertine_abi::AccessRights as R;
use vlink::control::{Hello, LinkState, MacAddress, NetworkStats, OP_HELLO, OP_START, OP_STATS, Offer, VERSION};
use vlink::stack::StackEnd;
use vlink::{BELL, BUFFER_LEN};
use vstd::event::Event;
use vstd::fs::{Path, resolve_from};
use vstd::packet::{Packet, PacketRef, ReplyBody, Request, ServicePacketReader, decode_item, decode_reply, encode_request};
use vstd::portal::{accept_handle, connect};
use vstd::socket::Socket;
use vstd::{Error, StdResult, env};
use vsys::sys_close;

const LINK: &str = "/Devices/Link0";
/// QEMU's user-mode gateway, which answers ARP for itself
const GATEWAY: [u8; 4] = [10, 0, 2, 2];
/// the address QEMU's DHCP would give the guest
const GUEST: [u8; 4] = [10, 0, 2, 15];
const ETHERTYPE_ARP: u16 = 0x0806;
const ARP_REQUEST: u16 = 1;
const ARP_REPLY: u16 = 2;
const TIMEOUT_NS: u64 = 2_000_000_000;

/// the netstack's side of the control channel
struct Control {
    socket: AsyncSocket,
    reader: ServicePacketReader,
    next_id: u32,
}

/// 'future', or a timeout error naming 'what'
async fn within<T>(handle: &Handle, what: &str, future: impl Future<Output = StdResult<T>>) -> StdResult<T> {
    let timeout = async {
        handle.sleep(TIMEOUT_NS).await?;
        Err::<T, Error>(Error::io(format!("timed out waiting for {what}")))
    };
    race(future, timeout).await
}

/// who-has 10.0.2.2, tell 10.0.2.15
fn arp_request(mac: MacAddress) -> [u8; 42] {
    let mut frame = [0u8; 42];
    frame[0..6].copy_from_slice(&[0xFF; 6]);
    frame[6..12].copy_from_slice(&mac.0);
    frame[12..14].copy_from_slice(&ETHERTYPE_ARP.to_be_bytes());
    frame[14..16].copy_from_slice(&1u16.to_be_bytes()); // hardware type: Ethernet
    frame[16..18].copy_from_slice(&0x0800u16.to_be_bytes()); // protocol type: IPv4
    frame[18] = 6;
    frame[19] = 4;
    frame[20..22].copy_from_slice(&ARP_REQUEST.to_be_bytes());
    frame[22..28].copy_from_slice(&mac.0);
    frame[28..32].copy_from_slice(&GUEST);
    // 32..38, the target MAC, stays zero
    frame[38..42].copy_from_slice(&GATEWAY);
    frame
}

fn is_gateway_reply(frame: &[u8]) -> bool {
    let field = |range: core::ops::Range<usize>| frame.get(range);
    field(12..14) == Some(&ETHERTYPE_ARP.to_be_bytes()[..])
        && field(20..22) == Some(&ARP_REPLY.to_be_bytes()[..])
        && field(28..32) == Some(&GATEWAY[..])
}

impl Control {
    async fn send(&mut self, operation: u32, arguments: &[u8]) -> StdResult<u32> {
        let id = self.next_id;
        self.next_id += 1;
        let bytes = encode_request(Request { id, operation, arguments })?;
        self.socket.write_packet(PacketRef::new(KIND_REQUEST, &bytes)).await?;
        Ok(id)
    }

    async fn next(&mut self) -> StdResult<Packet> {
        self.socket.read_packet(&mut self.reader).await?.ok_or_else(|| Error::end_of_stream("driver closed the session".into()))
    }

    /// the reply to request 'id'. link-state items that arrive first are skipped
    async fn reply(&mut self, id: u32) -> StdResult<Vec<u8>> {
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

    async fn call(&mut self, operation: u32, arguments: &[u8]) -> StdResult<Vec<u8>> {
        let id = self.send(operation, arguments).await?;
        self.reply(id).await
    }

    /// the next item streamed under request 'id'
    async fn item(&mut self, id: u32) -> StdResult<Vec<u8>> {
        let packet = self.next().await?;
        let item = decode_item(packet.as_ref())?;
        if item.id != id {
            return Err(Error::invalid_encoding(format!("item for {} while waiting for {id}", item.id)));
        }
        Ok(item.value.to_vec())
    }
}

/// waits for the gateway's ARP reply, putting every received buffer straight back up for receiving
async fn gateway_reply(handle: &Handle, link: &mut StackEnd) -> StdResult<()> {
    let mut bytes = [0u8; BUFFER_LEN];
    loop {
        handle.ready(link.stack_bell().handle(), BELL).await?;
        link.clear_bell()?;
        link.collect()?;
        let mut found = false;
        while let Some(frame) = link.next_received() {
            found |= is_gateway_reply(link.pool().read(frame, &mut bytes));
            link.post_rx(frame.buffer())?;
        }
        link.publish()?;
        if found {
            return Ok(());
        }
    }
}

async fn exchange(handle: &Handle) -> StdResult<()> {
    let portal = resolve_from(&Path::new(LINK), env::root(), env::cwd(), R::READ)?;
    let session = connect(portal, CAP_LINK_CONNECT, R::READ | R::WRITE);
    let _ = sys_close(portal);
    let session = session?;
    let mut control =
        Control { socket: AsyncSocket::new(Socket::from_handle(session), handle), reader: ServicePacketReader::service(), next_id: 1 };

    let hello = Hello { version: VERSION }.encode()?;
    let offer = Offer::decode(&within(handle, "HELLO", control.call(OP_HELLO, &hello)).await?)?;
    let vmo = accept_handle(session, offer.vmo, R::READ | R::WRITE | R::MUTATE)?;
    let driver_bell = Event::from_handle(accept_handle(session, offer.driver_bell, R::READ | R::MUTATE)?);
    let stack_bell = Event::from_handle(accept_handle(session, offer.stack_bell, R::READ | R::MUTATE)?);
    let mut link = StackEnd::adopt(offer.buffers, vmo, driver_bell, stack_bell)?;

    for _ in 0..offer.buffers / 2 {
        let buffer = link.allocate().expect("a fresh link has every buffer spare");
        link.post_rx(buffer)?;
    }
    link.publish()?;

    let start = control.send(OP_START, &[]).await?;
    let mut state = LinkState::decode(&within(handle, "the first link state", control.item(start)).await?)?;
    while state == LinkState::Down {
        state = LinkState::decode(&within(handle, "link up", control.item(start)).await?)?;
    }

    let buffer = link.allocate().expect("half the pool is still spare");
    link.send(buffer, &arp_request(offer.mac))?;
    link.publish()?;
    within(handle, "the gateway's ARP reply", gateway_reply(handle, &mut link)).await?;

    let stats = NetworkStats::decode(&within(handle, "STATS", control.call(OP_STATS, &[])).await?)?;
    if stats.tx_packets == 0 || stats.rx_packets == 0 {
        return Err(Error::io(format!("stats missed the exchange: {stats:?}")));
    }
    Ok(())
}

pub fn link_test() -> Result<(), Error> {
    let runtime = Runtime::new(16)?;
    let handle = runtime.handle().clone();
    runtime.block_on(async move { exchange(&handle).await })??;
    Ok(())
}
