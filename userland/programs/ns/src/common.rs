use vcli::args::Opt;
use vstd::fs::ReadDir;
use vstd::packet::PacketOutput;
use vstd::prelude::*;

pub(crate) const HELP_OPTION: Opt = Opt::flag("help", Some('h'), Some("help"));
pub(crate) const RECURSIVE_OPTION: Opt =
    Opt::flag("recursive", Some('r'), Some("recursive"));

pub(crate) fn report_path_error(
    out: &mut PacketOutput<Socket>,
    error: Error,
) -> Result<(), Error> {
    out.emit_text(&format!("ns: {error}"))
}

pub(crate) struct DirectoryScan {
    pub(crate) dir: Dir,
    pub(crate) path: String,
    entries: ReadDir,
}

impl DirectoryScan {
    pub(crate) fn open(dir: Dir, path: &str) -> Result<Self, Error> {
        let entries = dir.list()
            .map_err(|error| error.context(format_args!("cannot list directory {path:?}")))?;
        Ok(Self { dir, path: path.into(), entries })
    }

    pub(crate) fn next_child(&mut self) -> Option<Result<(String, String), Error>> {
        self.entries.next().map(|result| {
            let entry = result.map_err(|error| {
                error.context(format_args!("cannot list directory {:?}", self.path))
            })?;
            let path = format!("{}/{}", self.path.trim_end_matches('/'), entry.name);
            Ok((entry.name, path))
        })
    }
}
