use std::fs::File;
use std::io::{
    ErrorKind,
    Write,
};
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

/// a system's files, below any directory
pub struct RootedFs {
    root: PathBuf,
    /// wait for each file to reach the disk
    sync: bool,
}

impl RootedFs {
    pub fn new(root: impl Into<PathBuf>) -> Self { Self { root: root.into(), sync: false } }

    /// the running system
    pub fn system() -> Self { Self { root: "/".into(), sync: true } }

    fn at(&self, path: &str) -> PathBuf { self.root.join(path.trim_start_matches('/')) }
}

impl PackageFs for RootedFs {
    fn read(&self, path: &str) -> Result<Vec<u8>> { std::fs::read(self.at(path)).map_err(|e| Error::io(path, e)) }

    fn write(&self, path: &str, bytes: &[u8]) -> Result<()> {
        let io = |e| Error::io(path, e);
        // a new file, because writing into the old one would also change its hard links
        match std::fs::remove_file(self.at(path)) {
            Err(e) if e.kind() != ErrorKind::NotFound => return Err(io(e)),
            _ => {},
        }
        let mut file = File::create_new(self.at(path)).map_err(io)?;
        file.write_all(bytes).map_err(io)?;
        if self.sync { file.sync_all().map_err(io) } else { Ok(()) }
    }

    fn create_dir(&self, path: &str) -> Result<()> {
        match self.kind(path)? {
            Some(Kind::Dir) => Ok(()),
            _ => std::fs::create_dir(self.at(path)).map_err(|e| Error::io(path, e)),
        }
    }

    fn hard_link(&self, target: &str, path: &str) -> Result<()> {
        match std::fs::hard_link(self.at(target), self.at(path)) {
            // on Vespertine this takes MUTATE and both names in one binding
            Err(e) if matches!(e.kind(), ErrorKind::Unsupported | ErrorKind::PermissionDenied | ErrorKind::CrossesDevices) => {
                self.write(path, &self.read(target)?)
            },
            result => result.map_err(|e| Error::io(path, e)),
        }
    }

    fn rename(&self, from: &str, to: &str) -> Result<()> { std::fs::rename(self.at(from), self.at(to)).map_err(|e| Error::io(to, e)) }

    fn remove_file(&self, path: &str) -> Result<()> { std::fs::remove_file(self.at(path)).map_err(|e| Error::io(path, e)) }

    fn remove_dir(&self, path: &str) -> Result<()> { std::fs::remove_dir(self.at(path)).map_err(|e| Error::io(path, e)) }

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
        use std::io::{
            Read,
            Seek,
            SeekFrom,
        };
        let io = |e: std::io::Error| Error::io(file, e);
        let mut handle = File::open(self.dir.join(file)).map_err(io)?;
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
