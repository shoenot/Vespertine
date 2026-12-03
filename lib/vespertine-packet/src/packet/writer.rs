extern crate alloc;

use alloc::collections::BTreeMap;
use alloc::vec::Vec;
use core::num::NonZeroU32;
use core::task::Poll;

use vespertine_abi::packet::{
    END, FrameHeader, MAX_FRAME_BODY, PacketLayout, START, StartPrefix,
};
use vespertine_io::IoError;

use super::record::{
    Field,
    MAX_SCHEMAS,
    RecordSchema,
    decode_fields,
    decode_record_fields,
    write_description,
};
use super::{
    CallResult,
    Reply,
    ReplyBody,
    write_item,
    write_reply,
};
use crate::packet::PacketRef;
use crate::packet::record::FieldType;
use crate::{
    Error,
    Write,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct RecordDescriptor {
    pub id: u32,
    pub name: &'static str,
    pub version: u32,
    pub fields: &'static [(&'static str, FieldType)],
}

impl RecordDescriptor {
    pub fn decode_argument<'a>(self, bytes: &'a [u8]) -> Result<Vec<Field<'a>>, Error> {
        decode_record_fields(self.id, self.fields.iter().map(|(_, ty)| *ty), bytes)
    }

    pub fn decode_result<'a>(self, result: &'a CallResult) -> Result<Vec<Field<'a>>, Error> {
        let schema =
            result.schema().filter(|s| self.matches(s)).ok_or_else(|| Error::invalid_encoding("unexpected result schema".into()))?;
        decode_fields(schema, result.bytes())
    }

    pub fn matches(self, schema: &RecordSchema) -> bool {
        schema.name == self.name &&
            schema.version == self.version &&
            schema.fields.iter().map(|(name, ty)| (name.as_str(), *ty)).eq(self.fields.iter().copied())
    }
}

pub struct ReplyWriter<'a, W> {
    sink: &'a W,
    schemas: BTreeMap<u32, RecordDescriptor>,
}

impl<'a, W: Write> ReplyWriter<'a, W>
where
    W::Error: From<Error> + From<vespertine_io::IoError>,
{
    pub fn new(sink: &'a W) -> Self { Self { sink, schemas: BTreeMap::new() } }

    pub fn describe(&mut self, schema: RecordDescriptor) -> Result<(), W::Error> {
        if let Some(previous) = self.schemas.get(&schema.id) {
            return if *previous == schema { Ok(()) } else { Err(Error::invalid_argument("conflicting record description".into()).into()) };
        }
        if self.schemas.len() >= MAX_SCHEMAS {
            return Err(Error::invalid_argument("too many record descriptions".into()).into());
        }
        write_description(self.sink, schema.id, schema.name, schema.version, schema.fields)?;
        self.schemas.insert(schema.id, schema);
        Ok(())
    }

    pub fn success(&self, id: u32, value: &[u8]) -> Result<(), W::Error> {
        write_reply(self.sink, Reply { id, body: ReplyBody::Success(value) })
    }

    pub fn failure(&self, id: u32, code: NonZeroU32, message: &str) -> Result<(), W::Error> {
        write_reply(self.sink, Reply { id, body: ReplyBody::Failure { code, message } })
    }

    pub fn item(&self, id: u32, value: &[u8]) -> Result<(), W::Error> { write_item(self.sink, id, value) }
}

fn take_prefix<'a>(source: &mut &'a [u8], limit: usize) -> &'a [u8] {
    let count = source.len().min(limit);
    let (taken, remaining) = source.split_at(count);
    *source = remaining;
    taken
}

pub struct PacketFragments<'a> {
    layout: PacketLayout,
    prefix: Option<[u8; vespertine_abi::packet::START_PREFIX_LEN]>,
    display: &'a [u8],
    payload: &'a [u8],
}

pub struct EncodedFragment<'a> {
    pub header: [u8; vespertine_abi::packet::HEADER_LEN],
    pub prefix: Option<[u8; vespertine_abi::packet::START_PREFIX_LEN]>,
    pub display: &'a [u8],
    pub payload: &'a [u8],
}

impl<'a> PacketFragments<'a> {
    pub fn new(packet: PacketRef<'a>) -> Self {
        let display = packet.display.unwrap_or("").as_bytes();
        let payload = packet.payload;
        let prefix = StartPrefix { 
            payload_len: packet.payload.len() as u64, 
            display_len: packet.display.map(|text| text.len() as u64) 
        }.encode();
        Self { 
            layout: PacketLayout::new(packet.kind, display.len(), payload.len()), 
            prefix: Some(prefix), 
            display: packet.display.unwrap_or("").as_bytes(), 
            payload: packet.payload 
        }
    }
}

impl<'a> Iterator for PacketFragments<'a> {
    type Item = EncodedFragment<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        let frame = self.layout.next()?;
        let display = take_prefix(&mut self.display, frame.display_len);
        let payload = take_prefix(&mut self.payload, frame.payload_len);
        let prefix = if frame.start { self.prefix.take() } else { None };
        Some(EncodedFragment { header: frame.header.encode(), prefix, display, payload })
    }
}

pub fn write_packet<W>(sink: &W, packet: PacketRef<'_>) -> Result<(), W::Error>
where
    W: Write + ?Sized,
    W::Error: From<IoError>,
{
    for fragment in PacketFragments::new(packet) {
        sink.write_all(&fragment.header)?;
        if let Some(prefix) = fragment.prefix {
            sink.write_all(&prefix)?;
        }
        sink.write_all(fragment.display)?;
        sink.write_all(fragment.payload)?;
    }
    Ok(())
}

pub struct PendingPacketWrite {
    bytes: Vec<u8>,
    written: usize,
    failed: bool,
}

impl PendingPacketWrite {
    pub fn new(packet: PacketRef<'_>) -> Self {
        let mut bytes = Vec::new();

        for fragment in PacketFragments::new(packet) {
            bytes.extend_from_slice(&fragment.header);
            if let Some(prefix) = fragment.prefix {
                bytes.extend_from_slice(&prefix);
            }
            bytes.extend_from_slice(fragment.display);
            bytes.extend_from_slice(fragment.payload);
        }

        Self { bytes, written: 0, failed: false }
    }

    pub fn poll_write<W: Write + ?Sized>(&mut self, sink: &W, would_block: impl Fn(&W::Error) -> bool) -> Result<Poll<()>, W::Error> 
    where
        W::Error: From<Error> + From<IoError> {
        if self.failed {
            return Err(Error::invalid_encoding("packet write has failed".into()).into());
        }

        while self.written < self.bytes.len() {
            match sink.write(&self.bytes[self.written..]) {
                Ok(0) => {
                    self.failed = true;
                    return Err(IoError::WriteZero { expected: self.bytes.len(), written: self.written }.into())
                },
                Ok(count) => self.written += count,
                Err(e) if would_block(&e) => return Ok(Poll::Pending),
                Err(e) => {
                    self.failed = true;
                    return Err(e);
                },
            }
        }

        Ok(Poll::Ready(()))
    }
}
