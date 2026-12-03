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

pub const MAX_PIPE_PACKET_CONTENT: usize = 8 * 1024 * 1024;
pub const MAX_PIPE_PACKET_WIRE: usize = 8_390_688;
pub const MIN_PIPE_BYTE_PACKET_WIRE: usize = HEADER_LEN + START_PREFIX_LEN + 1;

pub const PUBLISH_HAS_DISPLAY: u16 = 1 << 0;
pub const PUBLISH_NONBLOCK: u16 = 1 << 1;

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

pub fn packet_wire_len(content_len: usize) -> Option<usize> {
    let body = content_len.checked_add(START_PREFIX_LEN)?;
    let frames = body.div_ceil(MAX_FRAME_BODY as usize);
    body.checked_add(frames.checked_mul(HEADER_LEN)?)
}

pub struct FrameLayout {
    pub header: FrameHeader,
    pub start: bool,
    pub display_len: usize,
    pub payload_len: usize,
}

pub struct PacketLayout {
    kind: u16,
    start: bool,
    display_left: usize,
    payload_left: usize,
}

impl PacketLayout {
    pub fn new(kind: u16, display_len: usize, payload_len: usize) -> Self {
        Self { kind, start: true, display_left: display_len, payload_left: payload_len }
    }
}

impl Iterator for PacketLayout {
    type Item = FrameLayout;

    fn next(&mut self) -> Option<Self::Item> {
        if !self.start && self.display_left == 0 && self.payload_left == 0 {
            return None;
        }

        let start = core::mem::replace(&mut self.start, false);
        let prefix_len = if start { START_PREFIX_LEN } else { 0 };
        let room = MAX_FRAME_BODY as usize - prefix_len;
        let display_len = self.display_left.min(room);
        let payload_len = self.payload_left.min(room - display_len);
        self.display_left -= display_len;
        self.payload_left -= payload_len;

        let mut flags = if start { START } else { 0 };
        if self.display_left == 0 && self.payload_left == 0 {
            flags |= END;
        }

        let body_len = prefix_len + display_len + payload_len;
        let header = FrameHeader::new(self.kind, flags, body_len as u32)
            .expect("layout bounds the frame body and flags");

        Some(FrameLayout { header, start, display_len, payload_len })
    }
}
