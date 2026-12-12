use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;

use crate::Result;
use crate::error::text;
use crate::fs::PackageFs;
use crate::record::{
    PACKAGES_DIR,
    PackageRecord,
    parse_record,
};

#[derive(Default)]
pub struct Db {
    records: BTreeMap<String, PackageRecord>,
    owners: BTreeMap<String, String>,
    providers: BTreeMap<String, String>,
}

impl Db {
    pub fn load(fs: &impl PackageFs) -> Result<Self> {
        let mut db = Self::default();
        if fs.kind(PACKAGES_DIR)?.is_none() {
            return Ok(db);
        }
        for name in fs.list(PACKAGES_DIR)? {
            if !name.ends_with(".toml") {
                continue;
            }
            let path = format!("{PACKAGES_DIR}/{name}");
            let bytes = fs.read(&path)?;
            db.insert(parse_record(text(&path, &bytes)?, &path)?);
        }
        Ok(db)
    }

    fn insert(&mut self, record: PackageRecord) {
        let id = &record.package.id;
        for file in &record.files {
            self.owners.insert(file.path.clone(), id.clone());
        }
        for soname in &record.package.provides {
            self.providers.insert(soname.clone(), id.clone());
        }
        self.records.insert(id.clone(), record);
    }

    pub fn get(&self, id: &str) -> Option<&PackageRecord> { self.records.get(id) }

    pub fn find(&self, query: &str) -> Option<&PackageRecord> {
        self.get(query).or_else(|| self.records.values().find(|r| r.package.name == query))
    }

    pub fn records(&self) -> impl Iterator<Item = &PackageRecord> { self.records.values() }

    pub fn owner(&self, path: &str) -> Option<&str> { self.owners.get(path).map(String::as_str) }

    pub fn provider(&self, soname: &str) -> Option<&str> { self.providers.get(soname).map(String::as_str) }
}
