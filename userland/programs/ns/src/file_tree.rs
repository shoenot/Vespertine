use std::fs::{
    Dir,
    File,
    Metadata,
};
use std::io;
use std::os::vespertine::fs::Entries;
use std::os::vespertine::prelude::*;
use std::path::Path;

use vespertine_abi::AccessRights;
use vstd::packet::PacketOutput;
use vstd::prelude::{
    Error,
};

use crate::common::{
    failed,
    report,
};

pub(crate) struct FileEdit<'a, F> {
    pub(crate) recursive: bool,
    pub(crate) operation: &'a str,
    pub(crate) apply: F,
}

impl<F: Fn(&File, &Metadata) -> io::Result<()>> FileEdit<'_, F> {
    pub(crate) fn run(&self, out: &mut PacketOutput, paths: &[&str]) -> Result<bool, Error> {
        let cwd = Dir::open_for_traversal(".").map_err(failed("open directory", "."))?;
        let mut success = true;
        for path in paths.iter().map(Path::new) {
            success &= self.visit(out, &cwd, path, path, None)?;
        }
        Ok(success)
    }

    /// edits what it can and reports the rest, false if anything was left out
    fn visit(&self, out: &mut PacketOutput, dir: &Dir, name: &Path, path: &Path, device: Option<u64>) -> Result<bool, Error> {
        let (child, device, entries) = match self.edit(dir, name, device) {
            Ok(None) => return Ok(true),
            Ok(Some(directory)) => directory,
            Err(error) => {
                report(out, error.context(format_args!("cannot {} {path:?}", self.operation)))?;
                return Ok(false);
            },
        };

        let mut success = true;
        for entry in entries {
            success &= match entry {
                Ok(entry) => {
                    let name = entry.file_name();
                    self.visit(out, &child, name.as_ref(), &path.join(&name), Some(device))?
                },
                Err(error) => {
                    report(out, failed("list directory", path)(error))?;
                    false
                },
            };
        }
        Ok(success)
    }

    /// edits a file, or opens a directory to visit
    fn edit(&self, dir: &Dir, name: &Path, device: Option<u64>) -> Result<Option<(Dir, u64, Entries)>, Error> {
        let same_device = |metadata: &Metadata| match device {
            Some(device) if device != metadata.device() => Err(Error::unsupported_operation("entry is on another filesystem".into())),
            _ => Ok(()),
        };

        // links are followed when named but not when discovered inside a dir
        let nested = device.is_some();
        if nested && dir.symlink_metadata(name)?.is_symlink() {
            return Ok(None);
        }
        // a directory opens without MUTATE, and a file without it fails in `apply`
        let mut options = File::options();
        options.access_rights(0).optional_rights(AccessRights::MUTATE.bits()).nofollow(nested);
        let file = dir.open_file_with(name, &options)?;
        let metadata = file.metadata()?;
        same_device(&metadata)?;

        if metadata.is_file() {
            (self.apply)(&file, &metadata)?;
            return Ok(None);
        }
        if !metadata.is_dir() {
            return Err(Error::unsupported_operation("expected a regular file".into()));
        }
        if !self.recursive {
            return Err(Error::unsupported_operation("use -r to visit files in this directory".into()));
        }

        let mut options = File::options();
        options.read(true).nofollow(nested);
        let child = dir.open_dir_with(name, &options)?;
        let metadata = child.self_metadata()?;
        same_device(&metadata)?;
        let entries = child.read_dir()?;
        Ok(Some((child, metadata.device(), entries)))
    }
}
