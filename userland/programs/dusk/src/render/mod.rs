use alloc::format;
use alloc::string::{String, ToString};
use vstd::packet::{format_record, format_record_field};
use vstd::packet::record::decode_fields;
use core::fmt::Write as _;

use vespertine_abi::packet::{
    KIND_BYTES, KIND_ERROR, KIND_TYPE_DESCRIPTION, KIND_VALUE, MAX_FRAME_BODY
};
use vstd::packet::{PacketReader, format_packet_value, record::SchemaTable};
use vstd::socket::Socket;
use vstd::{Error, Write};

const DISPLAY_PACKET_LIMIT: usize = 8 * 1024 * 1024;

pub fn render(source: Socket, sink: &impl Write<Error = Error>) -> Result<(), Error> {
    let mut reader = PacketReader::<{ MAX_FRAME_BODY as usize }>::new(DISPLAY_PACKET_LIMIT);
    let mut schemas = SchemaTable::default();

    while let Some(packet) = reader.read_packet(&source)? {
        match packet.kind {
            KIND_BYTES => sink.write_all(&packet.payload)?,
            KIND_TYPE_DESCRIPTION => {
                if let Err(error) = schemas.declare(&packet.payload) {
                    write_raw(sink, packet.kind, &packet.payload, &error.to_string())?;
                }
            },
            KIND_ERROR => {
                match str::from_utf8(&packet.payload) {
                    Ok(message) => return Err(Error::application(message.into())),
                    Err(_) => {
                        write_raw(sink, packet.kind, &packet.payload, "invalid application error")?;
                    },
                }
            },
            _ => {
                if let Some(display) = packet.display.as_deref() {
                    write_line(sink, display)?;
                    continue;
                }

                if packet.kind == KIND_VALUE && let Ok(Some(schema)) = schemas.lookup(&packet.payload) {
                    let text = format_record(&schema, &packet.payload, &[])?;
                    write_line(sink, &text)?;
                    continue;
                }

                match format_packet_value(packet.as_ref(), &schemas, DISPLAY_PACKET_LIMIT) {
                    Ok(text) => write_line(sink, &text)?,
                    Err(error) => {
                        write_raw(sink, packet.kind, &packet.payload, &error.to_string())?;
                    },
                }
            },
        }
    }

    Ok(())
}

pub fn render_report(name: &str, source: Socket, sink: &impl Write<Error = Error>) -> Result<(), Error> {
    let mut reader = PacketReader::<{ MAX_FRAME_BODY as usize }>::new(DISPLAY_PACKET_LIMIT);
    while let Some(packet) = reader.read_packet(&source)? {
        match packet.kind {
            KIND_ERROR => write_line(sink, &format!("{name}: {}", String::from_utf8_lossy(&packet.payload)))?,
            _ => sink.write_all(&packet.payload)?,
        }
    }
    Ok(())
}

fn write_raw(sink: &impl Write<Error = Error>, kind: u16, payload: &[u8], reason: &str) -> Result<(), Error> {
    write_line(sink, &format!("packet(kind={kind}, bytes={}, {reason:?})", payload.len()))?;

    let mut line = String::new();
    for chunk in payload.chunks(16) {
        line.clear();
        for (index, byte) in chunk.iter().enumerate() {
            if index != 0 {
                line.push(' ');
            }
            write!(&mut line, "{byte:02x}").unwrap();
        }
        write_line(sink, &line)?;
    }

    Ok(())
}

fn write_line(sink: &impl Write<Error = Error>, text: &str) -> Result<(), Error> {
    sink.write_all(text.as_bytes())?;
    sink.write_all(b"\n")
}
