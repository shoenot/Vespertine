use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use serde::{
    Deserialize,
    Serialize,
};

use crate::manifest::PackageInfo;
use crate::record::render;
use crate::{
    Error,
    Result,
};

pub const REPOSITORY_DIR: &str = "/System/Repository";
pub const INDEX_FILE: &str = "index.toml";
pub const INDEX_FORMAT: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IndexEntry {
    pub file: String,
    pub size: u64,
    pub sha256: String,
    pub package: PackageInfo,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Index {
    pub format: u32,
    #[serde(default, rename = "entry")]
    pub entries: Vec<IndexEntry>,
}

impl Default for Index {
    fn default() -> Self { Self { format: INDEX_FORMAT, entries: Vec::new() } }
}

impl Index {
    pub fn find(&self, query: &str) -> Option<&IndexEntry> {
        self.entries
            .iter()
            .find(|e| e.package.id == query)
            .or_else(|| self.entries.iter().find(|e| e.package.name == query))
    }

    pub fn upsert(&mut self, entry: IndexEntry) -> Option<IndexEntry> {
        let old = self.entries.iter().position(|e| e.package.id == entry.package.id).map(|at| self.entries.remove(at));
        self.entries.push(entry);
        self.entries.sort_by(|a, b| a.package.id.cmp(&b.package.id));
        old
    }
}

pub fn parse_index(text: &str) -> Result<Index> {
    let index: Index = toml::from_str(text).map_err(|e| Error::Invalid(format!("invalid repository index: {e:?}")))?;
    if index.format != INDEX_FORMAT {
        return Err(Error::Invalid(format!("unsupported repository index format {}", index.format)));
    }
    Ok(index)
}

pub fn render_index(index: &Index) -> Result<String> { render(index) }
