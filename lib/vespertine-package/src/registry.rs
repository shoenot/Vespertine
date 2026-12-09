use alloc::collections::BTreeMap;
use alloc::string::String;

use serde::Serialize;
use toml::value::Datetime;
use vconfig::ConfigError;
use vconfig::manifest::AppManifest;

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
        false => manifest.entrypoints.keys().next().map(String::as_str).ok_or_else(|| {
            ConfigError::invalid(alloc::format!("{} declares no entrypoints", manifest.application.id))
        })?,
    };
    render(&Entry {
        version: 1,
        application: [Application { id: &manifest.application.id, bundle, default_entrypoint, aliases: commands(manifest) }],
        installation: Installation { installed_ts: record.installed_ts.clone(), updated_ts: record.updated_ts.clone() },
    })
}

pub fn render_index(ids: &[String]) -> Result<String, ConfigError> { render(&Index { version: 1, applications: ids }) }
