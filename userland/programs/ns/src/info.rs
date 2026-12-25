use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use std::fs::{
    self,
    Metadata,
};
use std::os::vespertine::prelude::*;
use std::time::{
    SystemTime,
    UNIX_EPOCH,
};

use vcli::args::{Command, Opt};
use vespertine_abi::packet::TYPE_FIRST_RECORD;
use vespertine_abi::{
    AccessRights,
    UserID,
};
use vstd::auth::AuthClient;
use vstd::packet::{PacketOutput, RecordDescriptor, RecordRows};
use vstd::packet::record::{DATETIME, Field, NUMBER, TEXT, USER};
use vstd::prelude::{
    Error,
    ErrorKind,
    Socket,
};
use vstd::typed::{DateTimeValue, UserValue, user_value};

use crate::common::{
    HELP_OPTION,
    failed,
};

const ENTRY: RecordDescriptor = RecordDescriptor {
    id: TYPE_FIRST_RECORD,
    name: "vespertine.ns.Entry",
    version: 1,
    fields: &[
        ("name", TEXT),
        ("kind", TEXT),
        ("size_bytes", NUMBER),
        ("block_size", NUMBER),
        ("blocks", NUMBER),
        ("owner", USER),
        ("owner_rights", TEXT),
        ("others_rights", TEXT),
        ("changed", DATETIME),
        ("modified", DATETIME),
    ],
};

pub fn list(out: &mut PacketOutput<Socket>, args: &[String]) -> Result<(), Error> {
    const USAGE: &str = "usage: ns list [-a] [path]";
    const OPTIONS: &[Opt] = &[Opt::flag("all", Some('a'), None), HELP_OPTION];

    let matches = Command::new("list").options(OPTIONS).parse(args).map_err(Error::from)?;
    if matches.flag("help") {
        return out.emit_text(USAGE);
    }
    if matches.positional_count() > 1 {
        return Err(Error::invalid_argument(USAGE.into()));
    }

    let path = matches.positional(0).unwrap_or(".");
    let entries = fs::read_dir(path).map_err(failed("list", path))?;
    let mut rows = out.records(ENTRY)?;
    let mut auth = AuthClient::connect()?;
    let mut owners: BTreeMap<u16, UserValue> = BTreeMap::new();
    for entry in entries {
        let entry = entry.map_err(failed("list", path))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == "lost+found" || (name.starts_with('.') && !matches.flag("all")) {
            continue;
        }

        // an entry that can't be read is listed without details
        let info = entry.metadata().ok();
        let user = info.as_ref().map_or(0, Metadata::user);
        let owner = match owners.entry(user) {
            Entry::Occupied(slot) => slot.get().clone(),
            Entry::Vacant(slot) => slot.insert(lookup_owner(&mut auth, user)?).clone(),
        };
        let kind = kind_name(entry.file_type().map_err(failed("list", path))?);
        emit_entry(&mut rows, &name, kind, info.as_ref(), owner, true)?;
    }

    Ok(())
}

fn kind_name(kind: fs::FileType) -> &'static str {
    match kind {
        kind if kind.is_file() => "File",
        kind if kind.is_dir() => "Directory",
        _ => "Object",
    }
}

pub fn ns_stat(out: &mut PacketOutput<Socket>, args: &[String]) -> Result<(), Error> {
    const USAGE: &str = "usage: ns stat <path>";
    const OPTIONS: &[Opt] = &[HELP_OPTION];

    let matches = Command::new("stat").options(OPTIONS).parse(args).map_err(Error::from)?;
    if matches.flag("help") {
        return out.emit_text(USAGE);
    }
    let [name] = matches.positionals() else {
        return Err(Error::invalid_argument(USAGE.into()));
    };

    let info = fs::metadata(name).map_err(failed("stat", name))?;
    let owner = lookup_owner(&mut AuthClient::connect()?, info.user())?;
    emit_entry(&mut out.records(ENTRY)?, name, kind_name(info.file_type()), Some(&info), owner, false)
}

fn emit_entry(
    rows: &mut RecordRows<'_, Socket>,
    name: &str,
    kind: &str,
    info: Option<&Metadata>,
    owner: UserValue,
    compact: bool,
) -> Result<(), Error> {
    let number = |get: fn(&Metadata) -> u64| Field::Number(info.map_or(0, get));
    let time = |get: fn(&Metadata) -> std::io::Result<SystemTime>| timestamp(info.map_or(Ok(UNIX_EPOCH), get)?);

    let mode = info.map_or(0, Metadata::mode);
    let owner_rights = AccessRights::from_file_mode_bits((mode >> 6) as u16).to_string();
    let others_rights = AccessRights::from_file_mode_bits(mode as u16).to_string();
    rows.row(
        &[
            Field::Text(name),
            Field::Text(kind),
            number(Metadata::len),
            number(|info| info.block_size().into()),
            number(Metadata::blocks),
            Field::User(owner),
            Field::Text(&owner_rights),
            Field::Text(&others_rights),
            Field::DateTime(time(Metadata::changed)?),
            Field::DateTime(time(Metadata::modified)?),
        ],
        || compact.then(|| name.escape_debug().collect()),
    )
}

fn timestamp(time: SystemTime) -> Result<DateTimeValue, Error> {
    let invalid = || Error::invalid_encoding("invalid file timestamp".into());
    let since_epoch = time.duration_since(UNIX_EPOCH).map_err(|_| invalid())?;
    let seconds = i64::try_from(since_epoch.as_secs()).map_err(|_| invalid())?;
    DateTimeValue::from_utc(seconds, since_epoch.subsec_nanos()).map_err(|_| invalid())
}
fn lookup_owner(auth: &mut AuthClient, uid: u16) -> Result<UserValue, Error> {
    match auth.lookup_id(UserID(uid)) {
        Ok(account) => Ok(account.user),
        Err(error) if error.kind == ErrorKind::NotFound => Ok(user_value(uid)),
        Err(error) => Err(error),
    }
}
