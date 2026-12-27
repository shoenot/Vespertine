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
};

use crate::common::{
    HELP_OPTION,
    failed,
};
use std::os::vespertine::fs::symlink;

pub fn mkdir(out: &mut PacketOutput, args: &[String]) -> Result<(), Error> {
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

pub fn touch(out: &mut PacketOutput, args: &[String]) -> Result<(), Error> {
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

pub fn link(out: &mut PacketOutput, args: &[String]) -> Result<(), Error> {
    const USAGE: &str = "usage: ns link [--hard] <target> <path>";
    const OPTIONS: &[Opt] = &[HELP_OPTION, Opt::flag("hard", None, Some("hard"))];

    let matches = Command::new("link").options(OPTIONS).parse(args).map_err(Error::from)?;
    if matches.flag("help") {
        return out.emit_text(USAGE);
    }
    let [target, path] = matches.positionals() else {
        return Err(Error::invalid_argument(USAGE.into()));
    };

    let result = if matches.flag("hard") { fs::hard_link(target, path) } else { symlink(target, path) };
    result.map_err(failed("create link", path))
}
