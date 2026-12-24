use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::future::{
    Future,
    pending,
};
use core::num::NonZeroU32;
use core::sync::atomic::{
    AtomicBool,
    Ordering,
};

use vasync::interrupt::AsyncInterrupt;
use vasync::socket::AsyncSocket;
use vasync::{
    AsyncRead,
    AsyncWrite,
    Handle,
    race,
};
use vespertine_abi::packet::{
    KIND_ITEM,
    KIND_REPLY,
};
use vespertine_abi::tag::{
    CAP_DEVICE_PUBLISH,
    CAP_LINK_CONNECT,
};
use vespertine_abi::{
    AccessRights,
    HandleID,
};
use vlink::control::{
    Hello,
    LinkState,
    MacAddress,
    NetworkStats,
    OP_HELLO,
    OP_START,
    OP_STATS,
    Offer,
    STATUS_INVALID_REQUEST,
    STATUS_VERSION_MISMATCH,
    VERSION,
    status_from_error,
};
use vlink::driver::DriverEnd;
use vlink::{
    BELL,
    BUFFER_LEN,
    Frame,
};
use vstd::fs::link_object;
use vstd::log::SystemLog;
use vstd::packet::{
    Packet,
    PacketRef,
    Reply,
    ReplyBody,
    ServicePacketReader,
    decode_request,
    encode_item,
    encode_reply,
};
use vstd::portal::{
    create_portal,
    offer_handle,
};
use vstd::socket::Socket;
use vstd::time::get_monotonic_time;
use vstd::{
    Error,
    StdResult,
    env,
    ready,
};
use vsys::sys_close;

const ACCEPT_LEN: usize = 8;
const MEMORY_RIGHTS: AccessRights = AccessRights::READ.union(AccessRights::WRITE).union(AccessRights::MUTATE);
const BELL_RIGHTS: AccessRights = AccessRights::READ.union(AccessRights::MUTATE);
const SESSION_RIGHTS: AccessRights = AccessRights::READ.union(AccessRights::WRITE);

static LINK_TAKEN: AtomicBool = AtomicBool::new(false);

pub trait NetworkInterfaceController {
    const TICK_NS: u64;
    const LINK_BUFFERS: u32;

    fn mac_address(&self) -> MacAddress;

    /// the largest frame that send accepts, without FCS
    fn max_frame(&self) -> usize;

    fn link_state(&self) -> LinkState;

    /// runs after each interrupt to acknowledge and handle stuff
    fn service(&mut self) -> StdResult<()>;

    fn receive(&mut self, limit: usize, deliver: impl FnMut(&[u8]) -> StdResult<()>) -> StdResult<()>;

    /// frames that 'send' can queue right now after reclaiming finished ones
    fn tx_space(&mut self) -> usize;

    fn send(&mut self, frame: &[u8]) -> StdResult<()>;

    fn stats(&mut self) -> NetworkStats;

    fn tick(&mut self) -> StdResult<()>;
}

enum Wake {
    Interrupt(StdResult<u64>),
    Tick(StdResult<()>),
    Accept(StdResult<usize>),
    Control(StdResult<Option<Packet>>),
    Bell(StdResult<()>),
}

struct Failure {
    code: NonZeroU32,
    message: String,
}

struct Started {
    id: u32,
    reported: LinkState,
}

struct Link {
    end: DriverEnd,
    started: Option<Started>,
}

struct Session {
    control: AsyncSocket,
    reader: ServicePacketReader,
    link: Option<Link>,
}

async fn maybe<T>(future: Option<impl Future<Output = T>>) -> T {
    match future {
        Some(future) => future.await,
        None => pending().await,
    }
}

fn now() -> StdResult<u64> { Ok(get_monotonic_time()? as u64) }

/// publish the device in /Devices
pub fn publish_link(handle: &Handle) -> StdResult<AsyncSocket> {
    let name = env::args().into_iter().next().ok_or_else(|| Error::invalid_argument("launched without a link name".into()))?;
    let publisher =
        env::capability(CAP_DEVICE_PUBLISH).ok_or_else(|| Error::access_denied("launched without a device publisher".into()))?;
    let (portal, accept) = create_portal(CAP_LINK_CONNECT, SESSION_RIGHTS)?;
    let linked = link_object(publisher.id, &name, portal.handle());
    let _ = sys_close(publisher.id);
    linked?;
    ready::announce()?;
    Ok(AsyncSocket::new(accept, handle))
}

