use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec::Vec;
use core::task::Poll;

use vespertine_abi::packet::{
    KIND_BYTES, KIND_ERROR, KIND_TYPE_DESCRIPTION, MAX_FRAME_BODY,
};

use super::{Packet, PacketReader, format_packet_value, record::SchemaTable};
use crate::{Error, IoError, Read};

#[derive(Debug)]
pub enum PipelineReadError<E> {
    Transport(E),
    Projection(Error),
    Upstream(String),
    MidItem,
}

pub struct PipelineReader {
    packets: PacketReader<{ MAX_FRAME_BODY as usize }>,
    packet_limit: usize,
    schemas: SchemaTable,
    pending: Vec<u8>,
    offset: usize,
    prepared: Option<Packet>,
    held: Option<Packet>,
    skipped: VecDeque<Packet>,
    skipped_charge: usize,
}

impl PipelineReader {
    pub fn new(packet_limit: usize) -> Self {
        Self {
            packets: PacketReader::new(packet_limit),
            packet_limit,
            schemas: SchemaTable::default(),
            pending: Vec::new(),
            offset: 0,
            prepared: None,
            held: None,
            skipped: VecDeque::new(),
            skipped_charge: 0,
        }
    }

    /// read the next complete packet at an item boundary
    pub fn read_item<R: Read>(&mut self, source: &R) -> Result<Option<Packet>, PipelineReadError<R::Error>>
    where
        R::Error: From<Error> + From<IoError>,
    {
        match self.poll_item(source, |_| false)? {
            Poll::Ready(packet) => Ok(packet),
            Poll::Pending => unreachable!("blocking transport returned pending"),
        }
    }

    pub fn poll_item<R: Read>(
        &mut self, source: &R, would_block: impl Fn(&R::Error) -> bool,
    ) -> Result<Poll<Option<Packet>>, PipelineReadError<R::Error>>
    where
        R::Error: From<Error> + From<IoError>,
    {
        if self.offset != 0 {
            return Err(PipelineReadError::MidItem);
        }
        if let Some(packet) = self.skipped.pop_front() {
            self.skipped_charge -= Self::prefetch_charge(&packet);
            return Ok(Poll::Ready(Some(packet)));
        }
        if let Some(mut packet) = self.prepared.take() {
            if packet.kind == KIND_BYTES {
                packet.payload = core::mem::take(&mut self.pending);
            } else {
                self.pending.clear();
            }
            return Ok(Poll::Ready(Some(packet)));
        }
        self.poll_next_packet(source, &would_block)
    }

    /// Items looked at by byte polling remain available until a byte read advances.
    pub fn has_skipped_items(&self) -> bool { !self.skipped.is_empty() }

    pub fn has_held_item(&self) -> bool { self.held.is_some() }

    /// A read will reproduce the error even with no more wire input.
    pub fn has_pending_error(&self) -> bool { self.held.is_some() || self.packets.is_failed() }

    /// Finish a consuming byte read that encountered EOF or an error.
    pub fn finish_byte_read(&mut self) {
        self.skipped.clear();
        self.skipped_charge = 0;
        if self.held.as_ref().is_some_and(|packet| packet.kind == KIND_ERROR) {
            self.held = None;
        }
    }

    fn prefetch_charge(packet: &Packet) -> usize {
        core::mem::size_of::<Packet>() + packet.payload.capacity()
            + packet.display.as_ref().map_or(0, String::capacity)
    }

    pub fn pending_bytes(&self) -> usize {
        self.pending.len() - self.offset
    }

    /// read available projected bytes, blocking until some bytes/eof/error
    pub fn read_bytes<R: Read>(&mut self, source: &R, dst: &mut [u8]) -> Result<usize, PipelineReadError<R::Error>>
    where
        R::Error: From<Error> + From<IoError>,
    {
        if dst.is_empty() {
            return Ok(0);
        }

        match self.poll_bytes(source, |_| false) {
            Ok(Poll::Ready(true)) => Ok(self.consume_bytes(dst.len(), |src| dst[..src.len()].copy_from_slice(src))),
            Ok(Poll::Ready(false)) => {
                self.finish_byte_read();
                Ok(0)
            },
            Ok(Poll::Pending) => unreachable!("blocking transport returned pending"),
            Err(error) => {
                self.finish_byte_read();
                Err(error)
            },
        }
    }

