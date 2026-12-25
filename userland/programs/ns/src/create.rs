use std::fs::{
    self,
    File,
};
use std::io::{
    self,
    ErrorKind,
};
use std::os::vespertine::prelude::*;
use std::time::SystemTime;

use vcli::args::{
    Command,
    Opt,
};
use vespertine_abi::AccessRights;
use vstd::packet::PacketOutput;
use vstd::prelude::{
    Error,
    Socket,
};

use crate::common::{
    HELP_OPTION,
    failed,
};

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
        fs::create_dir(path).map_err(failed("create directory", path))?;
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
        touch_file(path).map_err(failed("touch", path))?;
    }
    Ok(())
}

fn touch_file(path: &str) -> io::Result<()> {
    match File::create_new(path) {
        Err(error) if error.kind() == ErrorKind::AlreadyExists => {
            File::options().access_rights(AccessRights::MUTATE.bits()).open(path)?.set_modified(SystemTime::now())
        },
        result => result.map(drop),
    }
}
