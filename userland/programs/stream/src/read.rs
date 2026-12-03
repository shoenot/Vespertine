use vcli::args::{
    Command,
    Opt,
};
use alloc::format;
use vespertine_abi::packet::TYPE_FIRST_RECORD;
use vstd::packet::record::{Field, NUMBER, TEXT};
use vstd::packet::RecordRows;
use vstd::packet::{PacketOutput, RecordDescriptor};
use vstd::prelude::*;

use crate::{
    Input,
    input_from_path, write_help,
};

static READ_OPTIONS: &[Opt] = &[
    Opt::flag("number", Some('n'), Some("number")),
    Opt::flag("squeeze-blank", Some('s'), Some("squeeze-blank")),
    Opt::flag("help", Some('h'), Some("help")),
];

static TRUNCATED_READ_OPTIONS: &[Opt] = &[
    Opt::value("lines", Some('n'), Some("num-lines")),
    Opt::flag("number", Some('N'), Some("number")),
    Opt::flag("help", Some('h'), Some("help")),
];

enum LineOutput<'a> {
    Plain(&'a mut PacketOutput<Socket>),
    Numbered(RecordRows<'a, Socket>),
}

const LINE_RECORD: RecordDescriptor = RecordDescriptor {
    id: TYPE_FIRST_RECORD,
    name: "vespertine.stream.Line",
    version: 1,
    fields: &[("number", NUMBER), ("line", TEXT)],
};

impl<'a> LineOutput<'a> {
    fn new(out: &'a mut PacketOutput<Socket>, numbered: bool) -> Result<Self, Error> {
        if numbered {
            Ok(Self::Numbered(out.records(LINE_RECORD)?))
        } else {
            Ok(Self::Plain(out))
        }
    }

    fn line(&mut self, number: usize, input: &Input<'_>, source_line: usize, bytes: &[u8]) -> Result<(), Error> {
        let text = str::from_utf8(bytes).map_err(|_| {
            Error::invalid_encoding(format!("'{}' contains invalid UTF-8 on line {source_line}", input.name()))
        })?;

        match self {
            Self::Plain(out) => out.emit_text(text),
            Self::Numbered(out) => out.row(
                &[Field::Number(number as u64), Field::Text(text)], 
                || Some(format!("{number} {text}"))
            ),
        }
    }
}

pub fn run(args: &[String]) -> Result<(), Error> {
    const USAGE: &str = concat!(
        "usage: stream read [flags] [file | -]\n",
        "  -n, --number         Print line numbers\n",
        "  -s, --squeeze-blank  Squeeze consecutive blank lines\n",
        "  -h, --help           Show this help\n",
    );

    let matches = Command::new("read").options(READ_OPTIONS).parse(args).map_err(Error::from)?;

    if matches.flag("help") {
        write_help(USAGE.trim_end());
    }

    if matches.positional_count() > 1 {
        return Err(Error::invalid_argument(USAGE.trim_end().into()));
    }

    let input = input_from_path(matches.positional(0))?;
    copy_lines(&input, matches.flag("number"), matches.flag("squeeze-blank"))
}

pub fn head(args: &[String]) -> Result<(), Error> {
    const USAGE: &str = concat!(
        "usage: stream head [flags] [file | -]\n",
        "  -n, --num-lines N  Print the first N lines\n",
        "  -N, --number      Print line numbers\n",
        "  -h, --help           Show this help\n",
    );

    let matches = Command::new("head").options(TRUNCATED_READ_OPTIONS).parse(args).map_err(Error::from)?;

    if matches.flag("help") {
        write_help(USAGE.trim_end());
    }

    if matches.positional_count() > 1 {
        return Err(Error::invalid_argument(USAGE.trim_end().into()));
    }

    let input = input_from_path(matches.positional(0))?;
    copy_head(&input, matches.value("lines"), matches.flag("number"))
}

pub fn tail(args: &[String]) -> Result<(), Error> {
    const USAGE: &str = concat!(
        "usage: stream tail [flags] [file | -]\n",
        "  -n, --num-lines N  Print the last N lines\n",
        "  -N, --number      Print line numbers\n",
        "  -h, --help           Show this help\n",
    );

    let matches = Command::new("tail").options(TRUNCATED_READ_OPTIONS).parse(args).map_err(Error::from)?;

    if matches.flag("help") {
        write_help(USAGE.trim_end());
    }

    if matches.positional_count() > 1 {
        return Err(Error::invalid_argument(USAGE.trim_end().into()));
    }

    let input = input_from_path(matches.positional(0))?;
    copy_tail(&input, matches.value("lines"), matches.flag("number"))
}

fn parse_line_limit(raw: Option<&str>) -> Result<usize, Error> {
    match raw {
        Some(nstr) => nstr.parse::<usize>().map_err(|_| Error::invalid_argument("-n argument must be a number".into())),
        None => Ok(10),
    }
}

fn trim_cr(line: &mut Vec<u8>) {
    if line.ends_with(b"\r") {
        line.pop();
    }
}

fn copy_lines(input: &Input<'_>, numbered: bool, squeeze: bool) -> Result<(), Error> {
    let mut sink = PacketOutput::stdout();
    let mut out = LineOutput::new(&mut sink, numbered)?;
    let mut buf = [0u8; 4096];
    let mut line = Vec::new();
    let mut line_no = 1usize;
    let mut source_line = 1usize;
    let mut last_blank = false;

    loop {
        let n = input.read(&mut buf)?;
        if n == 0 {
            break;
        }

        for &b in &buf[..n] {
            if b == b'\n' {
                if line.ends_with(b"\r") {
                    line.pop();
                }

                let blank = line.is_empty();
                if !(squeeze && blank && last_blank) {
                    out.line(line_no, input, source_line, &line)?;
                    line_no += 1;
                }

                source_line += 1;
                last_blank = blank;
                line.clear();
            } else {
                line.push(b);
            }
        }
    }

    if !line.is_empty() {
        out.line(line_no, input, source_line, &line)?;
    }

    Ok(())
}

fn copy_head(input: &Input<'_>, num_lines: Option<&str>, numbered: bool) -> Result<(), Error> {
    let limit = parse_line_limit(num_lines)?;
    let mut sink = PacketOutput::stdout();
    let mut out = LineOutput::new(&mut sink, numbered)?;

    if limit == 0 {
        return Ok(())
    }

    let mut buf = [0u8; 4096];
    let mut line = Vec::new();
    let mut line_no = 1usize;
    let mut emitted = 0usize;

    while emitted < limit {
        let n = input.read(&mut buf)?;
        if n == 0 {
            break;
        }

        for &b in &buf[..n] {
            if b == b'\n' {
                trim_cr(&mut line);
                out.line(line_no, input, line_no, &line)?;

                line.clear();
                line_no += 1;
                emitted += 1;

                if emitted >= limit {
                    return Ok(())
                }
            } else {
                line.push(b);
            }
        }
    }

    if emitted < limit && !line.is_empty() {
        trim_cr(&mut line);
        out.line(line_no, input, line_no, &line)?;
    }

    Ok(())
}

fn copy_tail(input: &Input<'_>, num_lines: Option<&str>, numbered: bool) -> Result<(), Error> {
    let limit = parse_line_limit(num_lines)?;
    let mut sink = PacketOutput::stdout();
    let mut out = LineOutput::new(&mut sink, numbered)?;

    if limit == 0 {
        return Ok(())
    }

    let mut buf = [0u8; 4096];
    let mut line = Vec::new();
    let mut lines: Vec<(usize, Vec<u8>)> = Vec::new();
    let mut line_no = 1usize;

    loop {
        let n = input.read(&mut buf)?;
        if n == 0 {
            break;
        }

        for &b in &buf[..n] {
            if b == b'\n' {
                trim_cr(&mut line);
                lines.push((line_no, core::mem::take(&mut line)));
                line_no += 1;
            } else {
                line.push(b);
            }
        }
    }

    if !line.is_empty() {
        trim_cr(&mut line);
        lines.push((line_no, line));
    }

    let start = lines.len().saturating_sub(limit);

    for (number, line) in &lines[start..] {
        out.line(*number, input, *number, line)?;
    }

    Ok(())
}