    /// prepare bytes without consuming them
    /// Ready(false) is clean eof
    pub fn poll_bytes<R: Read>(
        &mut self, source: &R, would_block: impl Fn(&R::Error) -> bool,
    ) -> Result<Poll<bool>, PipelineReadError<R::Error>>
    where
        R::Error: From<Error> + From<IoError>,
    {
        while self.pending_bytes() == 0 {
            let mut packet = match self.poll_next_packet(source, &would_block)? {
                Poll::Ready(Some(packet)) => packet,
                Poll::Ready(None) => return Ok(Poll::Ready(false)),
                Poll::Pending => return Ok(Poll::Pending),
            };

            self.pending = match packet.kind {
                KIND_BYTES if !packet.payload.is_empty() => core::mem::take(&mut packet.payload),
                KIND_BYTES | KIND_TYPE_DESCRIPTION => {
                    let charge = Self::prefetch_charge(&packet);
                    // A probe may skip metadata and empty packets without consuming
                    // them for item readers. Bound the retained lookahead.
                    let limit = self.packet_limit.max(core::mem::size_of::<Packet>());
                    if charge > limit.saturating_sub(self.skipped_charge) && !self.skipped.is_empty() {
                        self.held = Some(packet);
                        return Err(PipelineReadError::Projection(Error::invalid_argument(
                            "packet lookahead limit reached".into(),
                        )));
                    }
                    if self.skipped.try_reserve(1).is_err() {
                        self.held = Some(packet);
                        return Err(PipelineReadError::Projection(Error::invalid_argument(
                            "cannot allocate packet lookahead".into(),
                        )));
                    }
                    self.skipped_charge += charge;
                    self.skipped.push_back(packet);
                    continue;
                },
                KIND_ERROR => {
                    let error = match core::str::from_utf8(&packet.payload) {
                        Ok(text) => PipelineReadError::Upstream(text.into()),
                        Err(_) => PipelineReadError::Projection(Error::invalid_encoding(
                            "application error is not UTF-8".into(),
                        )),
                    };
                    self.held = Some(packet);
                    return Err(error);
                },
                _ => {
                    let text = match &packet.display {
                        Some(display) => Ok(display.clone()),
                        None => format_packet_value(
                            packet.as_ref(),
                            &self.schemas,
                            self.packet_limit,
                        ),
                    };

                    match text {
                        Ok(text) => {
                            let mut bytes = text.into_bytes();
                            bytes.push(b'\n');
                            bytes
                        },
                        Err(error) => {
                            self.held = Some(packet);
                            return Err(PipelineReadError::Projection(error));
                        },
                    }
                },
            };
            self.prepared = Some(packet);
        }

        Ok(Poll::Ready(true))
    }

    /// expose the initialized prefix to the caller, then advance the shared cursor
    pub fn consume_bytes(&mut self, limit: usize, copy: impl FnOnce(&[u8])) -> usize {
        let count = limit.min(self.pending_bytes());
        let end = self.offset + count;
        copy(&self.pending[self.offset..end]);
        if count != 0 {
            self.prepared = None;
            self.finish_byte_read();
        }
        self.offset = end;

        if self.offset == self.pending.len() {
            self.pending.clear();
            self.offset = 0;
        }

        count
    }

    fn poll_next_packet<R: Read>(
        &mut self, source: &R, would_block: impl Fn(&R::Error) -> bool,
    ) -> Result<Poll<Option<Packet>>, PipelineReadError<R::Error>>
    where
        R::Error: From<Error> + From<IoError>,
    {
        if let Some(packet) = self.held.take() {
            return Ok(Poll::Ready(Some(packet)));
        }

        let packet = match self.packets.poll_packet(source, would_block)
            .map_err(PipelineReadError::Transport)?
        {
            Poll::Ready(packet) => packet,
            Poll::Pending => return Ok(Poll::Pending),
        };

        if let Some(packet) = &packet
            && packet.kind == KIND_TYPE_DESCRIPTION
        {
            self.schemas.declare(&packet.payload)
                .map_err(PipelineReadError::Projection)?;
        }

        Ok(Poll::Ready(packet))
    }
}
