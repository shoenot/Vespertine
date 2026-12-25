use std::io;
use std::path::Path;

use vcli::args::Opt;
use vstd::packet::PacketOutput;
use vstd::prelude::{
    Error,
    Socket,
};

pub(crate) const HELP_OPTION: Opt = Opt::flag("help", Some('h'), Some("help"));
pub(crate) const RECURSIVE_OPTION: Opt = Opt::flag("recursive", Some('r'), Some("recursive"));

pub(crate) fn failed(action: &str, path: impl AsRef<Path>) -> impl Fn(io::Error) -> Error {
    move |error| Error::from(error).context(format_args!("cannot {action} {:?}", path.as_ref()))
}

pub(crate) fn report(out: &mut PacketOutput<Socket>, error: Error) -> Result<(), Error> { out.emit_text(&format!("ns: {error}")) }
