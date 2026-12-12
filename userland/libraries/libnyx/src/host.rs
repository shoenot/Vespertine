use std::io::ErrorKind;
use std::path::PathBuf;

use crate::db::Db;
use crate::fs::{
    Kind,
    PackageFs,
    RepoSource,
};
use crate::index::{
    INDEX_FILE,
    Index,
    parse_index,
};
use crate::plan::plan_install;
use crate::record::Reason;
use crate::{
    Datetime,
    Error,
    Result,
    commit,
};

pub struct RootedFs {
    root: PathBuf,
}

impl RootedFs {
    pub fn new(root: impl Into<PathBuf>) -> Self { Self { root: root.into() } }

    fn at(&self, path: &str) -> PathBuf { self.root.join(path.trim_start_matches('/')) }
}

impl PackageFs for RootedFs {
    fn read(&self, path: &str) -> Result<Vec<u8>> { std::fs::read(self.at(path)).map_err(|e| Error::io(path, e)) }

    fn write(&self, path: &str, bytes: &[u8]) -> Result<()> {
        std::fs::write(self.at(path), bytes).map_err(|e| Error::io(path, e))
    }

    fn create_dir(&self, path: &str) -> Result<()> {
        match std::fs::create_dir(self.at(path)) {
            Err(e) if e.kind() == ErrorKind::AlreadyExists && self.at(path).is_dir() => Ok(()),
            result => result.map_err(|e| Error::io(path, e)),
        }
    }

    fn hard_link(&self, target: &str, path: &str) -> Result<()> {
        std::fs::hard_link(self.at(target), self.at(path)).map_err(|e| Error::io(path, e))
    }

    fn rename(&self, from: &str, to: &str) -> Result<()> {
        std::fs::rename(self.at(from), self.at(to)).map_err(|e| Error::io(to, e))
    }

    fn remove_file(&self, path: &str) -> Result<()> {
        std::fs::remove_file(self.at(path)).map_err(|e| Error::io(path, e))
    }

    fn remove_dir(&self, path: &str) -> Result<()> {
        std::fs::remove_dir(self.at(path)).map_err(|e| Error::io(path, e))
    }

    fn kind(&self, path: &str) -> Result<Option<Kind>> {
        match std::fs::symlink_metadata(self.at(path)) {
            Ok(m) => Ok(Some(if m.is_dir() { Kind::Dir } else { Kind::File })),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(Error::io(path, e)),
        }
    }

    fn list(&self, path: &str) -> Result<Vec<String>> {
        let mut names = Vec::new();
        for entry in std::fs::read_dir(self.at(path)).map_err(|e| Error::io(path, e))? {
            let name = entry.map_err(|e| Error::io(path, e))?.file_name();
            names.push(name.into_string().map_err(|_| Error::Invalid(format!("non-UTF-8 name in {path}")))?);
        }
        names.sort();
        Ok(names)
    }
}

pub struct DirRepo {
    pub dir: PathBuf,
}

impl RepoSource for DirRepo {
    fn index(&self) -> Result<Index> {
        let path = self.dir.join(INDEX_FILE);
        match std::fs::read_to_string(&path) {
            Ok(text) => parse_index(&text),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(Index::default()),
            Err(e) => Err(Error::io(&path.display().to_string(), e)),
        }
    }

    fn fetch(&self, file: &str) -> Result<Vec<u8>> { std::fs::read(self.dir.join(file)).map_err(|e| Error::io(file, e)) }

    fn fetch_range(&self, file: &str, offset: usize, len: usize) -> Result<Vec<u8>> {
        use std::io::{Read, Seek, SeekFrom};
        let io = |e: std::io::Error| Error::io(file, e);
        let mut handle = std::fs::File::open(self.dir.join(file)).map_err(io)?;
        handle.seek(SeekFrom::Start(offset as u64)).map_err(io)?;
        let mut buf = Vec::with_capacity(len);
        handle.take(len as u64).read_to_end(&mut buf).map_err(io)?;
        Ok(buf)
    }
}

/// install into a directory tree instead of the running system
pub fn install_into(root: impl Into<PathBuf>, repo: &DirRepo, queries: &[&str], reason: Reason, now: &Datetime) -> Result<()> {
    let fs = RootedFs::new(root);
    let plan = plan_install(&Db::load(&fs)?, repo, queries, reason)?;
    commit::install(&fs, repo, &plan, now)
}

pub fn relink(root: impl Into<PathBuf>) -> Result<usize> {
    let fs = RootedFs::new(root);
    let db = Db::load(&fs)?;
    let mut count = 0;
    for record in db.records() {
        for file in &record.files {
            let Some(target) = &file.link else { continue };
            if fs.kind(&file.path)?.is_some() {
                fs.remove_file(&file.path)?;
            }
            fs.hard_link(target, &file.path)?;
            count += 1;
        }
    }
    Ok(count)
}
