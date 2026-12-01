use vcli::args::{
    Command,
    Opt,
};
use vespertine_abi::packet::TYPE_FIRST_RECORD;
use vespertine_abi::typed::{
    DATETIME_HAS_OFFSET,
    DateTimeValue,
};
use vespertine_abi::{
    FileStat,
    ObjectType,
};
use vstd::fs::{
    EntryKind,
    stat,
};
use vstd::packet::record::{
    DATETIME,
    Field,
    NUMBER,
    TEXT,
};
use vstd::packet::{
    PacketOutput,
    RecordDescriptor,
    RecordRows,
};
use vstd::prelude::*;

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
        ("owner", NUMBER),
        ("mode", NUMBER),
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
        let info = stat(&entry_path.as_path()).unwrap_or_else(|_| FileStat::zeroed());

        emit_entry(&mut rows, &entry.name, kind, &info, true)?;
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

    emit_entry(&mut out.records(ENTRY)?, name, kind, &info, false)
}

fn emit_entry(rows: &mut RecordRows<'_, Socket>, name: &str, kind: &str, info: &FileStat, compact: bool) -> Result<(), Error> {
    rows.row(
        &[
            Field::Text(name),
            Field::Text(kind),
            Field::Number(info.size),
            Field::Number(u64::from(info.block_size)),
            Field::Number(info.blocks),
            Field::Number(u64::from(info.user)),
            Field::Number(u64::from(info.mode)),
            Field::DateTime(timestamp(info.ctime_sec, info.ctime_nsec)?),
            Field::DateTime(timestamp(info.mtime_sec, info.mtime_nsec)?),
        ],
        || compact.then(|| format!("{name:?}")),
    )
}

fn timestamp(unix_seconds: i64, nanos: i64) -> Result<DateTimeValue, Error> {
    let nanos = u32::try_from(nanos)
        .ok()
        .filter(|&nanos| nanos < 1_000_000_000)
        .ok_or_else(|| Error::invalid_encoding("invalid file timestamp".into()))?;

    Ok(DateTimeValue { unix_seconds, nanos, offset_minutes: 0, flags: DATETIME_HAS_OFFSET, calendar: 0, reserved: 0 })
}

pub fn mkdir(out: &mut PacketOutput<Socket>, args: &[String]) -> Result<(), Error> {
    const USAGE: &str = "usage: ns mkdir [--help] <path>...";
    const OPTIONS: &[Opt] = &[HELP_OPTION];

    let matches = Command::new("mkdir").options(OPTIONS).parse(args).map_err(Error::from)?;
    if matches.flag("help") {
        return out.emit_text(USAGE);
    }
    if matches.positionals().is_empty() {
        return Err(Error::invalid_argument(USAGE.into()));
    }

    for &path in matches.positionals() {
        Dir::create_dir(&Path::new(path))?;
    }
    Ok(())
}

pub fn touch(out: &mut PacketOutput<Socket>, args: &[String]) -> Result<(), Error> {
    const USAGE: &str = "usage: ns touch [--help] <file>...";
    const OPTIONS: &[Opt] = &[HELP_OPTION];

    let matches = Command::new("touch").options(OPTIONS).parse(args).map_err(Error::from)?;
    if matches.flag("help") {
        return out.emit_text(USAGE);
    }
    if matches.positionals().is_empty() {
        return Err(Error::invalid_argument(USAGE.into()));
    }

    for &path in matches.positionals() {
        File::create(&Path::new(path))?;
    }
    Ok(())
}

pub fn delete(out: &mut PacketOutput<Socket>, args: &[String]) -> Result<(), Error> {
    const USAGE: &str = "usage: ns delete [--help] <path>...";
    const OPTIONS: &[Opt] = &[HELP_OPTION];

    let matches = Command::new("delete").options(OPTIONS).parse(args).map_err(Error::from)?;
    if matches.flag("help") {
        return out.emit_text(USAGE);
    }
    if matches.positionals().is_empty() {
        return Err(Error::invalid_argument(USAGE.into()));
    }

    for &path in matches.positionals() {
        Dir::remove(&Path::new(path))?;
    }
    Ok(())
}
