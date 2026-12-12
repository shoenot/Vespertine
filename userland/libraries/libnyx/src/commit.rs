use alloc::collections::BTreeSet;
use alloc::format;
use alloc::vec::Vec;

use toml::value::Datetime;

use crate::Result;
use crate::archive::{
    Archive,
    EntryData,
};
use crate::db::Db;
use crate::fs::{
    Kind,
    PackageFs,
};
use crate::manifest::Manifest;
use crate::plan::{
    InstallPlan,
    Pending,
    RemovePlan,
};
use crate::record::{
    Install,
    PACKAGES_DIR,
    PackageRecord,
    record_path,
    render_record,
};
use crate::registry;
use crate::fs::RepoSource;
use crate::Error;

const STAGED: &str = ".nyx-new";

// never remove these even when empty
const KEEP: &[&str] = &[
    "/Programs",
    "/System",
    "/System/POSIX",
    "/System/POSIX/bin",
    "/System/Libraries",
    "/System/Headers",
    PACKAGES_DIR,
];

fn replace(fs: &impl PackageFs, path: &str, bytes: &[u8]) -> Result<()> {
    let staged = format!("{path}{STAGED}");
    fs.write(&staged, bytes)?;
    fs.rename(&staged, path)
}

pub fn install(fs: &impl PackageFs, repo: &impl RepoSource, plan: &InstallPlan, now: &Datetime) -> Result<()> {
    if plan.packages.is_empty() {
        return Ok(());
    }
    fs.create_dir("/System")?;
    fs.create_dir(PACKAGES_DIR)?;
    for pending in &plan.packages {
        install_one(fs, repo, pending, now)?;
    }
    registry::regenerate(fs, &Db::load(fs)?)
}

fn install_one(fs: &impl PackageFs, repo: &impl RepoSource, pending: &Pending, now: &Datetime) -> Result<()> {
    let bytes = repo.fetch(&pending.file)?;
    let archive = Archive::parse(&bytes)?;
    if archive.manifest.package.id != pending.manifest.package.id {
        return Err(Error::Invalid(format!("{} changed since it was planned", pending.file)));
    }
    for entry in archive.entries() {
        let entry = entry?;
        match entry.data {
            EntryData::Dir => fs.create_dir(&entry.path)?,
            EntryData::File(bytes) => replace(fs, &entry.path, bytes)?,
            EntryData::Link(target) => {
                if fs.kind(&entry.path)?.is_some() {
                    fs.remove_file(&entry.path)?;
                }
                fs.hard_link(&target, &entry.path)?;
            },
        }
    }
    if let Some(old) = &pending.old {
        remove_leftovers(fs, old, &pending.manifest)?;
    }

    let installed_ts = pending.old.as_ref().map_or(*now, |o| o.install.installed_ts);
    let install = Install { reason: pending.reason, installed_ts, updated_ts: *now, archive: pending.sha256.clone() };
    let record = PackageRecord::new(pending.manifest.clone(), install);
    replace(fs, &record_path(&record.package.id), render_record(&record)?.as_bytes())
}

// for upgrades that remove files that old versions had
fn remove_leftovers(fs: &impl PackageFs, old: &PackageRecord, new: &Manifest) -> Result<()> {
    let files: BTreeSet<&str> = new.files.iter().map(|f| f.path.as_str()).collect();
    let dirs: BTreeSet<&str> = new.dirs.iter().map(|d| d.as_str()).collect();
    remove_paths(
        fs,
        old.files.iter().map(|f| f.path.as_str()).filter(|p| !files.contains(p)),
        old.dirs.iter().map(|d| d.as_str()).filter(|d| !dirs.contains(d)),
    )
}

pub fn remove(fs: &impl PackageFs, plan: &RemovePlan) -> Result<()> {
    if plan.records.is_empty() {
        return Ok(());
    }
    for record in &plan.records {
        remove_paths(fs, record.files.iter().map(|f| f.path.as_str()), record.dirs.iter().map(|d| d.as_str()))?;
        fs.remove_file(&record_path(&record.package.id))?;
    }
    registry::regenerate(fs, &Db::load(fs)?)
}

fn remove_paths<'a>(
    fs: &impl PackageFs, files: impl Iterator<Item = &'a str>, dirs: impl Iterator<Item = &'a str>,
) -> Result<()> {
    for path in files {
        if fs.kind(path)?.is_some() {
            fs.remove_file(path)?;
        }
    }
    let mut dirs: Vec<&str> = dirs.collect();
    dirs.sort_unstable_by(|a, b| b.cmp(a));
    for dir in dirs {
        if KEEP.contains(&dir) || fs.kind(dir)? != Some(Kind::Dir) {
            continue;
        }
        if fs.list(dir)?.is_empty() {
            fs.remove_dir(dir)?;
        }
    }
    Ok(())
}
