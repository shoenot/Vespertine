#![no_main]
#![no_std]

extern crate alloc;

use alloc::format;
use alloc::string::{
    String,
    ToString,
};
use core::fmt::Write as _;

use vcli::args::{
    Command,
    Opt,
};
use vespertine_abi::packet::{
    KIND_ERROR,
    KIND_TYPE_DESCRIPTION,
    KIND_VALUE,
    MAX_FRAME_BODY,
};
use vstd::packet::record::{
    Field,
    RecordSchema,
    SchemaTable,
    decode_fields,
};
use vstd::packet::{
    PacketOutput,
    PacketReader,
    PacketRef,
    Presentation,
};
use vstd::socket::Socket;
use vstd::{
    Error,
    env,
};

const HELP: &str = "usage: details [fields...]";
const PACKET_LIMIT: usize = 8 * 1024 * 1024;
const OPTIONS: &[Opt] = &[Opt::flag("help", Some('h'), Some("help"))];

#[vapp::main]
fn main() {
    let sink = Socket::borrow_handle(env::sink());
    let mut out = PacketOutput::new(sink, Presentation::Preserve);

    if let Err(error) = run(&mut out) {
        let message = error.to_string();
        let _ = out.send(PacketRef::new(KIND_ERROR, message.as_bytes()));
        let _ = vsys::sys_close(env::sink());
        vsys::sys_terminate(1);
    }
}

fn run(out: &mut PacketOutput<Socket>) -> Result<(), Error> {
    let argv = env::args();
    let matches = Command::new("details").options(OPTIONS).parse(argv.get(1..).unwrap_or_default()).map_err(Error::from)?;

    if matches.flag("help") {
        return out.emit_text(HELP);
    }

    let source = Socket::borrow_handle(env::source());
    let mut reader = PacketReader::<{ MAX_FRAME_BODY as usize }>::new(PACKET_LIMIT);
    let mut schemas = SchemaTable::default();

    while let Some(mut packet) = reader.read_packet(&source)? {
        match packet.kind {
            KIND_TYPE_DESCRIPTION => schemas.declare(&packet.payload)?,
            KIND_VALUE => {
                if let Some(schema) = schemas.lookup(&packet.payload)? {
                    let fields = decode_fields(&schema, &packet.payload)?;
                    let display = format_record(&schema, &fields, matches.positionals())?;
                    packet.display = Some(display);
                }
            },
            _ => {},
        }

        out.send(packet.as_ref())?;
    }

    Ok(())
}

fn format_record(schema: &RecordSchema, fields: &[Field<'_>], requested: &[&str]) -> Result<String, Error> {
    let mut display = String::new();

    if requested.is_empty() {
        for ((name, _), value) in schema.fields.iter().zip(fields) {
            append_field(&mut display, name, value);
        }
    } else {
        for &name in requested {
            let index = schema
                .fields
                .iter()
                .position(|(field_name, _)| field_name.as_str() == name)
                .ok_or_else(|| Error::invalid_argument(format!("details: {} has no field {name:?}", schema.name,)))?;

            append_field(&mut display, name, &fields[index]);
        }
    }

    Ok(display)
}

fn append_field(out: &mut String, name: &str, value: &Field<'_>) {
    if !out.is_empty() {
        out.push('\n');
    }

    write!(out, "{name:?}: ").unwrap();
    format_field(out, value);
}

fn format_field(out: &mut String, value: &Field<'_>) {
    match value {
        Field::Text(text) => write!(out, "{text:?}").unwrap(),
        Field::Number(number) => write!(out, "{number}").unwrap(),
        Field::List(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index != 0 {
                    out.push_str(", ");
                }
                format_field(out, item);
            }
            out.push(']');
        },
        Field::DateTime(value) => {
            out.push_str(&vstd::typed::format_datetime_field(*value));
        },
    }
}
