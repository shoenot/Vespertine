use core::fmt::Write;

use libnyx::db::Db;
use libnyx::fs::RepoSource;
use libnyx::plan::{
    InstallPlan,
    plan_install,
    plan_remove,
};
use libnyx::record::Reason;
use libnyx::{
    Datetime,
    commit,
};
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
};
use vstd::prelude::*;
use vstd::time::Time;
use vstd::typed::DateTimeValue;
use vstd::vreg::VRegistryClient;

use crate::fs::{
    VespertineFs,
    VespertineRepo,
    pkg_error,
};

const OPTIONS: &[Opt] = &[Opt::flag("help", Some('h'), Some("help"))];

const INSTALLED: RecordDescriptor = RecordDescriptor {
    id: TYPE_FIRST_RECORD + 2,
    name: "vespertine.nyx.InstalledPackage",
    version: 1,
    fields: &[("name", TEXT), ("version", TEXT), ("id", TEXT), ("reason", TEXT), ("installed", DATETIME), ("updated", DATETIME)],
};

fn targets<'a>(name: &'a str, args: &'a [String], usage: &str, out: &mut PacketOutput<Socket>) -> Result<Option<Vec<&'a str>>, Error> {
    let matches = Command::new(name).options(OPTIONS).parse(args).map_err(Error::from)?;
    if matches.flag("help") {
        out.emit_text(usage)?;
        return Ok(None);
    }
    match matches.positionals() {
        [] => Err(Error::invalid_argument(usage.into())),
        names => Ok(Some(names.to_vec())),
    }
}

fn now() -> Result<Datetime, Error> {
    let (seconds, _) = Time::now()?;
    let seconds = i64::try_from(seconds).map_err(|_| Error::invalid_argument("clock timestamp out of range".into()))?;
    DateTimeValue::from_utc(seconds, 0)?
        .as_iso_string()
        .parse::<Datetime>()
        .map_err(|_| Error::new(ErrorKind::InvalidEncoding, "the clock's time isn't RFC 3339".into()))
}

fn reload() -> Result<(), Error> { VRegistryClient::connect()?.reload() }

fn apply(out: &mut PacketOutput<Socket>, db: &Db, queries: &[&str]) -> Result<(), Error> {
    let plan: InstallPlan = plan_install(db, &VespertineRepo, queries, Reason::Explicit).map_err(pkg_error)?;
    commit::install(&VespertineFs, &VespertineRepo, &plan, &now()?).map_err(pkg_error)?;
    if !plan.packages.is_empty() {
        reload()?;
    }

    let mut text = String::new();
    for pending in &plan.packages {
        let info = &pending.manifest.package;
        let verb = if pending.old.is_some() { "upgraded" } else { "installed" };
        let _ = writeln!(text, "{verb} {} {}-{}", info.name, info.version, info.release);
    }
    for id in &plan.current {
        let _ = writeln!(text, "{id} is up to date");
    }
    out.emit_text(text.trim_end())
}

pub fn install(out: &mut PacketOutput<Socket>, args: &[String]) -> Result<(), Error> {
    let Some(names) = targets("install", args, "usage: nyx install <package>...", out)? else { return Ok(()) };
    let db = Db::load(&VespertineFs).map_err(pkg_error)?;
    apply(out, &db, &names)
}

pub fn upgrade(out: &mut PacketOutput<Socket>, args: &[String]) -> Result<(), Error> {
    const USAGE: &str = "usage: nyx upgrade";
    let matches = Command::new("upgrade").options(OPTIONS).parse(args).map_err(Error::from)?;
    if matches.flag("help") {
        return out.emit_text(USAGE);
    }
    if matches.has_positionals() {
        return Err(Error::invalid_argument(USAGE.into()));
    }

    let db = Db::load(&VespertineFs).map_err(pkg_error)?;
    let index = VespertineRepo.index().map_err(pkg_error)?;
    // packages the repository no longer has stay as they are
    let ids: Vec<&str> = db.records().map(|r| r.package.id.as_str()).filter(|id| index.find(id).is_some()).collect();
    apply(out, &db, &ids)
}

pub fn remove(out: &mut PacketOutput<Socket>, args: &[String]) -> Result<(), Error> {
    let Some(names) = targets("remove", args, "usage: nyx remove <package>...", out)? else { return Ok(()) };
    let db = Db::load(&VespertineFs).map_err(pkg_error)?;
    let plan = plan_remove(&db, &names).map_err(pkg_error)?;
    commit::remove(&VespertineFs, &plan).map_err(pkg_error)?;
    reload()?;

    let mut text = String::new();
    for record in &plan.records {
        let _ = writeln!(text, "removed {} {}-{}", record.package.name, record.package.version, record.package.release);
    }
    out.emit_text(text.trim_end())
}

pub fn installed(out: &mut PacketOutput<Socket>, args: &[String]) -> Result<(), Error> {
    const USAGE: &str = "usage: nyx installed";
    let matches = Command::new("installed").options(OPTIONS).parse(args).map_err(Error::from)?;
    if matches.flag("help") {
        return out.emit_text(USAGE);
    }
    if matches.has_positionals() {
        return Err(Error::invalid_argument(USAGE.into()));
    }

    let db = Db::load(&VespertineFs).map_err(pkg_error)?;
    let time = |ts: &Datetime| DateTimeValue::from_iso_string(&ts.to_string()).unwrap_or(DateTimeValue::EMPTY);
    let mut rows = out.records(INSTALLED)?;
    for record in db.records() {
        let info = &record.package;
        let version = format!("{}-{}", info.version, info.release);
        let reason = match record.install.reason {
            Reason::Explicit => "explicit",
            Reason::Base => "base",
        };
        rows.row(
            &[
                Field::Text(&info.name),
                Field::Text(&version),
                Field::Text(&info.id),
                Field::Text(reason),
                Field::DateTime(time(&record.install.installed_ts)),
                Field::DateTime(time(&record.install.updated_ts)),
            ],
            || Some(format!("{:?}", info.name)),
        )?;
    }
    Ok(())
}

pub fn everything(out: &mut PacketOutput<Socket>, args: &[String]) -> Result<(), Error> {
    const USAGE: &str = "usage: nyx everything\n\
        installs every package in the repository and upgrades installed ones. development only";
    let matches = Command::new("everything").options(OPTIONS).parse(args).map_err(Error::from)?;
    if matches.flag("help") {
        return out.emit_text(USAGE);
    }
    if matches.has_positionals() {
        return Err(Error::invalid_argument(USAGE.into()));
    }

    let db = Db::load(&VespertineFs).map_err(pkg_error)?;
    let index = VespertineRepo.index().map_err(pkg_error)?;
    let ids: Vec<&str> = index.entries.iter().map(|e| e.package.id.as_str()).collect();
    apply(out, &db, &ids)
}
