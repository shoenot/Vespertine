#![no_main]
#![no_std]

extern crate alloc;

use vstd::packet::{format_field, format_record, format_record_field};

use alloc::format;
use alloc::string::{
    String,
    ToString,
};
use vstd::typed::{UserValue, decode_user_value, format_user};
use core::fmt::Write as _;

use vcli::args::{
    Command,
    Opt,
};
use vespertine_abi::packet::{
    KIND_ERROR,
    KIND_TYPE_DESCRIPTION,
    KIND_VALUE,
    MAX_FRAME_BODY, TYPE_USER,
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
                    let display = format_record(&schema, &packet.payload, matches.positionals())
                        .map_err(|error| Error::from(error).context("details"))?;
                    packet.display = Some(display);
                } else if matches.positionals().is_empty() && packet.payload.starts_with(&TYPE_USER.to_le_bytes()) {
                    let user = decode_user_value(&packet.payload)?;
                    packet.display = Some(format_user(&user));
                }
            },
            _ => {},
        }

        out.send(packet.as_ref())?;
    }

    Ok(())
}

