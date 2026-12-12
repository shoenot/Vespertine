use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use serde::{
    Deserialize,
    Serialize,
};
use toml::value::Datetime;

use crate::manifest::{
    FileEntry,
    Manifest,
    PackageInfo,
    validate,
};
use crate::{
    Error,
    Result,
};

pub const PACKAGES_DIR: &str = "/System/Packages";
pub const RECORD_FORMAT: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Reason {
    Explicit,
    Base,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct Install {
    pub reason: Reason,
    pub installed_ts: Datetime,
    pub updated_ts: Datetime,
    #[serde(default)]
    pub archive: String,  // sha256 of the .nyx it came from
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackageRecord {
    pub format: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dirs: Vec<String>,
    pub install: Install,
    pub package: PackageInfo,
    #[serde(default, rename = "file", skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<FileEntry>,
}

impl PackageRecord {
    pub fn new(manifest: Manifest, install: Install) -> Self {
        Self { format: RECORD_FORMAT, dirs: manifest.dirs, install, package: manifest.package, files: manifest.files }
    }
}

pub fn record_path(id: &str) -> String { format!("{PACKAGES_DIR}/{id}.toml") }

pub fn parse_record(text: &str, description: &str) -> Result<PackageRecord> {
    let record: PackageRecord =
        toml::from_str(text).map_err(|e| Error::Invalid(format!("invalid package record {description}: {e:?}")))?;
    if record.format != RECORD_FORMAT {
        return Err(Error::Invalid(format!("{description}: unsupported record format {}", record.format)));
    }
    validate(&record.package)?;
    Ok(record)
}

pub fn render_record(record: &PackageRecord) -> Result<String> { render(record) }

pub(crate) fn render<T: Serialize>(value: &T) -> Result<String> {
    toml::to_string(value).map_err(|e| Error::Invalid(format!("cannot write TOML: {e:?}")))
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
