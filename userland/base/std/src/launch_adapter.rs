extern crate alloc;
use crate::payload::{write_string, write_u32};
use crate::{Error, payload::PayloadReader, socket::Socket};
use alloc::vec::Vec;
use alloc::string::String;

pub const ENVIRONMENT_REPLY: u32 = 1;
const ENVIRONMENT_ERROR: u32 = 2;
const MAX_ERROR_MESSAGE: usize = 1024;
const MAX_ENTRIES: usize = 32;
const MAX_NAME: usize = 128;
const MAX_VALUE: usize = 1024;
const MAX_REPLY: usize = 4096;

pub fn send_environment(socket: &Socket, entries: &[(String, String)]) -> Result<(), Error> {
    if entries.len() > MAX_ENTRIES {
        return Err(Error::invalid_argument("too many environment entries".into()));
    }

    let mut payload = Vec::new();
    write_u32(&mut payload, entries.len() as u32);
    for (name, value) in entries {
        write_string(&mut payload, name, MAX_NAME, "environment name")?;
        write_string(&mut payload, value, MAX_VALUE, "environment value")?;
        if payload.len() > MAX_REPLY {
            return Err(Error::invalid_argument("environment reply is too large".into()));
        }
    }

    socket.send_frame(ENVIRONMENT_REPLY, &payload)
}

pub fn send_environment_error(socket: &Socket, message: &str) -> Result<(), Error> {
    let message = if message.len() <= MAX_ERROR_MESSAGE {
        message
    } else {
        "launch adapter failed while preparing the environment"
    };

    let mut payload = Vec::new();
    write_string(&mut payload, message, MAX_ERROR_MESSAGE, "launch adapter error")?;
    socket.send_frame(ENVIRONMENT_ERROR, &payload)
}

pub fn read_environment(socket: &Socket) -> Result<Vec<(String, String)>, Error> {
    let frame = socket.recv_frame_timeout(20)?;
    if frame.payload.len() > MAX_REPLY {
        return Err(Error::invalid_argument("launch adapter reply is too large".into()));
    }

    let mut reader = PayloadReader::new(&frame.payload);
    match frame.header.packet_type {
        ENVIRONMENT_REPLY => {},
        ENVIRONMENT_ERROR => {
            let message = reader.read_string(MAX_ERROR_MESSAGE, "launch adapter error")?;
            reader.finish()?;
            return Err(Error::application(message));
        },
        _ => return Err(Error::invalid_argument("unknown launch adapter reply".into())),
    }

    let count = reader.read_u32()?;
    let mut entries = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let name = reader.read_string(MAX_NAME, "environment name")?;
        let value = reader.read_string(MAX_VALUE, "environment value")?;
        entries.push((name, value));
    }
    reader.finish()?;
    Ok(entries)
}