impl From<Error> for Failure {
    fn from(error: Error) -> Self { Self { code: status_from_error(&error), message: error.message } }
}

impl Failure {
    fn invalid(message: &str) -> Self { Self { code: STATUS_INVALID_REQUEST, message: message.into() } }
}

impl Session {
    fn accept(message: &[u8; ACCEPT_LEN], handle: &Handle) -> Self {
        let [s0, s1, s2, s3, p0, p1, p2, p3] = *message;
        let _ = sys_close(HandleID(u32::from_le_bytes([p0, p1, p2, p3]) as usize));
        let socket = Socket::from_handle(HandleID(u32::from_le_bytes([s0, s1, s2, s3]) as usize));
        Self { control: AsyncSocket::new(socket, handle), reader: ServicePacketReader::service(), link: None }
    }

    async fn reply(&self, id: u32, body: ReplyBody<'_>) -> StdResult<()> {
        let bytes = encode_reply(Reply { id, body })?;
        self.control.write_packet(PacketRef::new(KIND_REPLY, &bytes)).await
    }

    async fn fail(&self, id: u32, failure: Failure) -> StdResult<()> {
        self.reply(id, ReplyBody::Failure { code: failure.code, message: &failure.message }).await
    }

    async fn item(&self, id: u32, value: &[u8]) -> StdResult<()> {
        let bytes = encode_item(id, value)?;
        self.control.write_packet(PacketRef::new(KIND_ITEM, &bytes)).await
    }

    async fn request<N: NetworkInterfaceController>(&mut self, nic: &mut N, packet: Packet) -> StdResult<()> {
        let request = decode_request(packet.as_ref())?;
        let id = request.id;
        if request.operation == OP_START {
            return match self.start(nic.link_state(), id) {
                Ok(first) => self.item(id, &first).await,
                Err(failure) => self.fail(id, failure).await,
            };
        }
        let result = match request.operation {
            OP_HELLO => self.hello(nic, request.arguments),
            OP_STATS => nic.stats().encode().map_err(Failure::from),
            _ => Err(Failure::invalid("unknown link operation")),
        };
        match result {
            Ok(value) => self.reply(id, ReplyBody::Success(&value)).await,
            Err(failure) => self.fail(id, failure).await,
        }
    }

    fn hello<N: NetworkInterfaceController>(&mut self, nic: &N, arguments: &[u8]) -> Result<Vec<u8>, Failure> {
        let hello = Hello::decode(arguments)?;
        if hello.version != VERSION {
            let message = format!("link protocol {} against ours {VERSION}", hello.version);
            return Err(Failure { code: STATUS_VERSION_MISMATCH, message });
        }
        if self.link.is_some() {
            return Err(Failure::invalid("HELLO twice"));
        }
        let end = DriverEnd::create(N::LINK_BUFFERS)?;
        let session = self.control.socket().handle();
        let offer = Offer {
            mac: nic.mac_address(),
            max_frame: nic.max_frame(),
            buffers: N::LINK_BUFFERS,
            vmo: offer_handle(session, end.vmo().handle(), MEMORY_RIGHTS)?,
            driver_bell: offer_handle(session, end.driver_bell().handle(), BELL_RIGHTS)?,
            stack_bell: offer_handle(session, end.stack_bell().handle(), BELL_RIGHTS)?,
        };
        let value = offer.encode()?;
        self.link = Some(Link { end, started: None });
        Ok(value)
    }

    fn start(&mut self, state: LinkState, id: u32) -> Result<Vec<u8>, Failure> {
        let Some(link) = &mut self.link else { return Err(Failure::invalid("START before HELLO")) };
        if link.started.is_some() {
            return Err(Failure::invalid("START twice"));
        }
        let first = state.encode()?;
        link.started = Some(Started { id, reported: state });
        Ok(first)
    }

    async fn report_link(&mut self, state: LinkState) -> StdResult<()> {
        let Some(Link { started: Some(started), .. }) = &mut self.link else { return Ok(()) };
        if started.reported == state {
            return Ok(());
        }
        started.reported = state;
        let id = started.id;
        self.item(id, &state.encode()?).await
    }

