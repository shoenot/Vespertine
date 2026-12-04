use vcli::args::{
    Command,
    Opt,
};
use vstd::fs::{
   ReadDir, remove, resolve_from, split_parent_name, 
};
use vstd::packet::PacketOutput;
use vstd::prelude::*;
use crate::common::*;

const HELP_OPTION: Opt = Opt::flag("help", Some('h'), Some("help"));

pub fn delete(out: &mut PacketOutput<Socket>, args: &[String]) -> Result<bool, Error> {
    const USAGE: &str = "usage: ns delete [-r|--recursive] <path>...";
    const OPTIONS: &[Opt] = &[Opt::flag("recursive", Some('r'), Some("recursive")), HELP_OPTION];

    let matches = Command::new("delete").options(OPTIONS).parse(args).map_err(Error::from)?;
    if matches.flag("help") {
        out.emit_text(USAGE)?;
        return Ok(true);
    }
    if matches.positionals().is_empty() {
        return Err(Error::invalid_argument(USAGE.into()));
    }

    let recursive = matches.flag("recursive");
    let mut success = true;
    for &path in matches.positionals() {
        match start_delete(&Path::new(path), recursive) {
            Ok(None) => {},
            Ok(Some((parent, root))) => {
                success &= delete_tree(out, &parent, root)?;
            },
            Err(error) => {
                report_delete_error(out, error)?;
                success = false;
            },
        }
    }
    Ok(success)
}

fn report_delete_error(out: &mut PacketOutput<Socket>, error: Error) -> Result<(), Error> {
    out.emit_text(&format!("ns: {error}"))
}

struct DeleteFrame {
    scan: DirectoryScan,
    name: String,
    failed: bool,
}

fn open_delete_frame(parent: &Dir, name: &str, path: &str) -> Result<DeleteFrame, Error> {
    let rights = AccessRights::REMOVE | AccessRights::LIST | AccessRights::TRAVERSE;
    let dir = resolve_from(&Path::new(name), env::root(), parent.handle(), rights)
        .map(Dir::from_handle)
        .map_err(|error| error.context(format_args!("cannot open directory {path:?}")))?;

    Ok(DeleteFrame {
        scan: DirectoryScan::open(dir, path)?,
        name: name.into(),
        failed: false,
    })
}

fn start_delete(path: &Path<'_>, recursive: bool) -> Result<Option<(Dir, DeleteFrame)>, Error> {
    if !recursive {
        return remove(path).map(|()| None).map_err(|mut error| {
            if error.kind == ErrorKind::DirectoryNotEmpty {
                error.message.push_str(" (use -r/--recursive to remove its contents)");
            }
            error
        });
    }

    let raw = path.as_str();
    let (parent_path, name) = split_parent_name(path).map_err(|error| {
        let reason = error.to_string();
        Error::from(error).context(format_args!("cannot remove {raw:?} ({reason})"))
    })?;

    let rights = AccessRights::REMOVE | AccessRights::TRAVERSE;
    let parent = match Dir::open_with_rights(&parent_path.as_path(), rights) {
        Ok(parent) => parent,
        Err(error) if error.kind == ErrorKind::AccessDenied => {
            // a file or empty directory only needs REMOVE on the parent
            return match remove(path) {
                Err(remove_error) if remove_error.kind == ErrorKind::DirectoryNotEmpty => {
                    Err(error.context(format_args!("cannot recursively remove {raw:?}")))
                },
                result => result.map(|()| None),
            };
        },
        Err(error) => return Err(error.context(format_args!("cannot remove {raw:?}"))),
    };

    match parent.remove_child(name) {
        Ok(()) => Ok(None),
        Err(error) if error.kind == ErrorKind::DirectoryNotEmpty => {
            let root = open_delete_frame(&parent, name, raw)?;
            Ok(Some((parent, root)))
        },
        Err(error) => Err(error.context(format_args!("cannot remove {raw:?}"))),
    }
}

fn delete_tree(out: &mut PacketOutput<Socket>, parent: &Dir, root: DeleteFrame) -> Result<bool, Error> {
    let mut stack = vec![root];

    while let Some(frame) = stack.last_mut() {
        match frame.scan.next_child() {
            Some(Ok((name, path))) => {
                let result = match frame.scan.dir.remove_child(&name) {
                    Ok(()) => continue,
                    Err(error) if error.kind == ErrorKind::DirectoryNotEmpty => {
                        open_delete_frame(&frame.scan.dir, &name, &path)
                    },
                    Err(error) => Err(error.context(format_args!("cannot remove {path:?}"))),
                };

                match result {
                    Ok(child) => stack.push(child),
                    Err(error) => {
                        frame.failed = true;
                        report_path_error(out, error)?;
                    },
                }
            },
            Some(Err(error)) => {
                frame.failed = true;
                report_path_error(out, error)?;
            },
            None => {
                let frame = stack.pop().unwrap();
                let parent_dir = stack.last().map_or(parent, |ancestor| &ancestor.scan.dir);
                let mut failed = frame.failed;

                if !failed {
                    if let Err(error) = parent_dir.remove_child_dir(&frame.name) {
                        failed = true;
                        report_path_error(out, error.context(format_args!(
                            "cannot remove directory {:?}",
                            frame.scan.path,
                        )))?;
                    }
                }

                if let Some(ancestor) = stack.last_mut() {
                    ancestor.failed |= failed;
                } else {
                    return Ok(!failed);
                }
            },
        }
    }

    Ok(true)
}
