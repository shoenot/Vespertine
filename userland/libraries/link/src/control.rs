use alloc::format;
use alloc::vec::Vec;
use core::fmt;
use core::num::NonZeroU32;

use vespertine_abi::packet::TYPE_FIRST_RECORD;
use vstd::packet::RecordDescriptor;
use vstd::packet::record::{
    Field,
    NUMBER,
    encode_record,
};
use vstd::portal::PortalOfferId;
use vstd::{
    Error,
    ErrorKind,
    StdResult,
};

use crate::shared::{
    BUFFER_LEN,
    MAX_BUFFERS,
};

pub const VERSION: u64 = 1;

pub const OP_HELLO: u32 = 1;
pub const OP_START: u32 = 2;
pub const OP_STATS: u32 = 3;

pub const STATUS_INVALID_REQUEST: NonZeroU32 = NonZeroU32::new(1).unwrap();
pub const STATUS_VERSION_MISMATCH: NonZeroU32 = NonZeroU32::new(2).unwrap();
pub const STATUS_INTERNAL_ERROR: NonZeroU32 = NonZeroU32::new(3).unwrap();

pub const MIN_FRAME_LEN: usize = 60;

pub const HELLO_RECORD: RecordDescriptor =
    RecordDescriptor { id: TYPE_FIRST_RECORD, name: "vespertine.link.Hello", version: 1, fields: &[("version", NUMBER)] };

pub const OFFER_RECORD: RecordDescriptor = RecordDescriptor {
    id: TYPE_FIRST_RECORD + 1,
    name: "vespertine.link.Offer",
    version: 1,
    fields: &[
        ("mac", NUMBER),
        ("max_frame", NUMBER),
        ("buffers", NUMBER),
        ("vmo", NUMBER),
        ("driver_bell", NUMBER),
        ("stack_bell", NUMBER),
    ],
};

pub const STATE_RECORD: RecordDescriptor = RecordDescriptor {
    id: TYPE_FIRST_RECORD + 2,
    name: "vespertine.link.State",
    version: 1,
    fields: &[("up", NUMBER), ("speed_mbps", NUMBER), ("full_duplex", NUMBER)],
};

