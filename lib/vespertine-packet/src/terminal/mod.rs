use vespertine_abi::app::termios::{
    Termios,
    WinSize,
};
use vespertine_abi::packet::{
    KIND_REQUEST,
    START_PREFIX_LEN,
};
use vespertine_io::{
    IoError,
    Read,
};

use crate::Error;
use crate::packet::{
    PacketReader,
    PacketRef,
    ReplyBody,
    Request,
    decode_reply,
    encode_request,
};
use crate::payload::PayloadReader;

pub const GET_TERMIOS: u32 = 1;
pub const SET_TERMIOS: u32 = 2;
pub const GET_WINSIZE: u32 = 3;
pub const GET_CURSOR: u32 = 4;
pub const CLEAR: u32 = 5;

const TERMIOS_LEN: usize = 57;
const CONTROL_LIMIT: usize = 8 + TERMIOS_LEN;
pub type ControlReader = PacketReader<{ START_PREFIX_LEN + CONTROL_LIMIT }>;

pub fn control_reader() -> ControlReader { ControlReader::new(CONTROL_LIMIT) }

pub fn encode_termios(term: &Termios) -> [u8; TERMIOS_LEN] {
    let mut bytes = [0; TERMIOS_LEN];
    bytes[0..4].copy_from_slice(&term.c_iflag.to_le_bytes());
    bytes[4..8].copy_from_slice(&term.c_oflag.to_le_bytes());
    bytes[8..12].copy_from_slice(&term.c_cflag.to_le_bytes());
    bytes[12..16].copy_from_slice(&term.c_lflag.to_le_bytes());
    bytes[16] = term.c_line;
    bytes[17..49].copy_from_slice(&term.c_cc);
    bytes[49..53].copy_from_slice(&term.c_ispeed.to_le_bytes());
    bytes[53..57].copy_from_slice(&term.c_ospeed.to_le_bytes());
    bytes
}

pub fn decode_termios(bytes: &[u8]) -> Result<Termios, Error> {
    let mut reader = PayloadReader::new(bytes);
    let c_iflag = reader.read_u32()?;
    let c_oflag = reader.read_u32()?;
    let c_cflag = reader.read_u32()?;
    let c_lflag = reader.read_u32()?;
    let c_line = reader.read_u8()?;
    let mut c_cc = [0; 32];
    c_cc.copy_from_slice(reader.take(32)?);
    let c_ispeed = reader.read_u32()?;
    let c_ospeed = reader.read_u32()?;
    reader.finish()?;
    Ok(Termios { c_iflag, c_oflag, c_cflag, c_lflag, c_line, c_cc, c_ispeed, c_ospeed })
}

pub fn decode_winsize(bytes: &[u8]) -> Result<WinSize, Error> {
    let mut reader = PayloadReader::new(bytes);
    let size =
        WinSize { ws_row: reader.read_u16()?, ws_col: reader.read_u16()?, ws_xpixel: reader.read_u16()?, ws_ypixel: reader.read_u16()? };
    reader.finish()?;
    Ok(size)
}

pub fn decode_cursor(bytes: &[u8]) -> Result<(usize, usize), Error> {
    let mut reader = PayloadReader::new(bytes);
    let row = reader.read_u32()? as usize;
    let col = reader.read_u32()? as usize;
    reader.finish()?;
    Ok((row, col))
}

pub fn decode_ack(bytes: &[u8]) -> Result<(), Error> { PayloadReader::new(bytes).finish() }

// hold the client lock across this whole call, zero = failed session
pub fn exchange<R, T>(
    replies: &R,
    next_id: &mut u32,
    publish: impl FnOnce(PacketRef<'_>) -> Result<(), R::Error>,
    operation: u32,
    arguments: &[u8],
    decode: impl FnOnce(&[u8]) -> Result<T, Error>,
) -> Result<T, R::Error>
where
    R: Read,
    R::Error: From<Error> + From<IoError>,
{
    let id = *next_id;
    if id == 0 {
        return Err(Error::invalid_encoding("terminal control session failed".into()).into());
    }

    let payload = encode_request(Request { id, operation, arguments })?;
    *next_id = 0;
    publish(PacketRef::new(KIND_REQUEST, &payload))?;

    let packet = control_reader().read_packet(replies)?.ok_or_else(|| Error::invalid_encoding("terminal closed the reply pipe".into()))?;
    let reply = decode_reply(packet.as_ref())?;
    if reply.id != id || packet.display.is_some() {
        return Err(Error::invalid_encoding("unexpected terminal control reply".into()).into());
    }

    *next_id = id.wrapping_add(1).max(1);
    match reply.body {
        ReplyBody::Success(bytes) => Ok(decode(bytes)?),
        ReplyBody::Failure { message, .. } => Err(Error::invalid_argument(message.into()).into()),
    }
}
