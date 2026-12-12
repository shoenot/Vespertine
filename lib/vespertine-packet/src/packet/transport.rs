use alloc::string::String;
use alloc::vec::Vec;
use core::task::Poll;

use vespertine_abi::packet::{
    FrameHeader,
    HEADER_LEN,
    START_PREFIX_LEN,
    StartPrefix,
};
use vespertine_io::{
    IoError,
    Read,
};

use crate::Error;
use crate::packet::{
    Packet,
    header_error,
};

pub struct FrameView<'a> {
    pub header: FrameHeader,
    pub body: &'a [u8],
}

pub struct FrameReader<const N: usize> {
    header_bytes: [u8; HEADER_LEN],
    payload: Vec<u8>,
    header: Option<FrameHeader>,
    filled: usize,
}

impl<const N: usize> FrameReader<N> {
    pub fn new() -> Self { Self { header_bytes: [0; HEADER_LEN], payload: Vec::new(), header: None, filled: 0 } }

    pub fn poll_frame<R: Read>(
        &mut self,
        source: &R,
        is_would_block: impl Fn(&R::Error) -> bool,
    ) -> Result<Poll<Option<FrameView<'_>>>, R::Error>
    where
        R::Error: From<Error> + From<IoError>,
    {
        loop {
            let target = match self.header.as_ref() {
                Some(header) => &mut self.payload[..header.body_len() as usize],
                None => &mut self.header_bytes[..],
            };

            if self.filled < target.len() {
                match source.read(&mut target[self.filled..]) {
                    Ok(0) if self.header.is_none() && self.filled == 0 => {
                        return Ok(Poll::Ready(None));
                    },
                    Ok(0) => {
                        return Err(IoError::UnexpectedEof { expected: target.len(), received: self.filled }.into());
                    },
                    Ok(count) => self.filled += count,
                    Err(error) if is_would_block(&error) => return Ok(Poll::Pending),
                    Err(error) => return Err(error),
                }
                if self.filled < target.len() {
                    continue;
                }
            }

            self.filled = 0;
            if let Some(header) = self.header.take() {
                let len = header.body_len() as usize;
                return Ok(Poll::Ready(Some(FrameView { header, body: &self.payload[..len] })));
            }

            let header = FrameHeader::decode(self.header_bytes).map_err(header_error)?;
            if header.body_len() as usize > N {
                return Err(Error::invalid_encoding("packet exceeds reader capacity".into()).into());
            }
            let len = header.body_len() as usize;
            if len > self.payload.len() {
                self.payload
                    .try_reserve_exact(len - self.payload.len())
                    .map_err(|_| Error::invalid_argument("cannot allocate frame buffer".into()))?;
                self.payload.resize(len, 0);
            }
            self.header = Some(header);
        }
    }
}

#[derive(Clone, Copy)]
struct InProgress {
    kind: u16,
    display_left: u64,
    payload_left: u64,
}

pub struct FragmentDecoder {
    active: Option<InProgress>,
}

pub struct PacketChunk<'a> {
    pub kind: u16,
    pub start: Option<StartPrefix>,
    pub display: &'a [u8],
    pub payload: &'a [u8],
    pub end: bool,
}

impl FragmentDecoder {
    pub fn new() -> Self { Self { active: None } }

    pub fn accept<'a>(&mut self, frame: FrameView<'a>) -> Result<PacketChunk<'a>, Error> {
        let header = frame.header;

        let (mut state, start, body) = match (header.starts_packet(), self.active) {
            (true, None) => {
                let (prefix, body) =
                    frame.body.split_at_checked(START_PREFIX_LEN).ok_or_else(|| Error::invalid_encoding("missing packet prefix".into()))?;

                let prefix = StartPrefix::decode(prefix.try_into().unwrap());
                let state =
                    InProgress { kind: header.kind, display_left: prefix.display_len.unwrap_or(0), payload_left: prefix.payload_len };
                (state, Some(prefix), body)
            },
            (false, Some(state)) if state.kind == header.kind => (state, None, frame.body),
            (true, Some(_)) => {
                return Err(Error::invalid_encoding("START inside packet".into()));
            },
            (false, None) => {
                return Err(Error::invalid_encoding("continuation without START".into()));
            },
            (false, Some(_)) => {
                return Err(Error::invalid_encoding("kind changed inside packet".into()));
            },
        };

        let display_count = state.display_left.min(body.len() as u64) as usize;
        let (display, payload) = body.split_at(display_count);

        if payload.len() as u64 > state.payload_left {
            return Err(Error::invalid_encoding("payload exceeds declared length".into()));
        }

        state.display_left -= display_count as u64;
        state.payload_left -= payload.len() as u64;

        let complete = state.display_left == 0 && state.payload_left == 0;
        if header.ends_packet() != complete {
            return Err(Error::invalid_encoding("END disagrees with packet lengths".into()));
        }

        self.active = if complete { None } else { Some(state) };

        Ok(PacketChunk { kind: header.kind, start, display, payload, end: complete })
    }

    pub fn finish_at_eof(&self) -> Result<(), Error> {
        if self.active.is_some() {
            return Err(Error::invalid_encoding("EOF inside fragmented packet".into()));
        }
        Ok(())
    }
}

pub(crate) struct Assembly {
    kind: u16,
    display: Option<Vec<u8>>,
    payload: Vec<u8>,
}

impl Assembly {
    pub fn new(kind: u16, prefix: StartPrefix, limit: usize) -> Result<Self, Error> {
        let too_large = || Error::invalid_argument("owned packet exceeds limit".into());
        let payload_len = usize::try_from(prefix.payload_len).map_err(|_| too_large())?;
        let display_len = prefix.display_len.map(usize::try_from).transpose().map_err(|_| too_large())?;

        let total = payload_len.checked_add(display_len.unwrap_or(0)).ok_or_else(too_large)?;

        if total > limit {
            return Err(too_large());
        }

        Ok(Self { kind, payload: buffer(payload_len)?, display: display_len.map(buffer).transpose()? })
    }

    pub fn append(&mut self, chunk: &PacketChunk<'_>) {
        if let Some(display) = &mut self.display {
            display.extend_from_slice(chunk.display);
        }
        self.payload.extend_from_slice(chunk.payload);
    }

    pub fn finish(self) -> Result<Packet, Error> {
        let display =
            self.display.map(String::from_utf8).transpose().map_err(|_| Error::invalid_encoding("invalid packet display UTF-8".into()))?;

        Ok(Packet { kind: self.kind, display, payload: self.payload })
    }
}

fn buffer(len: usize) -> Result<Vec<u8>, Error> {
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(len).map_err(|_| Error::invalid_argument("cannot allocate packet buffer".into()))?;
    Ok(bytes)
}