    /// moves frames both ways once started. until then received frames are dropped
    fn pump<N: NetworkInterfaceController>(&mut self, nic: &mut N, frames: &mut Vec<Frame>) -> StdResult<()> {
        let Some(Link { end, started: Some(_) }) = &mut self.link else {
            return nic.receive(usize::MAX, |_| Ok(()));
        };
        end.refill()?;
        let spare = end.spare();
        nic.receive(spare, |bytes| end.deliver(bytes).map(drop))?;

        frames.clear();
        end.take_tx(nic.tx_space(), frames)?;
        let mut buffer = [0; BUFFER_LEN];
        for &frame in frames.iter() {
            nic.send(end.pool().read(frame, &mut buffer))?;
            end.complete(frame.buffer())?;
        }
        end.publish()
    }

    async fn after_interrupt<N: NetworkInterfaceController>(&mut self, nic: &mut N, frames: &mut Vec<Frame>) -> StdResult<()> {
        self.report_link(nic.link_state()).await?;
        self.pump(nic, frames)
    }

    fn after_bell<N: NetworkInterfaceController>(&mut self, nic: &mut N, frames: &mut Vec<Frame>) -> StdResult<()> {
        if let Some(link) = &self.link {
            link.end.clear_bell()?;
        }
        self.pump(nic, frames)
    }
}

/// main service loop, returns only on a driver fault, or when the portal is gone
pub async fn serve<N: NetworkInterfaceController>(
    handle: &Handle,
    nic: &mut N,
    interrupt: &AsyncInterrupt,
    accept: &AsyncSocket,
    log: &SystemLog,
) -> StdResult<()> {
    let mut session: Option<Session> = None;
    let mut accepted = [0u8; ACCEPT_LEN];
    let mut frames = Vec::new();
    let mut next_tick = now()? + N::TICK_NS;

    loop {
        let wake = {
            let on_interrupt = async { Wake::Interrupt(interrupt.wait().await) };
            let on_tick = async { Wake::Tick(handle.sleep_until(next_tick).await) };
            let on_accept = if session.is_none() { Some(async { Wake::Accept(accept.read(&mut accepted).await) }) } else { None };
            let (on_control, on_bell) = match &mut session {
                Some(Session { control, reader, link }) => {
                    let on_bell = match link {
                        Some(Link { end, started: Some(_) }) => {
                            Some(async move { Wake::Bell(handle.ready(end.driver_bell().handle(), BELL).await) })
                        },
                        _ => None,
                    };
                    (Some(async move { Wake::Control(control.read_packet(reader).await) }), on_bell)
                },
                None => (None, None),
            };
            race(race(on_interrupt, on_tick), race(maybe(on_accept), race(maybe(on_control), maybe(on_bell)))).await
        };

        let outcome = match wake {
            Wake::Interrupt(count) => {
                count?;
                nic.service()?;
                match &mut session {
                    Some(active) => Some(active.after_interrupt(nic, &mut frames).await),
                    None => {
                        nic.receive(usize::MAX, |_| Ok(()))?;
                        None
                    },
                }
            },
            Wake::Tick(result) => {
                result?;
                nic.tick()?;
                next_tick = now()? + N::TICK_NS;
                None
            },
            Wake::Accept(read) => {
                if read? != ACCEPT_LEN {
                    return Err(Error::io("link portal closed".into()));
                }
                session = Some(Session::accept(&accepted, handle));
                None
            },
            Wake::Control(packet) => {
                let active = session.as_mut().expect("only a session reads control packets");
                Some(match packet {
                    Ok(Some(packet)) => active.request(nic, packet).await,
                    Ok(None) => Err(Error::end_of_stream("vnet closed the session".into())),
                    Err(error) => Err(error),
                })
            },
            Wake::Bell(result) => {
                let active = session.as_mut().expect("only a started link waits on its bell");
                Some(result.and_then(|()| active.after_bell(nic, &mut frames)))
            },
        };

        if let Some(Err(error)) = outcome {
            let _ = log.info(&format!("link session ended: {error}"));
            session = None;
        }
    }
}
