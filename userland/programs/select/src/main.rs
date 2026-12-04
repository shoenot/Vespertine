#![no_main]
#![no_std]

extern crate alloc;

use alloc::string::ToString;
use alloc::format;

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
    SchemaTable,
    decode_fields, encode_field_value,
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

const HELP: &str = "usage: select <index> | select --field(-f) <field name>";
const PACKET_LIMIT: usize = 8 * 1024 * 1024;
const OPTIONS: &[Opt] = &[
    Opt::flag("help", Some('h'), Some("help")),
    Opt::value("field", Some('f'), Some("field")),
];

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
    let matches = Command::new("select").options(OPTIONS).parse(argv.get(1..).unwrap_or_default()).map_err(Error::from)?;

    if matches.flag("help") {
        return out.emit_text(HELP);
    }


    let mut fields = matches.values("field");
    let field = fields.next();
    if fields.next().is_some() {
        return Err(Error::invalid_argument("select accepts one --field".into()));
    }

    let mut remaining = match (field, matches.positionals()) {
        (Some(name), []) if !name.is_empty() => None,
        (None, [index]) => Some(parse_index(index)?),
        _ => return Err(Error::invalid_argument(HELP.into())),
    };
    let source = Socket::borrow_handle(env::source());
    let mut reader = PacketReader::<{ MAX_FRAME_BODY as usize }>::new(PACKET_LIMIT);
    let mut schemas = SchemaTable::default();

    while let Some(packet) = reader.read_packet(&source)? {
        match packet.kind {
            KIND_VALUE => {
                let schema =
                    schemas.lookup(&packet.payload)?.ok_or_else(|| Error::invalid_argument("select expected a record stream".into()))?;

                if let Some(name) = field {
                    let index = schema.fields.iter()
                        .position(|(key, _)| key == name)
                        .ok_or_else(|| {
                            Error::invalid_argument(format!("select: {} has no field {name:?}", schema.name))
                        })?;

                    let fields = decode_fields(&schema, &packet.payload)?;
                    let value = encode_field_value(schema.fields[index].1, &fields[index])?;
                    out.emit_value(&value, || None)?;
                    continue;
                }
                match remaining {
                    Some(0) => {
                        decode_fields(&schema, &packet.payload)?;
                        out.send(packet.as_ref())?;
                        remaining = None;
                    },
                    Some(count) => remaining = Some(count - 1),
                    None => {},
                }
            },
            KIND_TYPE_DESCRIPTION => {
                schemas.declare(&packet.payload)?;
                if field.is_none() {
                    out.send(packet.as_ref())?;
                }
            },
            KIND_ERROR => return out.send(packet.as_ref()),
            _ => {},
        }
    }

    if remaining.is_some() {
        return Err(Error::invalid_argument("selected index is out of range".into()));
    }

    Ok(())
}

fn parse_index(value: &str) -> Result<usize, Error> {
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(Error::invalid_argument("index must be a non-negative integer".into()));
    }

    value.parse::<usize>().map_err(|_| Error::invalid_argument("index is too large".into()))
}
