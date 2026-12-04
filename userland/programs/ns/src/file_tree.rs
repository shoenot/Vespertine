use vespertine_abi::{FileStat, ObjectType};
use vstd::fs::resolve_from;
use vstd::packet::PacketOutput;
use vstd::prelude::*;

use crate::common::{DirectoryScan, report_path_error};

pub(crate) fn edit_files(
    out: &mut PacketOutput<Socket>,
    paths: &[&str],
    recursive: bool,
    operation: &str,
    apply: impl Fn(&File, &FileStat) -> Result<(), Error>,
) -> Result<bool, Error> {
    let edit = FileEdit { recursive, operation, apply };
    let mut success = true;
    for &path in paths {
        success &= edit.operand(out, Path::new(path))?;
    }
    Ok(success)
}

struct FileEdit<'a, F> {
    recursive: bool,
    operation: &'a str,
    apply: F,
}

struct Frame {
    scan: DirectoryScan,
    device: u64,
}

impl<F: Fn(&File, &FileStat) -> Result<(), Error>> FileEdit<'_, F> {
    fn operand(&self, out: &mut PacketOutput<Socket>, path: Path<'_>) -> Result<bool, Error> {
        let mut stack = match self.entry(&path, env::cwd(), path.as_str(), None) {
            Ok(Some(frame)) => vec![frame],
            Ok(None) => return Ok(true),
            Err(error) => {
                report_path_error(out, error)?;
                return Ok(false);
            },
        };

        let mut success = true;
        while let Some(frame) = stack.last_mut() {
            let result = match frame.scan.next_child() {
                Some(Ok((name, path))) => self.entry(
                    &Path::new(&name),
                    frame.scan.dir.handle(),
                    &path,
                    Some(frame.device),
                ),
                Some(Err(error)) => Err(error),
                None => {
                    stack.pop();
                    continue;
                },
            };

            match result {
                Ok(Some(child)) => stack.push(child),
                Ok(None) => {},
                Err(error) => {
                    report_path_error(out, error)?;
                    success = false;
                },
            }
        }

        Ok(success)
    }

    fn entry(
        &self,
        name: &Path<'_>,
        cwd: HandleID,
        path: &str,
        device: Option<u64>,
    ) -> Result<Option<Frame>, Error> {
        let context = |error: Error| {
            error.context(format_args!("cannot {} {path:?}", self.operation))
        };
        let open = |rights| resolve_from(name, env::root(), cwd, rights).map_err(context);

        let target = File::from_handle(open(AccessRights::new())?);
        let stat = target.stat().map_err(context)?;

        if device.is_some_and(|device| device != stat.device) {
            return Err(context(Error::unsupported_operation(
                "entry is on another filesystem".into(),
            )));
        }

        if stat.object_type == ObjectType::Directory as u32 {
            if !self.recursive {
                return Err(context(Error::unsupported_operation(
                    "use -r to visit files in this directory".into(),
                )));
            }

            let dir = Dir::from_handle(open(AccessRights::LIST | AccessRights::TRAVERSE)?);
            let opened = dir.stat().map_err(context)?;
            if opened.device != stat.device
                || opened.inode != stat.inode
                || opened.object_type != ObjectType::Directory as u32
            {
                return Err(context(Error::invalid_argument(
                    "directory changed while opening it".into(),
                )));
            }

            return Ok(Some(Frame {
                scan: DirectoryScan::open(dir, path)?,
                device: stat.device,
            }));
        }

        if stat.mode & 0o170000 != 0o100000 {
            return Err(context(Error::unsupported_operation("expected a regular file".into())));
        }

        let file = File::from_handle(open(AccessRights::MUTATE)?);
        let opened = file.stat().map_err(context)?;
        if opened.device != stat.device
            || opened.inode != stat.inode
            || opened.mode & 0o170000 != 0o100000
        {
            return Err(context(Error::invalid_argument(
                "file changed while opening it".into(),
            )));
        }

        (self.apply)(&file, &opened).map_err(context)?;
        Ok(None)
    }
}
