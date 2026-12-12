use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use serde::{
    Deserialize,
    Serialize,
};

use crate::record::render;
use crate::{
    Error,
    Result,
};

pub const MANIFEST_FORMAT: u32 = 1;
/// first entry of every .nyx
pub const MANIFEST_PATH: &str = "/.NYXPKG";

fn one() -> u32 { 1 }

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackageInfo {
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default = "one")]
    pub release: u32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub depends: Vec<String>,       // package ids needed
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub provides: Vec<String>,      // sonames installed
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub requires: Vec<String>,      // sonames needed from other packages
}

impl PackageInfo {
    pub fn new(id: impl Into<String>, name: impl Into<String>, version: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            version: version.into(),
            release: 1,
            description: String::new(),
            depends: Vec::new(),
            provides: Vec::new(),
            requires: Vec::new(),
        }
    }

    pub fn file_name(&self) -> String { format!("{}-{}-{}.nyx", self.name, self.version, self.release) }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileEntry {
    pub path: String,
    pub size: u64,
    pub sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub format: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dirs: Vec<String>,
    pub package: PackageInfo,
    #[serde(default, rename = "file", skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<FileEntry>,
}

pub fn validate(info: &PackageInfo) -> Result<()> {
    let id = info.id.as_str();
    if id.is_empty() || id.starts_with('.') || id.contains('/') || id.contains('\0') {
        return Err(Error::Invalid(format!("invalid package id '{id}'")));
    }
    let name_ok = !info.name.is_empty()
        && info.name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    if !name_ok {
        return Err(Error::Invalid(format!("{id}: name '{}' must be [a-z0-9-]", info.name)));
    }
    if info.version.is_empty() || info.version.contains('-') || info.version.contains('/') {
        return Err(Error::Invalid(format!("{id}: version '{}' must be non-empty with no '-'", info.version)));
    }
    Ok(())
}

pub fn parse_manifest(text: &str, description: &str) -> Result<Manifest> {
    let manifest: Manifest =
        toml::from_str(text).map_err(|e| Error::Invalid(format!("invalid manifest {description}: {e:?}")))?;
    if manifest.format != MANIFEST_FORMAT {
        return Err(Error::Invalid(format!("{description}: unsupported manifest format {}", manifest.format)));
    }
    validate(&manifest.package)?;
    Ok(manifest)
}

pub fn render_manifest(manifest: &Manifest) -> Result<String> { render(manifest) }
