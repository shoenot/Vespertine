use alloc::string::String;
use alloc::vec::Vec;

use vespertine_abi::packet::TYPE_STRING;

use crate::Error;
use crate::payload::{
    PayloadReader,
    write_string,
    write_u32,
};

pub fn encode_text(text: &str, limit: usize) -> Result<Vec<u8>, Error> {
    let mut bytes = Vec::new();
    write_u32(&mut bytes, TYPE_STRING);
    write_string(&mut bytes, text, limit, "string value")?;
    Ok(bytes)
}

pub fn decode_text(bytes: &[u8], limit: usize) -> Result<String, Error> {
    let mut reader = PayloadReader::new(bytes);
    if reader.read_u32()? != TYPE_STRING {
        return Err(Error::invalid_encoding("expected string value".into()));
    };
    let text = reader.read_string(limit, "string value")?;
    reader.finish()?;
    Ok(text)
}
