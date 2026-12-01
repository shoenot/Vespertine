mod tags;
pub use tags::*;

pub const MAGIC: u32 = 0xc001_ca75;
pub const VERSION: u16 = 2;

pub const HEADER_LEN: usize = 16;
pub const START_PREFIX_LEN: usize = 16;
pub const MAX_FRAME_BODY: u32 = 64 * 1024;
pub const MAX_SERVICE_PAYLOAD: u32 = 64 * 1024;

pub const START: u32 = 1 << 0;
pub const END: u32 = 1 << 1;
pub const NO_DISPLAY: u64 = u64::MAX;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeaderError {
    BadMagic,
    UnsupportedVersion(u16),
    UnknownFlags(u32),
    BodyTooLarge(u32),
    MissingStartPrefix,
    EmptyContinuation,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameHeader {
    pub kind: u16,
    flags: u32,
    body_len: u32,
}

impl FrameHeader {
    pub fn new(kind: u16, flags: u32, body_len: u32) -> Result<Self, HeaderError> {
        if flags & !(START | END) != 0 {
            return Err(HeaderError::UnknownFlags(flags));
        }
        if body_len > MAX_FRAME_BODY {
            return Err(HeaderError::BodyTooLarge(body_len));
        }
        if flags & START != 0 && body_len < START_PREFIX_LEN as u32 {
            return Err(HeaderError::MissingStartPrefix);
        }
        if flags & START == 0 && body_len == 0 {
            return Err(HeaderError::EmptyContinuation);
        }

        Ok(Self { kind, flags, body_len })
    }

    pub fn starts_packet(self) -> bool { self.flags & START != 0 }
    pub fn ends_packet(self) -> bool { self.flags & END != 0 }
    pub fn body_len(self) -> u32 { self.body_len }

    pub fn encode(self) -> [u8; HEADER_LEN] {
        let mut bytes = [0; HEADER_LEN];
        bytes[0..4].copy_from_slice(&MAGIC.to_le_bytes());
        bytes[4..6].copy_from_slice(&VERSION.to_le_bytes());
        bytes[6..8].copy_from_slice(&self.kind.to_le_bytes());
        bytes[8..12].copy_from_slice(&self.flags.to_le_bytes());
        bytes[12..16].copy_from_slice(&self.body_len.to_le_bytes());
        bytes
    }

    pub fn decode(bytes: [u8; HEADER_LEN]) -> Result<Self, HeaderError> {
        let [m0, m1, m2, m3, v0, v1, k0, k1, f0, f1, f2, f3, n0, n1, n2, n3] = bytes;

        if u32::from_le_bytes([m0, m1, m2, m3]) != MAGIC {
            return Err(HeaderError::BadMagic);
        }
        let version = u16::from_le_bytes([v0, v1]);
        if version != VERSION {
            return Err(HeaderError::UnsupportedVersion(version));
        }

        Self::new(u16::from_le_bytes([k0, k1]), u32::from_le_bytes([f0, f1, f2, f3]), u32::from_le_bytes([n0, n1, n2, n3]))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StartPrefix {
    pub payload_len: u64,
    pub display_len: Option<u64>,
}

impl StartPrefix {
    pub fn encode(self) -> [u8; START_PREFIX_LEN] {
        let mut bytes = [0; START_PREFIX_LEN];
        bytes[0..8].copy_from_slice(&self.payload_len.to_le_bytes());
        bytes[8..16].copy_from_slice(&self.display_len.unwrap_or(NO_DISPLAY).to_le_bytes());
        bytes
    }

    pub fn decode(bytes: [u8; START_PREFIX_LEN]) -> Self {
        let (payload, display) = bytes.split_at(8);
        let payload_len = u64::from_le_bytes(payload.try_into().unwrap());
        let display_len = u64::from_le_bytes(display.try_into().unwrap());

        Self { payload_len, display_len: (display_len != NO_DISPLAY).then_some(display_len) }
    }
}
