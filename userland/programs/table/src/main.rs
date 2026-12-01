#![no_main]
#![no_std]

extern crate alloc;

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{
    String,
    ToString,
};
use alloc::vec::Vec;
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

const HELP: &str = "usage: table [columns...]";
const PACKET_LIMIT: usize = 8 * 1024 * 1024;
const COLUMN_WIDTH: usize = 20;
const OPTIONS: &[Opt] = &[Opt::flag("help", Some('h'), Some("help"))];

struct Layout {
    columns: Vec<usize>,
    pending_header: Option<String>,
}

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
    let matches = Command::new("table").options(OPTIONS).parse(argv.get(1..).unwrap_or_default()).map_err(Error::from)?;

    if matches.flag("help") {
        return out.emit_text(HELP);
    }

    let requested = matches.positionals();
    let source = Socket::borrow_handle(env::source());
    let mut reader = PacketReader::<{ MAX_FRAME_BODY as usize }>::new(PACKET_LIMIT);
    let mut schemas = SchemaTable::default();
    let mut layouts = BTreeMap::new();

    while let Some(mut packet) = reader.read_packet(&source)? {
        match packet.kind {
            KIND_TYPE_DESCRIPTION => schemas.declare(&packet.payload)?,
            KIND_VALUE => {
                if let Some(schema) = schemas.lookup(&packet.payload)? {
                    let fields = decode_fields(&schema, &packet.payload)?;

                    let layout = match layouts.entry(schema.id) {
                        alloc::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
                        alloc::collections::btree_map::Entry::Vacant(entry) => entry.insert(Layout::new(&schema, requested)?),
                    };

                    packet.display = Some(layout.format_row(&fields));
                }
            },
            KIND_ERROR => return out.send(packet.as_ref()),
            _ => {},
        }

        out.send(packet.as_ref())?;
    }

    Ok(())
}

impl Layout {
    fn new(schema: &RecordSchema, requested: &[&str]) -> Result<Self, Error> {
        let columns: Vec<usize> = if requested.is_empty() {
            (0..schema.fields.len()).collect()
        } else {
            requested
                .iter()
                .map(|&name| {
                    schema
                        .fields
                        .iter()
                        .position(|(field_name, _)| field_name.as_str() == name)
                        .ok_or_else(|| Error::invalid_argument(format!("table: {} has no column {name:?}", schema.name,)))
                })
                .collect::<Result<_, _>>()?
        };

        let mut header = String::new();
        for (position, &index) in columns.iter().enumerate() {
            let label = schema.fields[index].0.escape_debug().to_string();
            append_cell(&mut header, &label, position + 1 < columns.len());
        }

        Ok(Self { columns, pending_header: if header.is_empty() { None } else { Some(header) } })
    }

    fn format_row(&mut self, fields: &[Field<'_>]) -> String {
        let mut row = String::new();
        if let Some(header) = self.pending_header.take() {
            row.push_str(&header);
            row.push('\n');
        }

        let mut cell = String::new();
        for (position, &index) in self.columns.iter().enumerate() {
            cell.clear();
            format_field(&mut cell, &fields[index]);
            append_cell(&mut row, &cell, position + 1 < self.columns.len());
        }
        row
    }
}

fn append_cell(out: &mut String, text: &str, followed_by_column: bool) {
    let width = if let Some((end, _)) = text.char_indices().nth(COLUMN_WIDTH - 1) {
        if text[end..].chars().nth(1).is_some() {
            out.push_str(&text[..end]);
            out.push('…');
        } else {
            out.push_str(text);
        }
        COLUMN_WIDTH
    } else {
        out.push_str(text);
        text.chars().count()
    };

    if followed_by_column {
        for _ in width..COLUMN_WIDTH {
            out.push(' ');
        }
        out.push_str("  ");
    }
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
