use vcli::args::{
    Command,
    Opt,
};
use vstd::packet::PacketOutput;
use vstd::prelude::*;

use crate::common::HELP_OPTION;

pub fn mkdir(out: &mut PacketOutput<Socket>, args: &[String]) -> Result<(), Error> {
    const USAGE: &str = "usage: ns mkdir [--help] <path>...";
    const OPTIONS: &[Opt] = &[HELP_OPTION];

    let matches = Command::new("mkdir").options(OPTIONS).parse(args).map_err(Error::from)?;
    if matches.flag("help") {
        return out.emit_text(USAGE);
    }
    if matches.positionals().is_empty() {
        return Err(Error::invalid_argument(USAGE.into()));
    }

    for &path in matches.positionals() {
        Dir::create_dir(&Path::new(path))?;
    }
    Ok(())
}

pub fn touch(out: &mut PacketOutput<Socket>, args: &[String]) -> Result<(), Error> {
    const USAGE: &str = "usage: ns touch [--help] <file>...";
    const OPTIONS: &[Opt] = &[HELP_OPTION];

    let matches = Command::new("touch").options(OPTIONS).parse(args).map_err(Error::from)?;
    if matches.flag("help") {
        return out.emit_text(USAGE);
    }
    if matches.positionals().is_empty() {
        return Err(Error::invalid_argument(USAGE.into()));
    }

    for &path in matches.positionals() {
        File::create(&Path::new(path))?;
    }
    Ok(())
}
