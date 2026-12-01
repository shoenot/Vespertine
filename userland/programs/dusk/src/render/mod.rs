use alloc::format;
use alloc::string::{
    String,
    ToString,
};
use core::fmt::Write as _;

use vespertine_abi::packet::{
    KIND_ERROR,
    KIND_ITEM,
    KIND_TYPE_DESCRIPTION,
    KIND_VALUE,
    MAX_FRAME_BODY,
    TYPE_DATETIME,
    TYPE_FIRST_RECORD,
    TYPE_LIST,
    TYPE_STRING,
    TYPE_U64,
};
use vstd::packet::{
    PacketReader,
    decode_datetime_value,
    decode_item,
    decode_u64_value,
    record,
};
use vstd::socket::Socket;
use vstd::typed::format_datetime_field;
use vstd::{
    Error,
    Write,
};

const DISPLAY_PACKET_LIMIT: usize = 8 * 1024 * 1024;
const PREVIEW_NODES: usize = 128;
const PREVIEW_TEXT_CHARS: usize = 256;

pub fn render(source: Socket, sink: &impl Write<Error = Error>) -> Result<(), Error> {
    let mut reader = PacketReader::<{ MAX_FRAME_BODY as usize }>::new(DISPLAY_PACKET_LIMIT);
    let mut schemas = record::SchemaTable::default();

    while let Some(packet) = reader.read_packet(&source)? {
        if packet.kind == KIND_TYPE_DESCRIPTION {
            if let Err(error) = schemas.declare(&packet.payload) {
                render_raw(sink, packet.kind, &packet.payload, &error.to_string())?;
            }
            continue;
        }

        if packet.kind == KIND_ERROR {
            match str::from_utf8(&packet.payload) {
                Ok(message) => return Err(Error::application(message.into())),
                Err(_) => {
                    render_raw(sink, packet.kind, &packet.payload, "invalid application error")?;
                    continue;
                },
            }
        }

        if let Some(display) = packet.display.as_deref() {
            write_line(sink, display)?;
            continue;
        }

        let inspected = match packet.kind {
            KIND_VALUE => inspect_value(&packet.payload, &schemas),
            KIND_ITEM => decode_item(packet.as_ref()).map_err(Error::from).and_then(|item| {
                let value = inspect_value(item.value, &schemas)?;
                Ok(format!("item({}) {value}", item.id))
            }),
            _ => {
                render_raw(sink, packet.kind, &packet.payload, "no decoder for packet kind")?;
                continue;
            },
        };

        match inspected {
            Ok(text) => write_line(sink, &text)?,
            Err(error) => render_raw(sink, packet.kind, &packet.payload, &error.to_string())?,
        }
    }
    Ok(())
}

fn render_raw(sink: &impl Write<Error = Error>, kind: u16, payload: &[u8], reason: &str) -> Result<(), Error> {
    const PREVIEW: usize = 64;

    let mut line = format!("packet(kind={kind}, bytes={}, {reason:?}) [", payload.len(),);

    for (i, byte) in payload.iter().take(PREVIEW).enumerate() {
        if i != 0 {
            line.push(' ');
        }
        write!(&mut line, "{byte:02x}").unwrap();
    }
    if payload.len() > PREVIEW {
        line.push_str(" …");
    }
    line.push(']');
    write_line(sink, &line)
}

fn format_field(out: &mut String, field: &record::Field<'_>, remaining: &mut usize) {
    if *remaining == 0 {
        out.push('…');
        return;
    }
    *remaining -= 1;

    match field {
        record::Field::Text(text) => {
            // cut at utf8 boundary, debug formatter quotes the string
            // and leaves out \n and other ctrl chars
            if let Some((end, _)) = text.char_indices().nth(PREVIEW_TEXT_CHARS) {
                write!(out, "{:?}…", &text[..end]).unwrap();
            } else {
                write!(out, "{text:?}").unwrap();
            }
        },
        record::Field::Number(number) => {
            write!(out, "{number}").unwrap();
        },
        record::Field::List(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index != 0 {
                    out.push_str(", ");
                }
                if *remaining == 0 {
                    out.push('…');
                    break;
                }
                format_field(out, item, remaining);
            }
            out.push(']');
        },
        record::Field::DateTime(value) => {
            out.push_str(&vstd::typed::format_datetime_field(*value));
        },
    }
}

fn inspect_value(payload: &[u8], schemas: &record::SchemaTable) -> Result<String, Error> {
    let prefix: [u8; 4] = payload
        .get(..4)
        .and_then(|bytes| bytes.try_into().ok())
        .ok_or_else(|| Error::invalid_encoding("value is missing its type ID".into()))?;
    let tag = u32::from_le_bytes(prefix);

    match tag {
        TYPE_STRING => Ok(record::decode_text(payload, DISPLAY_PACKET_LIMIT)?),
        TYPE_U64 => Ok(decode_u64_value(payload)?.to_string()),
        TYPE_DATETIME => {
            let value = decode_datetime_value(payload)?;
            Ok(format_datetime_field(value))
        },
        TYPE_LIST => {
            let field = record::decode_list(payload)?;
            let mut text = String::new();
            let mut remaining = PREVIEW_NODES;
            format_field(&mut text, &field, &mut remaining);
            Ok(text)
        },
        tag if tag >= TYPE_FIRST_RECORD => {
            let schema = schemas
                .lookup(payload)
                .map_err(|e| Error::invalid_encoding(format!("record type {tag}: {e}")))?
                .ok_or_else(|| Error::invalid_encoding(format!("no schema for record type {tag}")))?;
            let fields = record::decode_fields(&schema, payload)?;

            let mut text = String::new();
            let mut remaining = PREVIEW_NODES;
            writeln!(&mut text, "{:?} {{", schema.name).unwrap();
            for (index, ((name, _), value)) in schema.fields.iter().zip(&fields).enumerate() {
                if remaining == 0 {
                    text.push_str("  …\n");
                    break;
                }
                write!(&mut text, "  {name:?}: ").unwrap();
                format_field(&mut text, value, &mut remaining);
                if index + 1 < fields.len() {
                    text.push(',');
                }
                text.push('\n');
            }
            text.push('}');
            Ok(text)
        },
        _ => Err(Error::invalid_encoding(format!("unknown value type {tag}"))),
    }
}

fn write_line(sink: &impl Write<Error = Error>, text: &str) -> Result<(), Error> {
    sink.write_all(text.as_bytes())?;
    sink.write_all(b"\n")
}
