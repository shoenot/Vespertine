use libnyx::Error as PkgError;
use libnyx::host::{
    DirRepo,
    RootedFs,
};
use libnyx::index::REPOSITORY_DIR;
use vstd::{
    Error,
    ErrorKind,
};

pub fn system() -> RootedFs { RootedFs::system() }

pub fn repository() -> DirRepo { DirRepo { dir: REPOSITORY_DIR.into() } }

pub fn pkg_error(error: PkgError) -> Error {
    let kind = match &error {
        PkgError::NotFound(_) => ErrorKind::NotFound,
        PkgError::Invalid(_) => ErrorKind::InvalidArgument,
        PkgError::Conflict(_) => ErrorKind::Application,
        PkgError::Io { .. } => ErrorKind::Io,
    };
    Error::new(kind, error.to_string())
}
