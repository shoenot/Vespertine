use alloc::collections::btree_map::{
    BTreeMap,
    Entry,
};

use vcli::args::{
    Command,
    Opt,
};
use vespertine_abi::packet::TYPE_FIRST_RECORD;
use vespertine_abi::{
    FileStat,
    ObjectType,
    UserID,
};
use vstd::auth::AuthClient;
use vstd::fs::{
    EntryKind,
    stat,
};
use vstd::packet::record::{
    DATETIME,
    Field,
    NUMBER,
    TEXT,
    USER,
};
use vstd::packet::{
    PacketOutput,
    RecordDescriptor,
    RecordRows,
};
use vstd::prelude::*;
use vstd::typed::{
    DateTimeValue,
    UserValue,
    user_value,
};

const HELP_OPTION: Opt = Opt::flag("help", Some('h'), Some("help"));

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

    let path = Path::new(matches.positional(0).unwrap_or("."));
    let dir = Dir::open(&path)?;
    let entries = dir.list().map_err(|e| e.context(format_args!("cannot list '{}'", path.as_str())))?;
    let mut rows = out.records(ENTRY)?;
    let mut auth = AuthClient::connect()?;
    let mut owners: BTreeMap<u16, UserValue> = BTreeMap::new();
    for entry in entries {
        let entry = entry.map_err(|e| e.context(format_args!("listing '{}'", path.as_str())))?;
        if entry.name == "lost+found" || (entry.name.starts_with('.') && !matches.flag("all")) {
            continue;
        }

        let kind = match entry.kind {
            EntryKind::File => "File",
            EntryKind::Directory => "Directory",
            EntryKind::Object => "Object",
        };

        let entry_path = PathBuf::from(path.as_str()).join(&Path::new(&entry.name));
        let (info, owner) = match stat(&entry_path.as_path()) {
            Ok(info) => {
                let owner = match owners.entry(info.user) {
                    Entry::Occupied(slot) => slot.get().clone(),
                    Entry::Vacant(slot) => {
                        let owner = lookup_owner(&mut auth, info.user)?;
                        slot.insert(owner).clone()
                    },
                };
                (info, owner)
            },
            Err(_) => (FileStat::zeroed(), user_value(0)),
        };
        emit_entry(&mut rows, &entry.name, kind, &info, owner, true)?;
    }

    Ok(())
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

    let info = stat(&Path::new(name))?;
    let kind = match info.object_type {
        value if value == ObjectType::File as u32 => "File",
        value if value == ObjectType::Directory as u32 => "Directory",
        value if value == ObjectType::Other as u32 => "Object",
        _ => "Unknown",
    };

    let mut auth = AuthClient::connect()?;
    let owner = lookup_owner(&mut auth, info.user)?;
    emit_entry(&mut out.records(ENTRY)?, name, kind, &info, owner, false)
}

fn emit_entry(
    rows: &mut RecordRows<'_, Socket>,
    name: &str,
    kind: &str,
    info: &FileStat,
    owner: UserValue,
    compact: bool,
) -> Result<(), Error> {
    let owner_rights = format!("{}", AccessRights::from_file_mode_bits((info.mode >> 6) as u16));
    let others_rights = format!("{}", AccessRights::from_file_mode_bits(info.mode as u16));
    rows.row(
        &[
            Field::Text(name),
            Field::Text(kind),
            Field::Number(info.size),
            Field::Number(u64::from(info.block_size)),
            Field::Number(info.blocks),
            Field::User(owner),
            Field::Text(&owner_rights),
            Field::Text(&others_rights),
            Field::DateTime(timestamp(info.ctime_sec, info.ctime_nsec)?),
            Field::DateTime(timestamp(info.mtime_sec, info.mtime_nsec)?),
        ],
        || compact.then(|| name.escape_debug().collect()),
    )
}

fn timestamp(unix_seconds: i64, nanos: i64) -> Result<DateTimeValue, Error> {
    let invalid = || Error::invalid_encoding("invalid file timestamp".into());
    let nanos = u32::try_from(nanos).map_err(|_| invalid())?;
    DateTimeValue::from_utc(unix_seconds, nanos).map_err(|_| invalid())
}

fn lookup_owner(auth: &mut AuthClient, uid: u16) -> Result<UserValue, Error> {
    match auth.lookup_id(UserID(uid)) {
        Ok(account) => Ok(account.user),
        Err(error) if error.kind == ErrorKind::NotFound => Ok(user_value(uid)),
        Err(error) => Err(error),
    }
}
