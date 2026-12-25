use std::fs::File;
use std::io::{
    self,
    Write,
};

use vcli::args::{
    Command,
    Opt,
};
use vstd::prelude::*;

use crate::write_help;

static WRITE_OPTIONS: &[Opt] = &[Opt::flag("help", Some('h'), Some("help")), Opt::value("output-file", Some('o'), Some("output-file"))];

pub fn run(args: &[String]) -> Result<(), Error> {
    let matches = Command::new("write").options(WRITE_OPTIONS).parse(args).map_err(Error::from)?;

    if matches.flag("help") {
        return write_help("usage: stream write -o <file> [text...]");
    }

    let Some(path) = matches.value("output-file") else {
        return Err(Error::invalid_argument("stream write needs a file to write to".into()));
    };

    let mut file = File::create(path).map_err(|error| Error::from(error).context(format_args!("cannot open '{path}'")))?;
    let written = if matches.positional_count() != 0 {
        file.write_all(matches.positionals().join(" ").as_bytes())
    } else {
        io::copy(&mut io::stdin().lock(), &mut file).map(drop)
    };
    written.map_err(|error| Error::from(error).context(format_args!("cannot copy input to '{path}'")))
}
