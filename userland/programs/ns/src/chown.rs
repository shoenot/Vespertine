use std::fs::{
    File,
    Metadata,
};
use std::os::vespertine::prelude::*;

use vcli::args::{
    Command,
    Opt,
};
use vstd::auth::AuthClient;
use vstd::packet::PacketOutput;
use vstd::prelude::{
    Error,
    Socket,
};

use crate::common::{
    HELP_OPTION,
    RECURSIVE_OPTION,
};
use crate::file_tree::FileEdit;

pub(crate) fn chown(out: &mut PacketOutput<Socket>, args: &[String]) -> Result<bool, Error> {
    const USAGE: &str = "\
usage: ns chown [-r|--recursive] [-i] <owner> <path>...
-i treats <owner> as a numeric user ID
-r visits regular files under directories";

    const OPTIONS: &[Opt] = &[HELP_OPTION, RECURSIVE_OPTION, Opt::flag("id", Some('i'), None)];

    let matches = Command::new("chown").options(OPTIONS).parse(args).map_err(Error::from)?;
    if matches.flag("help") {
        out.emit_text(USAGE)?;
        return Ok(true);
    }

    let [owner, paths @ ..] = matches.positionals() else {
        return Err(Error::invalid_argument(USAGE.into()));
    };
    if paths.is_empty() {
        return Err(Error::invalid_argument(USAGE.into()));
    }

    let owner = if matches.flag("id") {
        owner.parse::<u16>().map_err(|_| Error::invalid_argument(format!("invalid user ID {owner:?}, expected 0 through 65535")))?
    } else {
        let account =
            AuthClient::connect()?.lookup_name(owner).map_err(|error| error.context(format_args!("cannot resolve owner {owner:?}")))?;
        account.user.id
    };

    let recursive = matches.flag("recursive");
    FileEdit { recursive, operation: "change owner of", apply: |file: &File, _: &Metadata| file.set_owner(owner) }.run(out, paths)
}
