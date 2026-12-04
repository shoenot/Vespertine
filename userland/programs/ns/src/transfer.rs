use vcli::args::{Command, Opt};
use vespertine_abi::ObjectType;
use vstd::fs::{rename, split_parent_name, stat};
use vstd::packet::PacketOutput;
use vstd::prelude::*;

use crate::common::HELP_OPTION;

pub(crate) enum Transfer {
    Rename,
    Move,
    Copy,
}

pub(crate) fn transfer(
    out: &mut PacketOutput<Socket>,
    args: &[String],
    operation: Transfer,
) -> Result<bool, Error> {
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
    let source = Path::new(source);
    let destination = Path::new(destination);

    match operation {
        Transfer::Rename => rename(&source, &destination)?,
        Transfer::Move => {
            let target = destination_path(&source, &destination)?;
            rename(&source, &target.as_path())?;
        },
        Transfer::Copy => {
            let target = destination_path(&source, &destination)?;
            copy_file(&source, &target.as_path())?;
        },
    }

    Ok(true)
}

fn destination_path(source: &Path<'_>, destination: &Path<'_>) -> Result<PathBuf, Error> {
    match stat(destination) {
        Ok(info) if info.object_type == ObjectType::Directory as u32 => {
            let (_, name) = split_parent_name(source).map_err(|error| {
                Error::from(error).context(format_args!("invalid source path {:?}", source.as_str()))
            })?;
            Ok(PathBuf::from(format!("{}/{}", destination.as_str().trim_end_matches('/'), name)))
        },
        Ok(_) if destination.as_str().ends_with('/') => {
            Err(Error::invalid_argument(format!("destination {:?} must be a directory", destination.as_str())))
        },
        Ok(_) => Ok(destination.to_path_buf()),
        Err(error) if error.kind == ErrorKind::NotFound && !destination.as_str().ends_with('/') =>  Ok(destination.to_path_buf()),
        Err(error) => Err(error),
    }
}

fn copy_file(source: &Path<'_>, target: &Path<'_>) -> Result<(), Error> {
    let input = File::open(source)?;
    let source_context = |error: Error| {
        error.context(format_args!("cannot read copy source {:?}", source.as_str()))
    };
    let info = input.stat().map_err(source_context)?;
    if info.object_type != ObjectType::File as u32 || info.mode & 0o170000 != 0o100000 {
        return Err(Error::unsupported_operation(format!("copy source {:?} must be a regular file", source.as_str())));
    }

    let output = File::create(target)?;
    let copy_contents = || -> Result<(), Error> {
        let mut buffer = [0u8; 4096];
        loop {
            let count = input.read(&mut buffer).map_err(source_context)?;
            if count == 0 {
                break;
            }
            output.write_all(&buffer[..count])?;
        }
        output.sync()
    };

    copy_contents().map_err(|error| {
        error.context(format_args!("copy to {:?} failed (destination may contain a partial copy)", target.as_str()))
    })
}
