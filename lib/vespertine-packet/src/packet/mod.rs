mod client;
mod display;
mod kinds;
mod pipeline;
mod reader;
mod rpc;
mod transport;
pub mod types;
mod writer;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

pub use client::*;
pub use display::*;
pub use kinds::item::*;
pub use kinds::record;
pub use pipeline::*;
pub use reader::*;
pub use rpc::*;
pub use types::datetime::{
    decode_datetime_value,
    encode_datetime_value,
};
pub use types::int::{
    decode_u64_value,
    encode_u64_value,
    write_u64_value,
};
use vespertine_abi::packet::HeaderError;
pub use vespertine_abi::packet::MAX_PIPE_PACKET_CONTENT;
pub use writer::*;

use crate::Error;

pub struct Packet {
    pub kind: u16,
    pub display: Option<String>,
    pub payload: Vec<u8>,
}

#[derive(Clone, Copy)]
pub struct PacketRef<'a> {
    pub kind: u16,
    pub display: Option<&'a str>,
    pub payload: &'a [u8],
}

impl<'a> PacketRef<'a> {
    pub fn new(kind: u16, payload: &'a [u8]) -> Self { Self { kind, display: None, payload } }
}

impl Packet {
    pub fn as_ref(&self) -> PacketRef<'_> { PacketRef { kind: self.kind, display: self.display.as_deref(), payload: &self.payload } }
}

fn header_error(error: HeaderError) -> Error { Error::invalid_encoding(format!("invalid packet header: {error:?}")) }
