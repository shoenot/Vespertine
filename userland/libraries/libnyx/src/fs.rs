use alloc::string::String;
use alloc::vec::Vec;

use crate::Result;
use crate::index::Index;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    File,
    Dir,
}

pub trait PackageFs {
    fn read(&self, path: &str) -> Result<Vec<u8>>;
    fn write(&self, path: &str, bytes: &[u8]) -> Result<()>;        // replaces existing file 
    fn create_dir(&self, path: &str) -> Result<()>;                 // existing dirs are fine
    fn hard_link(&self, target: &str, path: &str) -> Result<()>;
    fn rename(&self, from: &str, to: &str) -> Result<()>;           // replaces existing file
    fn remove_file(&self, path: &str) -> Result<()>;
    fn remove_dir(&self, path: &str) -> Result<()>;                 // only empty dirs
    fn kind(&self, path: &str) -> Result<Option<Kind>>;
    fn list(&self, path: &str) -> Result<Vec<String>>;
}

pub trait RepoSource {
    fn index(&self) -> Result<Index>;
    fn fetch(&self, file: &str) -> Result<Vec<u8>>;
    fn fetch_range(&self, file: &str, offset: usize, len: usize) -> Result<Vec<u8>> {
        let bytes = self.fetch(file)?;
        let start = offset.min(bytes.len());
        Ok(bytes[start..(start + len).min(bytes.len())].to_vec())
    }
}
