use alloc::format;
use alloc::sync::Arc;

use vespertine_abi::Signal;
use vstd::event::Event;
use vstd::vmo::SharedVmo;
use vstd::{
    Error,
    StdResult,
};

use crate::ring::{
    Entry,
    RingLayout,
};

pub const BUFFER_LEN: usize = 2048;
pub const MAX_BUFFERS: u32 = 1 << 16;
pub const BELL: Signal = Signal::USER_0;
const PAGE: usize = 4096;

/// a buffer index as it crosses a ring, not yet checked
#[derive(Debug, Clone, Copy)]
pub(crate) struct RawBuffer(u16);

/// a buffer index and frame length as they cross a ring, not yet checked
#[derive(Debug, Clone, Copy)]
pub(crate) struct RawFrame {
    buffer: u16,
    len: u16,
}

/// a buffer index known to be in range
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Buffer(pub(crate) u16);

/// a buffer holding 'len' bytes of frame, both known to be in range
#[derive(Debug, Clone, Copy)]
pub struct Frame {
    buffer: Buffer,
    len: u16,
}

/// where everything sits. both sides derive it from the buffer count alone
#[derive(Debug, Clone, Copy)]
pub(crate) struct LinkLayout {
    pub rx_free: RingLayout,
    pub rx_done: RingLayout,
    pub tx_ready: RingLayout,
    pub tx_done: RingLayout,
    pub pool: usize,
    pub len: usize,
}

/// the frame buffers inside the shared region
#[derive(Debug)]
pub struct Pool {
    region: Arc<SharedVmo>,
    offset: usize,
    buffers: u32,
}

/// one doorbell per direction. the producer rings after publishing, the consumer clears before draining
#[derive(Debug)]
pub(crate) struct Bells {
    incoming: Event,
    outgoing: Event,
}

pub(crate) fn ring_full() -> Error { Error::io("peer stopped releasing ring slots".into()) }

impl Entry for RawBuffer {
    fn to_word(self) -> u32 { u32::from(self.0) }

    fn from_word(word: u32) -> Self { Self(word as u16) }
}

impl Entry for RawFrame {
    fn to_word(self) -> u32 { u32::from(self.buffer) | u32::from(self.len) << 16 }

    fn from_word(word: u32) -> Self { Self { buffer: word as u16, len: (word >> 16) as u16 } }
}

impl From<Buffer> for RawBuffer {
    fn from(buffer: Buffer) -> Self { Self(buffer.0) }
}

impl From<Frame> for RawFrame {
    fn from(frame: Frame) -> Self { Self { buffer: frame.buffer.0, len: frame.len } }
}

impl Frame {
    pub fn buffer(self) -> Buffer { self.buffer }

    pub fn len(self) -> usize { usize::from(self.len) }
}

impl LinkLayout {
    pub(crate) fn new(buffers: u32) -> StdResult<Self> {
        if buffers == 0 || buffers > MAX_BUFFERS {
            return Err(Error::invalid_argument(format!("{buffers} buffers, need 1 to {MAX_BUFFERS}")));
        }
        let capacity = buffers.next_power_of_two();
        let step = RingLayout { offset: 0, capacity }.len();
        let ring = |position: usize| RingLayout { offset: (position * step) as u32, capacity };
        let pool = (4 * step).next_multiple_of(PAGE);
        Ok(Self {
            rx_free: ring(0),
            rx_done: ring(1),
            tx_ready: ring(2),
            tx_done: ring(3),
            pool,
            len: pool + buffers as usize * BUFFER_LEN,
        })
    }
}

impl Pool {
    pub(crate) fn new(region: Arc<SharedVmo>, layout: &LinkLayout, buffers: u32) -> Self { Self { region, offset: layout.pool, buffers } }

    pub(crate) fn region(&self) -> &SharedVmo { &self.region }

    pub fn buffers(&self) -> u32 { self.buffers }

    pub(crate) fn buffer(&self, raw: RawBuffer) -> StdResult<Buffer> {
        if u32::from(raw.0) >= self.buffers {
            return Err(Error::io(format!("peer named buffer {} of {}", raw.0, self.buffers)));
        }
        Ok(Buffer(raw.0))
    }

    pub(crate) fn frame(&self, raw: RawFrame) -> StdResult<Frame> {
        let buffer = self.buffer(RawBuffer(raw.buffer))?;
        if usize::from(raw.len) > BUFFER_LEN {
            return Err(Error::io(format!("peer sent a {}-byte frame", raw.len)));
        }
        Ok(Frame { buffer, len: raw.len })
    }

    fn offset(&self, buffer: Buffer) -> usize { self.offset + usize::from(buffer.0) * BUFFER_LEN }

    pub fn read<'a>(&self, frame: Frame, into: &'a mut [u8; BUFFER_LEN]) -> &'a [u8] {
        let bytes = &mut into[..frame.len()];
        self.region.copy_out(self.offset(frame.buffer), bytes);
        bytes
    }

    pub fn write(&self, buffer: Buffer, bytes: &[u8]) -> Frame {
        assert!(bytes.len() <= BUFFER_LEN, "{}-byte frame doesn't fit a {BUFFER_LEN}-byte buffer", bytes.len());
        self.region.copy_in(self.offset(buffer), bytes);
        Frame { buffer, len: bytes.len() as u16 }
    }
}

impl Bells {
    pub(crate) fn new(incoming: Event, outgoing: Event) -> Self { Self { incoming, outgoing } }

    pub(crate) fn incoming(&self) -> &Event { &self.incoming }

    pub(crate) fn outgoing(&self) -> &Event { &self.outgoing }

    pub(crate) fn clear(&self) -> StdResult<()> { self.incoming.clear() }

    /// rings the peer if 'published' entries went out
    pub(crate) fn ring(&self, published: u32) -> StdResult<()> {
        if published != 0 {
            self.outgoing.set_state(BELL)?;
        }
        Ok(())
    }
}
