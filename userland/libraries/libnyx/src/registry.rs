use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{
    String,
    ToString,
};
use alloc::vec::Vec;

use serde::Serialize;
use toml::value::Datetime;
use vconfig::ConfigError;
use vconfig::manifest::{
    AppManifest,
    parse_manifest,
};

use crate::Error;
use crate::db::Db;
use crate::error::text;
use crate::fs::PackageFs;
use crate::record::{
    PackageRecord,
    render,
};

pub const REGISTRY_INDEX: &str = "/System/Registry/index.toml";
pub const REGISTRY_APPS: &str = "/System/Registry/Applications";

pub fn bundle_of(path: &str) -> Option<&str> {
    let bundle = path.strip_suffix("/manifest.toml")?;
    let name = bundle.strip_prefix("/Programs/")?;
    (name.ends_with(".app") && !name.contains('/')).then_some(bundle)
}

pub fn commands(manifest: &AppManifest) -> BTreeMap<&str, &str> {
    manifest.entrypoints.iter().map(|(name, entry)| (entry.binary.as_str(), name.as_str())).collect()
}

#[derive(Serialize)]
#[serde(rename_all = "kebab-case")]
struct Entry<'a> {
    version: u32,
    application: [Application<'a>; 1],
    installation: Installation,
}

#[derive(Serialize)]
#[serde(rename_all = "kebab-case")]
struct Application<'a> {
    id: &'a str,
    bundle: &'a str,
    default_entrypoint: &'a str,
    aliases: BTreeMap<&'a str, &'a str>,
}

#[derive(Serialize)]
#[serde(rename_all = "kebab-case")]
struct Installation {
    installed_ts: Datetime,
    updated_ts: Datetime,
}

#[derive(Serialize)]
struct Index<'a> {
    version: u32,
    applications: &'a [String],
}

pub fn render_entry(bundle: &str, manifest: &AppManifest, record: &PackageRecord) -> Result<String, ConfigError> {
    let default_entrypoint = match manifest.entrypoints.contains_key("main") {
        true => "main",
        false => manifest
            .entrypoints
            .keys()
            .next()
            .map(String::as_str)
            .ok_or_else(|| ConfigError::invalid(alloc::format!("{} declares no entrypoints", manifest.application.id)))?,
    };
    render(&Entry {
        version: 1,
        application: [Application { id: &manifest.application.id, bundle, default_entrypoint, aliases: commands(manifest) }],
        installation: Installation { installed_ts: record.install.installed_ts.clone(), updated_ts: record.install.updated_ts.clone() },
    })
    .map_err(|e| ConfigError::invalid(e.to_string()))
}

pub fn render_index(ids: &[String]) -> Result<String, ConfigError> {
    render(&Index { version: 1, applications: ids }).map_err(|e| ConfigError::invalid(e.to_string()))
}

pub fn regenerate(fs: &impl PackageFs, db: &Db) -> crate::Result<()> {
    fs.create_dir("/System/Registry")?;
    fs.create_dir(REGISTRY_APPS)?;
    for name in fs.list(REGISTRY_APPS)? {
        fs.remove_file(&format!("{REGISTRY_APPS}/{name}"))?;
    }

    let mut ids = Vec::new();
    let mut claimed = BTreeMap::<String, String>::new();
    for record in db.records() {
        for file in &record.files {
            let Some(bundle) = bundle_of(&file.path) else { continue };
            let bytes = fs.read(&file.path)?;
            let manifest = parse_manifest(text(&file.path, &bytes)?, &file.path)?;
            let id = manifest.application.id.clone();
            for command in commands(&manifest).into_keys() {
                if let Some(other) = claimed.insert(command.into(), id.clone()) {
                    return Err(Error::Conflict(format!("command {command} is claimed by both {other} and {id}")));
                }
            }
            let entry = render_entry(bundle, &manifest, record)?;
            fs.write(&format!("{REGISTRY_APPS}/{id}.toml"), entry.as_bytes())?;
            ids.push(id);
        }
    }
    fs.write(REGISTRY_INDEX, render_index(&ids)?.as_bytes())
}
