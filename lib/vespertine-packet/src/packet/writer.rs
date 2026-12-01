extern crate alloc;

use alloc::collections::BTreeMap;
use alloc::vec::Vec;
use core::num::NonZeroU32;

use vespertine_abi::packet::{
    END,
    FrameHeader,
    MAX_FRAME_BODY,
    START,
    StartPrefix,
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
    kind: u16,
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
        let prefix =
            StartPrefix { payload_len: packet.payload.len() as u64, display_len: packet.display.map(|text| text.len() as u64) }.encode();
        Self { kind: packet.kind, prefix: Some(prefix), display: packet.display.unwrap_or("").as_bytes(), payload: packet.payload }
    }
}

impl<'a> Iterator for PacketFragments<'a> {
    type Item = EncodedFragment<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.prefix.is_none() && self.display.is_empty() && self.payload.is_empty() {
            return None;
        }
        let prefix = self.prefix.take();
        let prefix_len = prefix.as_ref().map_or(0, |p| p.len());
        let capacity = MAX_FRAME_BODY as usize - prefix_len;
        let display = take_prefix(&mut self.display, capacity);
        let payload = take_prefix(&mut self.payload, capacity - display.len());
        let mut flags = if prefix.is_some() { START } else { 0 };
        if self.display.is_empty() && self.payload.is_empty() {
            flags |= END;
        }
        let len = prefix_len + display.len() + payload.len();
        let header =
            FrameHeader::new(self.kind, flags, len as u32).expect("fragment length and flags were bounded during construction").encode();
        Some(EncodedFragment { header, prefix, display, payload })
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
