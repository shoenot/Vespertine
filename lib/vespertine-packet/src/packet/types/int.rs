use alloc::format;

use vespertine_abi::packet::{
    KIND_VALUE,
    TYPE_U64,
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
use crate::payload::PayloadReader;

pub fn encode_u64_value(value: u64) -> [u8; 12] {
    let mut bytes = [0; 12];
    bytes[..4].copy_from_slice(&TYPE_U64.to_le_bytes());
    bytes[4..].copy_from_slice(&value.to_le_bytes());
    bytes
}

pub fn decode_u64_value(bytes: &[u8]) -> Result<u64, Error> {
    let mut reader = PayloadReader::new(bytes);
    let type_id = reader.read_u32()?;
    if type_id != TYPE_U64 {
        return Err(Error::invalid_encoding(format!("expected u64 value type, got {type_id}")));
    };
    let value = reader.read_u64()?;
    reader.finish()?;
    Ok(value)
}

pub fn write_u64_value<W: Write + ?Sized>(sink: &W, value: u64) -> Result<(), W::Error>
where
    W::Error: From<Error> + From<IoError>,
{
    write_packet(sink, PacketRef::new(KIND_VALUE, &encode_u64_value(value)))
}
