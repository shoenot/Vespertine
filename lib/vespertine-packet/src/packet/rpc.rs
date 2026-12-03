extern crate alloc;

use alloc::vec::Vec;
use core::num::NonZeroU32;

use vespertine_abi::packet::{
    KIND_REPLY,
    KIND_REQUEST,
    MAX_SERVICE_PAYLOAD,
};

use crate::packet::{
    PacketRef,
    write_packet,
};
use crate::payload::{
    PayloadReader,
    write_u32,
};
use crate::{
    Error,
    Write,
};

// both request and reply have an 8 byte prefix
const PREFIX_LEN: usize = 8;

pub const MAX_ENVELOPE_BODY: usize = MAX_SERVICE_PAYLOAD as usize - PREFIX_LEN;

pub struct Request<'a> {
    pub id: u32,
    pub operation: u32,
    pub arguments: &'a [u8],
}

pub struct Reply<'a> {
    pub id: u32,
    pub body: ReplyBody<'a>,
}

pub enum ReplyBody<'a> {
    Success(&'a [u8]),
    Failure { code: NonZeroU32, message: &'a str },
}

fn encode_envelope(id: u32, tag: u32, body: &[u8]) -> Result<Vec<u8>, Error> {
    if body.len() > MAX_ENVELOPE_BODY {
        return Err(Error::invalid_argument("request or reply body is too large".into()));
    }

    let mut payload = Vec::with_capacity(PREFIX_LEN + body.len());
    write_u32(&mut payload, id);
    write_u32(&mut payload, tag);
    payload.extend_from_slice(body);
    Ok(payload)
}

pub fn encode_request(request: Request<'_>) -> Result<Vec<u8>, Error> {
    encode_envelope(request.id, request.operation, request.arguments)
}

pub fn encode_reply(reply: Reply<'_>) -> Result<Vec<u8>, Error> {
    let (status, body) = match reply.body {
        ReplyBody::Success(value) => (0, value),
        ReplyBody::Failure { code, message } => (code.get(), message.as_bytes()),
    };
    encode_envelope(reply.id, status, body)
}

pub fn decode_request<'a>(packet: PacketRef<'a>) -> Result<Request<'a>, Error> {
    if packet.kind != KIND_REQUEST {
        return Err(Error::invalid_encoding("expected request packet".into()));
    }

    let mut reader = PayloadReader::new(packet.payload);
    let id = reader.read_u32()?;
    let operation = reader.read_u32()?;

    Ok(Request { id, operation, arguments: &packet.payload[PREFIX_LEN..] })
}

pub fn decode_reply<'a>(packet: PacketRef<'a>) -> Result<Reply<'a>, Error> {
    if packet.kind != KIND_REPLY {
        return Err(Error::invalid_encoding("expected a reply frame".into()));
    };

    let mut reader = PayloadReader::new(packet.payload);
    let id = reader.read_u32()?;
    let status = reader.read_u32()?;
    let bytes = &packet.payload[PREFIX_LEN..];
    let body = match NonZeroU32::new(status) {
        None => ReplyBody::Success(bytes),
        Some(code) => {
            let message = str::from_utf8(bytes).map_err(|_| Error::invalid_encoding("reply error text is not UTF-8".into()))?;
            ReplyBody::Failure { code, message }
        },
    };

    Ok(Reply { id, body })
}

pub fn write_request<W: Write + ?Sized>(sink: &W, request: Request<'_>) -> Result<(), W::Error>
where
    W::Error: From<Error> + From<vespertine_io::IoError>,
{
    write_packet(sink, PacketRef::new(KIND_REQUEST, &encode_request(request)?))
}

pub fn write_reply<W: Write + ?Sized>(sink: &W, reply: Reply<'_>) -> Result<(), W::Error>
where
    W::Error: From<Error> + From<vespertine_io::IoError>,
{
    write_packet(sink, PacketRef::new(KIND_REPLY, &encode_reply(reply)?))
}
