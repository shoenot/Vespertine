use alloc::collections::{
    BTreeMap,
    BTreeSet,
};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::archive::{self, Archive};
use crate::db::Db;
use crate::fs::RepoSource;
use crate::manifest::Manifest;
use crate::record::{
    PackageRecord,
    Reason,
};
use crate::{
    Error,
    Result,
};

pub struct Pending {
    pub manifest: Manifest,
    // archive in the repo
    pub file: String,
    pub sha256: String,
    /// set for an upgrade
    pub old: Option<PackageRecord>,
    pub reason: Reason,
}

#[derive(Default)]
pub struct InstallPlan {
    pub packages: Vec<Pending>,
    /// requested but already at the repo's version
    pub current: Vec<String>,
}

pub struct RemovePlan {
    pub records: Vec<PackageRecord>,
}

pub fn plan_install(db: &Db, repo: &impl RepoSource, queries: &[&str], reason: Reason) -> Result<InstallPlan> {
    let index = repo.index()?;
    let mut plan = InstallPlan::default();
    for query in queries {
        let entry = index.find(query).ok_or_else(|| Error::NotFound(format!("no package '{query}' in the repository")))?;
        let info = &entry.package;
        if plan.packages.iter().any(|p| p.manifest.package.id == info.id) {
            continue;
        }
        let old = db.get(&info.id).cloned();
        let current = old.as_ref().is_some_and(|o| {
            o.package.version == info.version && o.package.release == info.release && o.install.archive == entry.sha256
        });
        if current {
            plan.current.push(info.id.clone());
            continue;
        }
        let manifest = read_manifest(repo, &entry.file)?;
        if manifest.package.id != info.id {
            return Err(Error::Invalid(format!("{} contains {}, not {}", entry.file, manifest.package.id, info.id)));
        }
        let reason = old.as_ref().map_or(reason, |o| o.install.reason);
        plan.packages.push(Pending { manifest, file: entry.file.clone(), sha256: entry.sha256.clone(), old, reason });
    }
    check_install(db, &plan)?;
    Ok(plan)
}

fn check_install(db: &Db, plan: &InstallPlan) -> Result<()> {
    let ids: BTreeSet<&str> = plan.packages.iter().map(|p| p.manifest.package.id.as_str()).collect();
    let incoming: BTreeMap<&str, &str> = plan
        .packages
        .iter()
        .flat_map(|p| p.manifest.package.provides.iter().map(move |s| (s.as_str(), p.manifest.package.id.as_str())))
        .collect();

    for pending in &plan.packages {
        let info = &pending.manifest.package;
        for file in &pending.manifest.files {
            if let Some(owner) = db.owner(&file.path)
                && owner != info.id
            {
                return Err(Error::Conflict(format!("{} from {} is already installed by {owner}", file.path, info.id)));
            }
        }
        for soname in &info.requires {
            if db.provider(soname).is_none() && !incoming.contains_key(soname.as_str()) {
                return Err(Error::Conflict(format!("{} needs {soname}, which nothing installed provides", info.id)));
            }
        }
        for id in &info.depends {
            if db.get(id).is_none() && !ids.contains(id.as_str()) {
                return Err(Error::Conflict(format!("{} depends on {id}, which isn't installed", info.id)));
            }
        }
    }
    Ok(())
}

pub fn plan_remove(db: &Db, queries: &[&str]) -> Result<RemovePlan> {
    let mut records: Vec<PackageRecord> = Vec::new();
    for query in queries {
        let record = db.find(query).ok_or_else(|| Error::NotFound(format!("'{query}' isn't installed")))?;
        if !records.iter().any(|r| r.package.id == record.package.id) {
            records.push(record.clone());
        }
    }

    let removing: BTreeSet<&str> = records.iter().map(|r| r.package.id.as_str()).collect();
    for record in &records {
        let info = &record.package;
        for other in db.records().filter(|o| !removing.contains(o.package.id.as_str())) {
            let needs = other.package.depends.contains(&info.id)
                || other.package.requires.iter().any(|s| info.provides.contains(s));
            if needs {
                return Err(Error::Conflict(format!("{} is required by {}", info.id, other.package.id)));
            }
        }
    }
    drop(removing);
    Ok(RemovePlan { records })
}

fn read_manifest(repo: &impl RepoSource, file: &str) -> Result<Manifest> {
    let header = repo.fetch_range(file, 0, archive::BLOCK)?;
    let head = repo.fetch_range(file, 0, archive::manifest_len(&header)?)?;
    Ok(Archive::parse(&head)?.manifest)
}
