extern crate alloc;

use alloc::vec::Vec;

use vespertine_abi::packet::{
    KIND_ITEM,
    MAX_SERVICE_PAYLOAD,
};

use crate::Error;
use crate::io::{
    IoError,
    Write,
};
use crate::packet::{
    PacketRef,
    write_packet,
};
use crate::payload::{
    PayloadReader,
    write_u32,
};

const ITEM_PREFIX_LEN: usize = 4;
const VALUE_TYPE_LEN: usize = 4;

pub struct Item<'a> {
    pub id: u32,
    pub value: &'a [u8],
}

pub fn encode_item(id: u32, value: &[u8]) -> Result<Vec<u8>, Error> {
    if value.len() < VALUE_TYPE_LEN {
        return Err(Error::invalid_argument("stream item has no value type".into()));
    }
    if value.len() > MAX_SERVICE_PAYLOAD as usize - ITEM_PREFIX_LEN {
        return Err(Error::invalid_argument("stream item exceeds packet limit".into()));
    }

    let mut payload = Vec::with_capacity(ITEM_PREFIX_LEN + value.len());
    write_u32(&mut payload, id);
    payload.extend_from_slice(value);
    Ok(payload)
}

pub fn write_item<W: Write + ?Sized>(sink: &W, id: u32, value: &[u8]) -> Result<(), W::Error>
where
    W::Error: From<Error> + From<IoError>,
{
    let payload = encode_item(id, value)?;
    write_packet(sink, PacketRef::new(KIND_ITEM, &payload))
}

pub fn decode_item<'a>(packet: PacketRef<'a>) -> Result<Item<'a>, Error> {
    if packet.kind != KIND_ITEM {
        return Err(Error::invalid_encoding("expected a stream item".into()));
    }

    let mut reader = PayloadReader::new(packet.payload);
    let id = reader.read_u32()?;
    let value = &packet.payload[ITEM_PREFIX_LEN..];
    if value.len() < VALUE_TYPE_LEN {
        return Err(Error::invalid_encoding("stream item has no value type".into()));
    }

    Ok(Item { id, value })
}
