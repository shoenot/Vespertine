pub mod datetime;
pub mod filesize;
pub mod int;
pub mod list;
pub mod string;
pub mod user;
pub mod enumtype;

use crate::{Error, payload::PayloadReader};
use alloc::{format, string::String, vec::Vec};

pub trait LeafType: Sized {
    const ID: u32;
    const MIN_LEN: usize;

    fn encode_body(&self, out: &mut Vec<u8>) -> Result<(), Error>;
    fn decode_body(reader: &mut PayloadReader<'_>) -> Result<Self, Error>;
    fn format(&self, out: &mut String);
}

pub(crate) fn decode_value<T: LeafType>(bytes: &[u8]) -> Result<T, Error> {
    let mut reader = PayloadReader::new(bytes);
    let id = reader.read_u32()?;
    if id != T::ID {
        return Err(Error::invalid_encoding(format!("expected value type {}, got {id}", T::ID)))
    }
    let value = T::decode_body(&mut reader)?;
    reader.finish()?;
    Ok(value)
}
