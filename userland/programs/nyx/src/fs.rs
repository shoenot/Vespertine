use alloc::string::{
    String,
    ToString,
};
use alloc::vec::Vec;
use alloc::{
    format,
    vec,
};

use libnyx::Error as PkgError;
use libnyx::fs::{
    Kind,
    PackageFs,
    RepoSource,
};
use libnyx::index::{
    INDEX_FILE,
    Index,
    REPOSITORY_DIR,
    parse_index,
};
use vstd::fs::{
    self,
    Dir,
    File,
};
use vstd::prelude::{
    Error,
    ErrorKind,
    Path,
};

pub struct VespertineFs;

fn err(path: &str) -> impl Fn(vstd::Error) -> PkgError + '_ { move |e| PkgError::io(path, e) }

impl PackageFs for VespertineFs {
    fn read(&self, path: &str) -> libnyx::Result<Vec<u8>> {
        let file = File::open(&Path::new(path)).map_err(err(path))?;
        let size = file.stat().map_err(err(path))?.size as usize;
        let mut buf = vec![0; size];
        let mut at = 0;
        while at < size {
            match file.read_at(&mut buf[at..], at).map_err(err(path))? {
                0 => break,
                n => at += n,
            }
        }
        buf.truncate(at);
        Ok(buf)
    }

    fn write(&self, path: &str, bytes: &[u8]) -> libnyx::Result<()> {
        if self.kind(path)?.is_some() {
            self.remove_file(path)?;
        }
        let file = File::create(&Path::new(path)).map_err(err(path))?;
        let mut at = 0;
        while at < bytes.len() {
            at += file.write_at(&bytes[at..], at).map_err(err(path))?;
        }
        file.sync().map_err(err(path))
    }

    fn create_dir(&self, path: &str) -> libnyx::Result<()> {
        match self.kind(path)? {
            Some(Kind::Dir) => Ok(()),
            _ => Dir::create_dir(&Path::new(path)).map(|_| ()).map_err(err(path)),
        }
    }

    fn hard_link(&self, target: &str, path: &str) -> libnyx::Result<()> {
        // no link op yet
        let bytes = self.read(target)?;
        self.write(path, &bytes)
    }

    fn rename(&self, from: &str, to: &str) -> libnyx::Result<()> { fs::rename(&Path::new(from), &Path::new(to)).map_err(err(to)) }

    fn remove_file(&self, path: &str) -> libnyx::Result<()> { fs::remove_file(&Path::new(path)).map_err(err(path)) }

    fn remove_dir(&self, path: &str) -> libnyx::Result<()> { fs::remove_dir(&Path::new(path)).map_err(err(path)) }

    fn kind(&self, path: &str) -> libnyx::Result<Option<Kind>> {
        match fs::stat(&Path::new(path)) {
            Ok(stat) if stat.mode & 0o170000 == 0o040000 => Ok(Some(Kind::Dir)),
            Ok(_) => Ok(Some(Kind::File)),
            Err(e) if e.kind == vstd::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(PkgError::io(path, e)),
        }
    }

    fn list(&self, path: &str) -> libnyx::Result<Vec<String>> {
        let dir = Dir::open(&Path::new(path)).map_err(err(path))?;
        dir.list().map_err(err(path))?.map(|e| e.map(|e| e.name).map_err(err(path))).collect()
    }
}

pub struct VespertineRepo;

impl RepoSource for VespertineRepo {
    fn index(&self) -> libnyx::Result<Index> {
        let path = format!("{REPOSITORY_DIR}/{INDEX_FILE}");
        let bytes = VespertineFs.read(&path)?;
        parse_index(core::str::from_utf8(&bytes).map_err(|_| PkgError::Invalid(format!("{path} is not UTF-8")))?)
    }

    fn fetch(&self, file: &str) -> libnyx::Result<Vec<u8>> { VespertineFs.read(&format!("{REPOSITORY_DIR}/{file}")) }

    fn fetch_range(&self, file: &str, offset: usize, len: usize) -> libnyx::Result<Vec<u8>> {
        let path = format!("{REPOSITORY_DIR}/{file}");
        let handle = File::open(&Path::new(&path)).map_err(err(&path))?;
        let mut buf = vec![0; len];
        let mut at = 0;
        while at < len {
            match handle.read_at(&mut buf[at..], offset + at).map_err(err(&path))? {
                0 => break,
                n => at += n,
            }
        }
        buf.truncate(at);
        Ok(buf)
    }
}

pub fn pkg_error(error: PkgError) -> Error {
    let kind = match &error {
        PkgError::NotFound(_) => ErrorKind::NotFound,
        PkgError::Invalid(_) => ErrorKind::InvalidArgument,
        PkgError::Conflict(_) => ErrorKind::Application,
        PkgError::Io { .. } => ErrorKind::Io,
    };
    Error::new(kind, error.to_string())
}
