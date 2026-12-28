use alloc::format;
use alloc::string::{
    String,
    ToString,
};
use core::fmt::Write as _;

use vespertine_abi::packet::{
    KIND_ITEM,
    KIND_VALUE,
    TYPE_FIRST_RECORD,
    TYPE_LIST,
    TYPE_STRING,
};

use super::types::list::decode_list;
use super::types::string::decode_text;
use super::types::user::user_display;
use super::{
    PacketRef,
    decode_item,
    record,
};
use crate::Error;
use crate::packet::record::RecordSchema;

/// format the payload of a packet that has no explicit display
pub fn format_packet_value(packet: PacketRef<'_>, schemas: &record::SchemaTable, text_limit: usize) -> Result<String, Error> {
    match packet.kind {
        KIND_VALUE => format_value(packet.payload, schemas, text_limit),
        KIND_ITEM => {
            let item = decode_item(packet)?;
            let value = format_value(item.value, schemas, text_limit)?;
            Ok(format!("item({}) {value}", item.id))
        },
        kind => Err(Error::invalid_encoding(format!("packet kind {kind} has no text representation"))),
    }
}

fn format_value(payload: &[u8], schemas: &record::SchemaTable, text_limit: usize) -> Result<String, Error> {
    let prefix: [u8; 4] = payload
        .get(..4)
        .and_then(|bytes| bytes.try_into().ok())
        .ok_or_else(|| Error::invalid_encoding("value is missing its type ID".into()))?;
    let tag = u32::from_le_bytes(prefix);

    match tag {
        TYPE_STRING => decode_text(payload, text_limit),
        TYPE_LIST => {
            let field = decode_list(payload)?;
            let mut text = String::new();
            format_field(&mut text, &field);
            Ok(text)
        },
        tag if tag >= TYPE_FIRST_RECORD => {
            let schema = schemas.lookup(payload)?.ok_or_else(|| Error::invalid_encoding(format!("no schema for record type {tag}")))?;
            let fields = record::decode_fields(&schema, payload)?;

            let mut text = String::new();
            writeln!(&mut text, "{:?} {{", schema.name).unwrap();

            for (index, ((name, _), field)) in schema.fields.iter().zip(&fields).enumerate() {
                write!(&mut text, "  {name:?}: ").unwrap();
                format_field(&mut text, field);
                if index + 1 < fields.len() {
                    text.push(',');
                }
                text.push('\n');
            }

            text.push('}');
            Ok(text)
        },
        _ => {
            let mut text = String::new();
            match record::decode_field_value(payload)? {
                record::Field::User(user) => text.push_str(&user_display(&user).to_string()),
                field => format_field(&mut text, &field),
            }
            Ok(text)
        },
    }
}

pub fn format_record_field(out: &mut String, name: &str, field: &record::Field<'_>) {
    if !out.is_empty() {
        out.push('\n');
    }

    write!(out, "{}: ", name.escape_debug()).unwrap();
    match field {
        record::Field::Text(text) => out.extend(text.escape_debug()),
        _ => format_field(out, field),
    }
}

pub fn format_field(out: &mut String, field: &record::Field<'_>) {
    match field {
        record::Field::Text(text) => {
            write!(out, "{text:?}").unwrap();
        },
        record::Field::Bytes(data) => {
            write!(out, "<{} bytes>", data.len()).unwrap();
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
                format_field(out, item);
            }
            out.push(']');
        },
        record::Field::Enum(value) => out.extend(value.variant.escape_debug()),
        leaf => leaf.format_leaf(out),
    }
}

pub fn format_record(schema: &RecordSchema, payload: &[u8], requested: &[&str]) -> Result<String, Error> {
    let fields = record::decode_fields(schema, payload)?;
    let mut display = String::new();

    if requested.is_empty() {
        for ((name, _), field) in schema.fields.iter().zip(&fields) {
            format_record_field(&mut display, name, field);
        }
    } else {
        for &name in requested {
            let index = schema
                .fields
                .iter()
                .position(|(key, _)| key == name)
                .ok_or_else(|| Error::invalid_argument(format!("{} has no field {name:?}", schema.name)))?;
            format_record_field(&mut display, name, &fields[index]);
        }
    }

    Ok(display)
}
