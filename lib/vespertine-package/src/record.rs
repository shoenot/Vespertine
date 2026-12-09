use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use serde::{
    Deserialize,
    Serialize,
};
use toml::value::Datetime;
use vconfig::ConfigError;

pub const PACKAGES_DIR: &str = "/System/Packages";
pub const RECORD_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackageMeta {
    pub id: String,
    pub version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackageSource {
    pub package: PackageMeta,
}

/// /System/Packages/<id>.toml
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct PackageRecord {
    pub version: u32,
    pub installed_ts: Datetime,
    pub updated_ts: Datetime,
    /// sonames of the shared libraries this package installs
    #[serde(default)]
    pub provides: Vec<String>,
    /// sonames its ELF files need from other packages
    #[serde(default)]
    pub requires: Vec<String>,
    pub package: PackageMeta,
    #[serde(default, rename = "file")]
    pub files: Vec<FileEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileEntry {
    pub path: String,
    pub size: u64,
    pub sha256: String,
}

pub fn record_path(id: &str) -> String { format!("{PACKAGES_DIR}/{id}.toml") }

pub fn validate_meta(meta: &PackageMeta) -> Result<(), ConfigError> {
    let id = meta.id.as_str();
    if id.is_empty() || id.starts_with('.') || id.contains('/') || id.as_bytes().contains(&0) {
        return Err(ConfigError::invalid(format!("invalid package ID '{id}'")));
    }
    if meta.version.is_empty() {
        return Err(ConfigError::invalid(format!("package {id} has an empty version")));
    }
    Ok(())
}

pub fn parse_source(text: &str, description: &str) -> Result<PackageSource, ConfigError> {
    let source = toml::from_str::<PackageSource>(text)
        .map_err(|error| ConfigError::parse(format!("invalid package metadata {description}: {error:?}")))?;
    validate_meta(&source.package)?;
    Ok(source)
}

pub fn parse_record(text: &str, description: &str) -> Result<PackageRecord, ConfigError> {
    let record = toml::from_str::<PackageRecord>(text)
        .map_err(|error| ConfigError::parse(format!("invalid package record {description}: {error:?}")))?;
    if record.version != RECORD_VERSION {
        return Err(ConfigError::invalid(format!("package record {description} has unsupported version {}", record.version)));
    }
    validate_meta(&record.package)?;
    Ok(record)
}

pub fn render_source(source: &PackageSource) -> Result<String, ConfigError> { render(source) }

pub fn render_record(record: &PackageRecord) -> Result<String, ConfigError> { render(record) }

pub(crate) fn render<T: Serialize>(value: &T) -> Result<String, ConfigError> {
    toml::to_string(value).map_err(|error| ConfigError::invalid(format!("cannot write TOML: {error:?}")))
}

#[cfg(feature = "hash")]
pub fn sha256_hex(bytes: &[u8]) -> String {
    use core::fmt::Write;

    use sha2::{
        Digest,
        Sha256,
    };

    let mut out = String::with_capacity(64);
    for byte in Sha256::digest(bytes) {
        let _ = write!(out, "{byte:02x}");
    }
    out
}
