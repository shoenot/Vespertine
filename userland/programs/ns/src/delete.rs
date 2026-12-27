use std::fs::Dir;
use std::io::{
    self,
    ErrorKind,
};
use std::os::vespertine::prelude::*;
use std::path::Path;

use vcli::args::{
    Command,
    Opt,
};
use vstd::packet::PacketOutput;
use vstd::prelude::{
    Error,
};

use crate::common::*;

pub fn delete(out: &mut PacketOutput, args: &[String]) -> Result<bool, Error> {
    const USAGE: &str = "usage: ns delete [-r|--recursive] <path>...";
    const OPTIONS: &[Opt] = &[RECURSIVE_OPTION, HELP_OPTION];

    let matches = Command::new("delete").options(OPTIONS).parse(args).map_err(Error::from)?;
    if matches.flag("help") {
        out.emit_text(USAGE)?;
        return Ok(true);
    }
    if matches.positionals().is_empty() {
        return Err(Error::invalid_argument(USAGE.into()));
    }

    let cwd = Dir::open_for_traversal(".").map_err(failed("open directory", "."))?;
    let mut success = true;
    for path in matches.positionals().iter().map(Path::new) {
        success &= delete_at(out, &cwd, path, path, matches.flag("recursive"))?;
    }
    Ok(success)
}

fn remove(dir: &Dir, name: &Path) -> io::Result<()> {
    match dir.remove_file(name) {
        // the second is a path ending in '/'
        Err(error) if matches!(error.kind(), ErrorKind::IsADirectory | ErrorKind::NotADirectory) => dir.remove_dir(name),
        result => result,
    }
}

/// deletes what it can and reports the rest, false if anything is left
fn delete_at(out: &mut PacketOutput, dir: &Dir, name: &Path, path: &Path, recursive: bool) -> Result<bool, Error> {
    match remove(dir, name) {
        Ok(()) => return Ok(true),
        Err(error) if error.kind() == ErrorKind::DirectoryNotEmpty => {
            if !recursive {
                report(out, Error::from(error).context(format_args!("cannot remove {path:?} without -r/--recursive")))?;
                return Ok(false);
            }
        },
        Err(error) => {
            report(out, failed("remove", path)(error))?;
            return Ok(false);
        },
    }

    let mut options = std::fs::OpenOptions::new();
    options.read(true).nofollow(true);
    let (child, entries) = match dir.open_dir_with(name, &options).and_then(|child| child.read_dir().map(|entries| (child, entries))) {
        Ok(opened) => opened,
        Err(error) => {
            report(out, failed("list directory", path)(error))?;
            return Ok(false);
        },
    };

    let mut empty = true;
    for entry in entries {
        empty &= match entry {
            Ok(entry) => {
                let name = entry.file_name();
                delete_at(out, &child, name.as_ref(), &path.join(&name), true)?
            },
            Err(error) => {
                report(out, failed("list directory", path)(error))?;
                false
            },
        };
    }
    if !empty {
        return Ok(false);
    }

    if let Err(error) = dir.remove_dir(name) {
        report(out, failed("remove directory", path)(error))?;
        return Ok(false);
    }
    Ok(true)
}
