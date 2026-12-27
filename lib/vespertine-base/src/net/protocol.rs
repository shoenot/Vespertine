use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;
use core::num::NonZeroU32;
use core::net::{IpAddr, Ipv6Addr};

use vespertine_abi::packet::TYPE_FIRST_RECORD;
use vespertine_abi::tag::CAP_NETWORK_CONNECT;
use vespertine_abi::{
    AccessRights,
    Signal,
};
use vpacket::packet::RecordDescriptor;
use vpacket::packet::record::{
    Field,
    NUMBER,
    TEXT,
    BYTES,
    encode_record,
};

use crate::portal::PortalOfferId;
use crate::{
    Error,
    ServiceDescriptor,
};

pub const NETWORK_SERVICE: ServiceDescriptor =
    ServiceDescriptor { path: "/Services/Network", capability: CAP_NETWORK_CONNECT, rights: AccessRights::READ.union(AccessRights::WRITE) };

pub const VERSION: u64 = 3;

pub const OP_HELLO: u32 = 1;
pub const OP_OPEN: u32 = 2;
pub const OP_CLOSE: u32 = 3;
pub const OP_RESOLVE: u32 = 4;

pub const MAX_HOST_LEN: usize = 253;

pub const BELL: Signal = Signal::USER_0;
pub const READABLE: Signal = Signal::USER_0;
pub const WRITABLE: Signal = Signal::USER_1;

/// the client's: vnet allocates its regions here, so the client pays for them
pub const POOL_RIGHTS: AccessRights = AccessRights::CREATE;
/// the client's: vnet waits on it and clears it
pub const BELL_RIGHTS: AccessRights = AccessRights::READ.union(AccessRights::MUTATE);
/// the client's: vnet raises signals on it
pub const EVENT_RIGHTS: AccessRights = AccessRights::MUTATE;
/// vnet's: the client maps it
pub const REGION_RIGHTS: AccessRights = AccessRights::READ.union(AccessRights::WRITE).union(AccessRights::MUTATE);

pub mod region {
    pub const RECEIVE_LEN: usize = 256 * 1024;
    pub const SEND_LEN: usize = 256 * 1024;

    // written by vnet
    pub const STATE: usize = 0;
    pub const RECEIVE_TAIL: usize = 4;
    pub const SEND_HEAD: usize = 8;

    pub const LOCAL_PORT: usize = 12;
    pub const LOCAL_ADDRESS: usize = 16;
    pub const REMOTE_ADDRESS: usize = 32;
    pub const REMOTE_PORT: usize = 48;

    // written by the client
    pub const RECEIVE_HEAD: usize = 64;
    pub const SEND_TAIL: usize = 68;
    /// nonzero once the client has published its last byte
    pub const SEND_FINISHED: usize = 72;

    /// NO_DELAY and KEEP_ALIVE
    pub const OPTIONS: usize = 76;
    /// 0 for DEFAULT_TTL
    pub const TTL: usize = 80;

    /// send small writes right away instead of gathering them
    pub const NO_DELAY: u32 = 1;
    /// probe an idle peer
    pub const KEEP_ALIVE: u32 = 2;
    pub const DEFAULT_TTL: u8 = 255;

    pub const RECEIVE_RING: usize = 4096;
    pub const SEND_RING: usize = RECEIVE_RING + RECEIVE_LEN;
    pub const LEN: usize = SEND_RING + SEND_LEN;
}

const HELLO_RECORD: RecordDescriptor = RecordDescriptor {
    id: TYPE_FIRST_RECORD,
    name: "vespertine.network.Hello",
    version: 1,
    fields: &[("version", NUMBER), ("pool", NUMBER), ("bell", NUMBER)],
};

const OPEN_RECORD: RecordDescriptor = RecordDescriptor {
    id: TYPE_FIRST_RECORD + 2,
    name: "vespertine.network.Open",
    version: 1,
    fields: &[("host", TEXT), ("port", NUMBER), ("event", NUMBER)],
};

pub const OPENED_RECORD: RecordDescriptor = RecordDescriptor {
    id: TYPE_FIRST_RECORD + 3,
    name: "vespertine.network.Opened",
    version: 1,
    fields: &[("id", NUMBER), ("region", NUMBER)],
};

const RESOLVE_RECORD: RecordDescriptor =
    RecordDescriptor { id: TYPE_FIRST_RECORD + 4, name: "vespertine.network.Resolve", version: 1, fields: &[("host", TEXT)] };

pub const RESOLVED_RECORD: RecordDescriptor =
    RecordDescriptor { id: TYPE_FIRST_RECORD + 5, name: "vespertine.network.Resolved", version: 1, fields: &[("addresses", BYTES)] };

pub const REPLY_RECORDS: [RecordDescriptor; 2] = [OPENED_RECORD, RESOLVED_RECORD];

#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    Internal = 1,
    InvalidRequest = 2,
    VersionMismatch = 3,
    TooManyConnections = 4,
    HostNotFound = 5,
    Unreachable = 6,
    Refused = 7,
    Reset = 8,
    TimedOut = 9,
    ResourceExhausted = 10,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionState {
    Connecting,
    Open,
    /// the peer has sent everything it will. sending still works
    Finished,
    Failed(Failure),
}

#[derive(Debug, Clone, Copy)]
pub struct Hello {
    pub version: u64,
    pub pool: PortalOfferId,
    pub bell: PortalOfferId,
}

#[derive(Debug, Clone)]
pub struct Open {
    pub host: String,
    pub port: u16,
    pub event: PortalOfferId,
}

#[derive(Debug, Clone, Copy)]
pub struct Opened {
    pub id: u32,
    pub region: PortalOfferId,
}

