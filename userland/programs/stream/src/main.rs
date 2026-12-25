use std::fs::File;
use std::io::{
    self,
    BufRead,
    BufReader,
};

use vstd::packet::PacketOutput;
use vstd::prelude::*;
mod echo;
mod read;
mod write;

pub struct Input<'a> {
    name: &'a str,
    reader: Box<dyn BufRead>,
}

impl<'a> Input<'a> {
    pub fn open(path: Option<&'a str>) -> Result<Self, Error> {
        let Some(path) = path.filter(|path| *path != "-") else {
            return Ok(Self { name: "standard input", reader: Box::new(io::stdin().lock()) });
        };
        let file = File::open(path).map_err(|error| Error::from(error).context(format_args!("cannot open '{path}'")))?;
        Ok(Self { name: path, reader: Box::new(BufReader::new(file)) })
    }

    pub fn next_line(&mut self, line: &mut Vec<u8>) -> Result<bool, Error> {
        line.clear();
        let read = self.reader.read_until(b'\n', line);
        if read.map_err(|error| Error::from(error).context(format_args!("cannot read '{}'", self.name)))? == 0 {
            return Ok(false);
        }
        if line.ends_with(b"\n") {
            line.pop();
        }
        if line.ends_with(b"\r") {
            line.pop();
        }
        Ok(true)
    }
}

fn write_help(text: &str) -> Result<(), Error> { PacketOutput::stdout().emit_text(text) }

fn main() -> std::process::ExitCode { vstd::proc::finish(run()) }

fn run() -> Result<(), Error> {
    let args: Vec<String> = std::env::args().skip(1).collect();

    let Some(command) = args.first() else {
        return Err(Error::invalid_argument("stream needs a command".into()));
    };

    let command_args = &args[1..];

    match command.as_str() {
        "echo" => echo::run(command_args)?,
        "read" => read::run(command_args)?,
        "head" => read::head(command_args)?,
        "tail" => read::tail(command_args)?,
        "write" => write::run(command_args)?,
        _ => Err(Error::invalid_argument("not a valid `stream` command".into()))?,
    }

    Ok(())
}
