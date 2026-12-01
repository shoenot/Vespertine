use vcli::args::{
    Command,
    Opt,
};
use vespertine_abi::packet::TYPE_FIRST_RECORD;
use vstd::packet::record::{
    DATETIME,
    Field,
    TEXT,
};
use vstd::packet::{
    PacketOutput,
    RecordDescriptor,
    encode_u64_value,
};
use vstd::prelude::*;
use vstd::vreg::VRegistryClient;

const OPTIONS: &[Opt] = &[Opt::flag("help", Some('h'), Some("help"))];

const INSTALLED: RecordDescriptor = RecordDescriptor {
    id: TYPE_FIRST_RECORD,
    name: "vespertine.nyx.InstalledApplication",
    version: 1,
    fields: &[("name", TEXT), ("version", TEXT), ("app_id", TEXT), ("installed", DATETIME), ("updated", DATETIME)],
};

const INFO: RecordDescriptor = RecordDescriptor {
    id: TYPE_FIRST_RECORD + 1,
    name: "vespertine.nyx.ApplicationInfo",
    version: 1,
    fields: &[
        ("name", TEXT),
        ("app_id", TEXT),
        ("version", TEXT),
        ("command", TEXT),
        ("bundle", TEXT),
        ("entrypoint", TEXT),
        ("binary", TEXT),
        ("installed", DATETIME),
        ("updated", DATETIME),
    ],
};

pub fn installed(out: &mut PacketOutput<Socket>, args: &[String]) -> Result<(), Error> {
    const USAGE: &str = "usage: nyx installed";
    let matches = Command::new("installed").options(OPTIONS).parse(args).map_err(Error::from)?;

    if matches.flag("help") {
        return out.emit_text(USAGE);
    }
    if matches.positional_count() != 0 {
        return Err(Error::invalid_argument(USAGE.into()));
    }

    let programs = VRegistryClient::connect()?.list()?;
    let mut rows = out.records(INSTALLED)?;

    for app in programs {
        rows.row(
            &[
                Field::Text(&app.display_name),
                Field::Text(&app.version),
                Field::Text(&app.app_id),
                Field::DateTime(app.installed_ts),
                Field::DateTime(app.updated_ts),
            ],
            || Some(format!("{:?}", app.display_name)),
        )?;
    }

    Ok(())
}

pub fn info(out: &mut PacketOutput<Socket>, args: &[String]) -> Result<(), Error> {
    const USAGE: &str = "usage: nyx info <app>";
    let matches = Command::new("info").options(OPTIONS).parse(args).map_err(Error::from)?;

    if matches.flag("help") {
        return out.emit_text(USAGE);
    }
    let [name] = matches.positionals() else {
        return Err(Error::invalid_argument(USAGE.into()));
    };

    let app = VRegistryClient::connect()?.resolve(name)?;
    out.records(INFO)?.row(
        &[
            Field::Text(&app.display_name),
            Field::Text(&app.app_id),
            Field::Text(&app.version),
            Field::Text(&app.command),
            Field::Text(&app.bundle),
            Field::Text(&app.entrypoint),
            Field::Text(&app.binary),
            Field::DateTime(app.installed_ts),
            Field::DateTime(app.updated_ts),
        ],
        || None,
    )
}

pub fn count(out: &mut PacketOutput<Socket>, args: &[String]) -> Result<(), Error> {
    const USAGE: &str = "usage: nyx count";
    let matches = Command::new("count").options(OPTIONS).parse(args).map_err(Error::from)?;

    if matches.flag("help") {
        return out.emit_text(USAGE);
    }
    if matches.positional_count() != 0 {
        return Err(Error::invalid_argument(USAGE.into()));
    }

    let count = VRegistryClient::connect()?.count()?;
    out.emit_value(&encode_u64_value(count), || None)
}