#[derive(Debug, Clone)]
pub struct Resolve {
    pub host: String,
}

#[derive(Debug, Clone)]
pub struct Resolved {
    pub addresses: Vec<IpAddr>,
}

pub fn address_bytes(address: IpAddr) -> [u8; 16] {
    match address {
        IpAddr::V4(address) => address.to_ipv6_mapped().octets(),
        IpAddr::V6(address) => address.octets(),
    }
}

pub fn address_from_bytes(bytes: [u8; 16]) -> IpAddr { Ipv6Addr::from(bytes).to_canonical() }

pub(super) fn check_host(host: &str) -> Result<(), Error> {
    if host.is_empty() || host.len() > MAX_HOST_LEN || host.contains('\0') {
        return Err(vpacket::Error::invalid_argument("invalid host name".into()).into());
    }
    Ok(())
}

fn invalid(what: &str) -> Error { vpacket::Error::invalid_encoding(format!("bad network {what}")).into() }

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Internal => "the network service failed",
            Self::InvalidRequest => "the network service rejected the request",
            Self::VersionMismatch => "the network service speaks another protocol version",
            Self::TooManyConnections => "too many open connections",
            Self::HostNotFound => "host not found",
            Self::Unreachable => "no route to the host",
            Self::Refused => "the host refused the connection",
            Self::Reset => "the peer reset the connection",
            Self::TimedOut => "the connection timed out",
            Self::ResourceExhausted => "network resources exhausted",
        })
    }
}

impl Failure {
    pub fn code(self) -> NonZeroU32 { NonZeroU32::new(self as u32).expect("failures start at 1") }

    pub fn from_code(code: u32) -> Self {
        match code {
            2 => Self::InvalidRequest,
            3 => Self::VersionMismatch,
            4 => Self::TooManyConnections,
            5 => Self::HostNotFound,
            6 => Self::Unreachable,
            7 => Self::Refused,
            8 => Self::Reset,
            9 => Self::TimedOut,
            10 => Self::ResourceExhausted,
            _ => Self::Internal,
        }
    }
}

impl ConnectionState {
    const FAILED: u32 = 0x100;

    pub fn to_word(self) -> u32 {
        match self {
            Self::Connecting => 0,
            Self::Open => 1,
            Self::Finished => 2,
            Self::Failed(failure) => Self::FAILED | failure as u32,
        }
    }

    pub fn from_word(word: u32) -> Self {
        match word {
            0 => Self::Connecting,
            1 => Self::Open,
            2 => Self::Finished,
            word => Self::Failed(Failure::from_code(word & !Self::FAILED)),
        }
    }
}

impl Hello {
    pub fn encode(&self) -> Result<Vec<u8>, Error> {
        let numbers = [self.version, self.pool as u64, self.bell as u64];
        Ok(encode_record(HELLO_RECORD, &numbers.map(Field::Number))?)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        let fields = HELLO_RECORD.decode_argument(bytes)?;
        let [Field::Number(version), Field::Number(pool), Field::Number(bell)] = fields[..] else { return Err(invalid("hello")) };
        Ok(Self { version, pool: pool as PortalOfferId, bell: bell as PortalOfferId })
    }
}

impl Open {
    pub fn encode(&self) -> Result<Vec<u8>, Error> {
        let fields = [Field::Text(&self.host), Field::Number(u64::from(self.port)), Field::Number(self.event as u64)];
        Ok(encode_record(OPEN_RECORD, &fields)?)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        let fields = OPEN_RECORD.decode_argument(bytes)?;
        let [Field::Text(host), Field::Number(port), Field::Number(event)] = fields[..] else {
            return Err(invalid("open request"));
        };
        if !(1..=MAX_HOST_LEN).contains(&host.len()) {
            return Err(invalid("host length"));
        }
        let port = u16::try_from(port).ok().filter(|&port| port != 0).ok_or_else(|| invalid("port"))?;
        Ok(Self { host: host.into(), port, event: event as PortalOfferId })
    }
}

impl Opened {
    pub fn encode(&self) -> Result<Vec<u8>, Error> {
        let numbers = [u64::from(self.id), self.region as u64];
        Ok(encode_record(OPENED_RECORD, &numbers.map(Field::Number))?)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        let fields = OPENED_RECORD.decode_argument(bytes)?;
        let [Field::Number(id), Field::Number(region)] = fields[..] else { return Err(invalid("opened reply")) };
        let id = u32::try_from(id).map_err(|_| invalid("connection id"))?;
        Ok(Self { id, region: region as PortalOfferId })
    }
}

impl Resolve {
    pub fn encode(&self) -> Result<Vec<u8>, Error> { Ok(encode_record(RESOLVE_RECORD, &[Field::Text(&self.host)])?) }

    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        let fields = RESOLVE_RECORD.decode_argument(bytes)?;
        let [Field::Text(host)] = fields[..] else { return Err(invalid("resolve request")) };
        check_host(host)?;
        Ok(Self { host: host.into() })
    }
}

impl Resolved {
    pub fn encode(&self) -> Result<Vec<u8>, Error> {
        let bytes: Vec<u8> = self.addresses.iter().flat_map(|&address| address_bytes(address)).collect();
        Ok(encode_record(RESOLVED_RECORD, &[Field::Bytes(&bytes)])?)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        let fields = RESOLVED_RECORD.decode_argument(bytes)?;
        let [Field::Bytes(bytes)] = fields[..] else { return Err(invalid("resolved reply")) };
        let (addresses, []) = bytes.as_chunks::<16>() else { return Err(invalid("address length")) };
        Ok(Self { addresses: addresses.iter().map(|&address| address_from_bytes(address)).collect() })
    }
}
