use alloc::vec::Vec;

use crate::Error;
use crate::packet::record::{
    Field,
    FieldType,
    RECORD_LIMIT,
    decode_field,
    encode_field,
    read_field_type,
    write_field_type,
};
use crate::payload::PayloadReader;

fn invalid(message: &str) -> Error { Error::invalid_encoding(message.into()) }

pub fn encode_list(ty: FieldType, value: &Field<'_>) -> Result<Vec<u8>, Error> {
    if ty.element().is_none() {
        return Err(invalid("expected a list type"));
    }

    let mut bytes = Vec::new();
    write_field_type(&mut bytes, ty)?;
    encode_field(&mut bytes, ty, value)?;
    Ok(bytes)
}

pub fn decode_list(bytes: &[u8]) -> Result<Field<'_>, Error> {
    if bytes.len() > RECORD_LIMIT {
        return Err(invalid("list value too large"));
    }

    let mut reader = PayloadReader::new(bytes);
    let ty = read_field_type(&mut reader)?;
    if ty.element().is_none() {
        return Err(invalid("expected a list value"));
    }

    let mut remaining_items = (bytes.len() - reader.offset) / 4;
    let value = decode_field(&mut reader, ty, &mut remaining_items)?;
    reader.finish()?;
    Ok(value)
}
