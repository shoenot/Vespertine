extern crate alloc;

use alloc::format;

use vespertine_abi::packet::{
    KIND_VALUE,
    TYPE_DATETIME,
    TYPE_U64,
};
use vespertine_abi::typed::DateTimeValue;

use crate::packet::{
    PacketRef,
    write_packet,
};
use crate::payload::PayloadReader;
use crate::{
    Error,
    Write,
};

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
    W::Error: From<Error> + From<vespertine_io::IoError>,
{
    write_packet(sink, PacketRef::new(KIND_VALUE, &encode_u64_value(value)))
}

pub fn encode_datetime_value(value: DateTimeValue) -> [u8; 28] {
    let mut bytes = [0; 28];

    bytes[0..4].copy_from_slice(&TYPE_DATETIME.to_le_bytes());
    bytes[4..12].copy_from_slice(&value.unix_seconds.to_le_bytes());
    bytes[12..16].copy_from_slice(&value.nanos.to_le_bytes());
    bytes[16..20].copy_from_slice(&value.offset_minutes.to_le_bytes());
    bytes[20..24].copy_from_slice(&value.flags.to_le_bytes());
    bytes[24..26].copy_from_slice(&value.calendar.to_le_bytes());
    // 26 to 28 reserved and 0

    bytes
}

pub fn decode_datetime_value(bytes: &[u8]) -> Result<DateTimeValue, Error> {
    let mut reader = PayloadReader::new(bytes);
    let type_id = reader.read_u32()?;
    if type_id != TYPE_DATETIME {
        return Err(Error::invalid_encoding(format!("expected datetime value, got type {type_id}")));
    }

    let value = decode_datetime_body(&mut reader)?;
    reader.finish()?;
    Ok(value)
}

pub fn decode_datetime_body(reader: &mut PayloadReader<'_>) -> Result<DateTimeValue, Error> {
    let value = DateTimeValue {
        unix_seconds: reader.read_u64()? as i64,
        nanos: reader.read_u32()?,
        offset_minutes: reader.read_u32()? as i32,
        flags: reader.read_u32()?,
        calendar: reader.read_u16()?,
        reserved: reader.read_u16()?,
    };

    if value.nanos >= 1_000_000_000 {
        return Err(Error::invalid_encoding("invalid datetime nanoseconds".into()));
    }
    if value.reserved != 0 {
        return Err(Error::invalid_encoding("nonzero reserved datetime field".into()));
    }

    Ok(value)
}