pub const STATS_RECORD: RecordDescriptor = RecordDescriptor {
    id: TYPE_FIRST_RECORD + 3,
    name: "vespertine.link.Stats",
    version: 1,
    fields: &[
        ("rx_packets", NUMBER),
        ("rx_bytes", NUMBER),
        ("rx_missed", NUMBER),
        ("rx_errors", NUMBER),
        ("rx_crc_errors", NUMBER),
        ("rx_length_errors", NUMBER),
        ("rx_multicast", NUMBER),
        ("tx_packets", NUMBER),
        ("tx_bytes", NUMBER),
        ("tx_dropped", NUMBER),
        ("tx_errors", NUMBER),
        ("collisions", NUMBER),
    ],
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MacAddress(pub [u8; 6]);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Duplex {
    Half,
    Full,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkState {
    Down,
    Up { speed_mbps: u32, duplex: Duplex },
}

#[derive(Debug, Clone, Copy)]
pub struct Hello {
    pub version: u64,
}

#[derive(Debug, Clone, Copy)]
pub struct Offer {
    pub mac: MacAddress,
    pub max_frame: usize,
    pub buffers: u32,
    pub vmo: PortalOfferId,
    pub driver_bell: PortalOfferId,
    pub stack_bell: PortalOfferId,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct NetworkStats {
    pub rx_packets: u64,
    pub rx_bytes: u64,
    /// frames the hardware dropped because no descriptor was free
    pub rx_missed: u64,
    /// all damaged frames
    pub rx_errors: u64,
    pub rx_crc_errors: u64,
    /// runts, giants, and frames that spilled across descriptors
    pub rx_length_errors: u64,
    pub rx_multicast: u64,
    pub tx_packets: u64,
    pub tx_bytes: u64,
    /// frames the driver couldn't queue
    pub tx_dropped: u64,
    pub tx_errors: u64,
    pub collisions: u64,
}

fn invalid(what: &str) -> Error { Error::invalid_encoding(format!("bad link {what}")) }

fn encode_numbers(descriptor: RecordDescriptor, numbers: &[u64]) -> StdResult<Vec<u8>> {
    let fields: Vec<Field<'_>> = numbers.iter().map(|&number| Field::Number(number)).collect();
    Ok(encode_record(descriptor, &fields)?)
}

fn decode_numbers<const N: usize>(descriptor: RecordDescriptor, bytes: &[u8]) -> StdResult<[u64; N]> {
    let fields = descriptor.decode_argument(bytes)?;
    if fields.len() != N {
        return Err(invalid(descriptor.name));
    }
    let mut numbers = [0; N];
    for (number, field) in numbers.iter_mut().zip(&fields) {
        let Field::Number(value) = field else { return Err(invalid(descriptor.name)) };
        *number = *value;
    }
    Ok(numbers)
}

pub fn status_from_error(error: &Error) -> NonZeroU32 {
    match error.kind {
        ErrorKind::InvalidArgument | ErrorKind::InvalidEncoding => STATUS_INVALID_REQUEST,
        _ => STATUS_INTERNAL_ERROR,
    }
}

impl fmt::Display for MacAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [a, b, c, d, e, g] = self.0;
        write!(f, "{a:02x}:{b:02x}:{c:02x}:{d:02x}:{e:02x}:{g:02x}")
    }
}

impl MacAddress {
    fn to_bits(self) -> u64 {
        let [a, b, c, d, e, f] = self.0;
        u64::from_be_bytes([0, 0, a, b, c, d, e, f])
    }

    fn from_bits(bits: u64) -> Option<Self> {
        let [z0, z1, a, b, c, d, e, f] = bits.to_be_bytes();
        (z0 == 0 && z1 == 0).then_some(Self([a, b, c, d, e, f]))
    }
}

impl Hello {
    pub fn encode(&self) -> StdResult<Vec<u8>> { encode_numbers(HELLO_RECORD, &[self.version]) }

    pub fn decode(bytes: &[u8]) -> StdResult<Self> {
        let [version] = decode_numbers(HELLO_RECORD, bytes)?;
        Ok(Self { version })
    }
}

impl Offer {
    pub fn encode(&self) -> StdResult<Vec<u8>> {
        encode_numbers(
            OFFER_RECORD,
            &[
                self.mac.to_bits(),
                self.max_frame as u64,
                u64::from(self.buffers),
                self.vmo as u64,
                self.driver_bell as u64,
                self.stack_bell as u64,
            ],
        )
    }

    pub fn decode(bytes: &[u8]) -> StdResult<Self> {
        let [mac, max_frame, buffers, vmo, driver_bell, stack_bell] = decode_numbers(OFFER_RECORD, bytes)?;
        let mac = MacAddress::from_bits(mac).ok_or_else(|| invalid("MAC address"))?;
        if !(MIN_FRAME_LEN as u64..=BUFFER_LEN as u64).contains(&max_frame) {
            return Err(invalid("maximum frame size"));
        }
        if !(1..=u64::from(MAX_BUFFERS)).contains(&buffers) {
            return Err(invalid("buffer count"));
        }
        Ok(Self {
            mac,
            max_frame: max_frame as usize,
            buffers: buffers as u32,
            vmo: vmo as usize,
            driver_bell: driver_bell as usize,
            stack_bell: stack_bell as usize,
        })
    }
}

impl LinkState {
    pub fn encode(&self) -> StdResult<Vec<u8>> {
        let numbers = match *self {
            LinkState::Down => [0, 0, 0],
            LinkState::Up { speed_mbps, duplex } => [1, u64::from(speed_mbps), u64::from(duplex == Duplex::Full)],
        };
        encode_numbers(STATE_RECORD, &numbers)
    }

    pub fn decode(bytes: &[u8]) -> StdResult<Self> {
        let [up, speed_mbps, full_duplex] = decode_numbers(STATE_RECORD, bytes)?;
        let duplex = match full_duplex {
            0 => Duplex::Half,
            1 => Duplex::Full,
            _ => return Err(invalid("duplex")),
        };
        match up {
            0 => Ok(LinkState::Down),
            1 => {
                let speed_mbps = u32::try_from(speed_mbps).map_err(|_| invalid("link speed"))?;
                Ok(LinkState::Up { speed_mbps, duplex })
            },
            _ => Err(invalid("link state")),
        }
    }
}

impl NetworkStats {
    pub fn encode(&self) -> StdResult<Vec<u8>> {
        encode_numbers(
            STATS_RECORD,
            &[
                self.rx_packets,
                self.rx_bytes,
                self.rx_missed,
                self.rx_errors,
                self.rx_crc_errors,
                self.rx_length_errors,
                self.rx_multicast,
                self.tx_packets,
                self.tx_bytes,
                self.tx_dropped,
                self.tx_errors,
                self.collisions,
            ],
        )
    }

    pub fn decode(bytes: &[u8]) -> StdResult<Self> {
        let [
            rx_packets,
            rx_bytes,
            rx_missed,
            rx_errors,
            rx_crc_errors,
            rx_length_errors,
            rx_multicast,
            tx_packets,
            tx_bytes,
            tx_dropped,
            tx_errors,
            collisions,
        ] = decode_numbers(STATS_RECORD, bytes)?;
        Ok(Self {
            rx_packets,
            rx_bytes,
            rx_missed,
            rx_errors,
            rx_crc_errors,
            rx_length_errors,
            rx_multicast,
            tx_packets,
            tx_bytes,
            tx_dropped,
            tx_errors,
            collisions,
        })
    }
}
