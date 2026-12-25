use std::fs::{
    self,
    File,
};
use std::io::{
    self,
    ErrorKind,
};
use std::path::{
    Path,
    PathBuf,
};

use vcli::args::{
    Command,
    Opt,
};
use vstd::packet::PacketOutput;
use vstd::prelude::{
    Error,
    Socket,
};

use crate::common::{
    HELP_OPTION,
    failed,
};

pub(crate) enum Transfer {
    Rename,
    Move,
    Copy,
}

pub(crate) fn transfer(out: &mut PacketOutput<Socket>, args: &[String], operation: Transfer) -> Result<bool, Error> {
    const OPTIONS: &[Opt] = &[HELP_OPTION];

    let (command, usage) = match operation {
        Transfer::Rename => ("rename", "usage: ns rename <source> <new-path>"),
        Transfer::Move => ("move", "usage: ns move <source> <destination>"),
        Transfer::Copy => ("copy", "usage: ns copy <file> <destination>"),
    };

    let matches = Command::new(command).options(OPTIONS).parse(args).map_err(Error::from)?;
    if matches.flag("help") {
        out.emit_text(usage)?;
        return Ok(true);
    }

    let [source, destination] = matches.positionals() else {
        return Err(Error::invalid_argument(usage.into()));
    };

    let target = match operation {
        Transfer::Rename => PathBuf::from(destination),
        Transfer::Move | Transfer::Copy => destination_path(source, destination)?,
    };

    match operation {
        Transfer::Copy => copy_file(source, &target)?,
        Transfer::Rename | Transfer::Move => {
            let action = format!("move {source:?} to");
            fs::rename(source, &target).map_err(failed(&action, &target))?;
        },
    }
    Ok(true)
}

/// a directory as the destination means a file of the same name inside it
fn destination_path(source: &str, destination: &str) -> Result<PathBuf, Error> {
    let is_dir = match fs::metadata(destination) {
        Ok(metadata) => metadata.is_dir(),
        Err(error) if error.kind() == ErrorKind::NotFound => false,
        Err(error) => return Err(failed("use destination", destination)(error)),
    };
    if is_dir {
        let name = Path::new(source).file_name().ok_or_else(|| Error::invalid_argument(format!("source {source:?} has no file name")))?;
        return Ok(Path::new(destination).join(name));
    }
    if destination.ends_with('/') {
        return Err(Error::invalid_argument(format!("destination {destination:?} must be a directory")));
    }
    Ok(destination.into())
}

fn copy_file(source: &str, target: &Path) -> Result<(), Error> {
    let mut input = File::open(source).map_err(failed("open", source))?;
    if !input.metadata().map_err(failed("read", source))?.is_file() {
        return Err(Error::unsupported_operation(format!("copy source {source:?} must be a regular file")));
    }

    // never replaces a file, unlike `fs::copy`
    let mut output = File::create_new(target).map_err(failed("create", target))?;
    io::copy(&mut input, &mut output)
        .and_then(|_| output.sync_all())
        .map_err(|error| Error::from(error).context(format_args!("copy to {target:?} failed (it may contain a partial copy)")))
}
