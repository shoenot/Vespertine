mod builder;

pub use builder::{
    AsHandle,
    Exec,
    Program,
    Resume,
};
use vespertine_abi::tag::{
    CAP_LAUNCHER_CONNECT,
    CAP_SPAWNER_CONNECT,
};
use vespertine_abi::{
    AccessRights,
    CapabilityGrant,
    HandleID,
};
use vespertine_base::launcher;
use vespertine_base::portal::PortalOfferId;
pub use vespertine_base::process::SuspendedProcess;
pub use vpacket::launcher::*;
use vsys::sys_close;

use crate::event::Event;
use crate::fs::{
    open_directory_from,
    resolve_from,
    view_path,
};
use crate::socket::Socket;
use crate::task_group::TaskGroup;
use crate::{
    Error,
    ErrorKind,
    Handle,
    Process,
    env,
};

pub struct Launcher(launcher::Launcher);
pub struct Spawner(launcher::Spawner);

impl Spawner {
    pub fn connect() -> Result<Self, Error> {
        let grant = env::capability(CAP_SPAWNER_CONNECT).ok_or_else(|| Error::access_denied("no spawn capability".into()))?;
        Ok(Self(launcher::Spawner::connect(grant.id)?))
    }
}

impl From<launcher::Failure> for Error {
    fn from(failure: launcher::Failure) -> Self {
        use launcher::Failure;

        match failure {
            Failure::Native(error) => error.into(),
            Failure::Denied(message) => Self::access_denied(message),
            Failure::NotExecutable(message) => Self::new(ErrorKind::NotExecutable, message),
            Failure::NotFound(message) => Self::not_found(message),
            Failure::InvalidRequest(message) => Self::invalid_argument(message),
            Failure::Other(message) => Self::unknown(message),
        }
    }
}

impl Launcher {
    pub fn connect() -> Result<Self, Error> {
        let grant = env::capability(CAP_LAUNCHER_CONNECT).ok_or_else(|| Error::access_denied("no launcher capability".into()))?;
        Ok(Self(launcher::Launcher::connect(grant.id)?))
    }

    pub fn execute(&mut self, request: ExecuteRequest) -> Result<ExecuteResponse, Error> { self.0.execute(request).map_err(Error::from) }

    pub fn offer(&self, handle: HandleID, max_rights: AccessRights) -> Result<PortalOfferId, Error> {
        self.0.offer(handle, max_rights).map_err(Error::from)
    }

    pub fn accept(&self, offer_id: PortalOfferId, requested_rights: AccessRights) -> Result<Handle, Error> {
        self.0.accept(offer_id, requested_rights).map_err(Error::from)
    }

    pub fn revoke(&self, offer_id: PortalOfferId) -> Result<(), Error> { self.0.revoke(offer_id).map_err(Error::from) }
}

pub fn cwd_rights(below: AccessRights) -> AccessRights { AccessRights::TRAVERSE | AccessRights::LIST | below.directory_operations() }

/// a directory-like handle and exactly the rights held on it
#[derive(Debug, Clone, Copy)]
pub struct Place {
    pub handle: HandleID,
    pub rights: AccessRights,
    pub below: AccessRights,
}

impl From<Place> for launcher::Place {
    fn from(place: Place) -> Self { Self { handle: place.handle, rights: place.rights, below: place.below } }
}

impl Place {
    pub fn root() -> Self { Self { handle: env::root(), rights: env::root_rights(), below: env::root_descendant_rights() } }

    pub fn cwd() -> Self { Self { handle: env::cwd(), rights: env::cwd_rights(), below: env::cwd_descendant_rights() } }
}

/// a path resolved from an argument, holding the handle it will be offered with
pub struct Designated {
    pub path: String,
    pub place: Place,
    pub creatable: bool,
    pub explicit: bool,
}

impl Drop for Designated {
    fn drop(&mut self) { let _ = sys_close(self.place.handle); }
}

/// resolve every argument (and the value of `key=value` arguments) that names something in the caller's view.
/// over-approximates on purpose: the launcher keeps only what the app's [arguments] grant allows, and the user typed every one of these
pub fn designate(args: &[String], root: HandleID, cwd: HandleID) -> Vec<Designated> {
    let mut found: Vec<Designated> = Vec::new();
    for arg in args {
        let value = arg.split_once('=').map(|(_, value)| value);
        for candidate in core::iter::once(arg.as_str()).chain(value) {
            if found.len() >= MAX_DESIGNATED || candidate.is_empty() || candidate == "-" {
                continue;
            }
            if let Some(item) = designate_one(candidate, root, cwd) {
                if !found.iter().any(|existing| existing.path == item.path) {
                    found.push(item);
                }
            }
        }
    }
    found
}

/// what run hands over
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    Read,
    Write,
}

impl Access {
    /// rights on a granted file
    fn file(self) -> AccessRights {
        match self {
            Self::Read => AccessRights::READ,
            Self::Write => AccessRights::READ | AccessRights::WRITE,
        }
    }

    /// rights below a granted directory
    fn below(self) -> AccessRights {
        let read = AccessRights::TRAVERSE | AccessRights::LIST | AccessRights::READ;
        match self {
            Self::Read => read,
            Self::Write => read | AccessRights::WRITE | AccessRights::CREATE | AccessRights::REMOVE,
        }
    }
}

/// hand `path` to the next launch with exactly `access`, for the shell's `run`.
/// unlike designate this fails loudly because the user asked for these rights by name
pub fn grant(candidate: &str, access: Access, root: HandleID, cwd: HandleID) -> Result<Designated, Error> {
    let explicit = |path, place, creatable| Designated { path, place, creatable, explicit: true };

    let below = access.below();
    let as_dir = open_directory_from(candidate, root, cwd, cwd_rights(below), below);
    match as_dir {
        Ok(handle) => {
            let view = view_path(handle);
            let view = view.inspect_err(|_| {
                let _ = sys_close(handle);
            })?;
            return Ok(explicit(view, Place { handle, rights: cwd_rights(below), below }, false));
        },
        Err(error) if error.kind == ErrorKind::SymlinkLoop => return Err(error),
        Err(ref error) if error.kind == ErrorKind::NotFound => {
            if access != Access::Write {
                return Err(Error::not_found(format!("'{candidate}' doesn't exist")));
            }
            let mut slot =
                designate_creatable(candidate, root, cwd).ok_or_else(|| Error::access_denied(format!("cannot create '{candidate}'")))?;
            slot.explicit = true;
            return Ok(slot);
        },
        // not a directory, or not one we can open like this: try it as a file
        Err(_) => {},
    }

    let (parent, name) = split_name(candidate).ok_or_else(|| Error::invalid_argument(format!("cannot grant '{candidate}'")))?;
    let parent = open_directory_from(parent, root, cwd, AccessRights::TRAVERSE, AccessRights::new())?;
    let parent_path = view_path(parent);
    let _ = sys_close(parent);
    let view = join(&parent_path?, name);

    let rights = access.file();
    match resolve_from(candidate, root, cwd, rights) {
        Ok(handle) => Ok(explicit(view, Place { handle, rights, below: AccessRights::new() }, false)),
        // a directory we lack the rights for says more than the file attempt does
        Err(error) => Err(match as_dir {
            Err(dir) if dir.kind == ErrorKind::AccessDenied => dir,
            _ => error,
        }),
    }
}

fn designate_one(candidate: &str, root: HandleID, cwd: HandleID) -> Option<Designated> {
    // directories: the strongest delegable rights the view allows, then read-only, then none
    let ceiling = env::root_descendant_rights();
    let read = AccessRights::READ | AccessRights::TRAVERSE | AccessRights::LIST;
    for below in [ceiling, ceiling & read, AccessRights::new()] {
        match open_directory_from(candidate, root, cwd, cwd_rights(below), below) {
            Ok(handle) => {
                let view = view_path(handle);
                return match view {
                    Ok(path) => Some(Designated {
                        path,
                        place: Place { handle, rights: cwd_rights(below), below },
                        creatable: false,
                        explicit: false,
                    }),
                    Err(_) => {
                        let _ = sys_close(handle);
                        None
                    },
                };
            },
            Err(error) if error.kind == ErrorKind::AccessDenied => continue,
            Err(error) if error.kind == ErrorKind::SymlinkLoop => return None,
            Err(error) if error.kind == ErrorKind::NotFound => return designate_creatable(candidate, root, cwd),
            // not a directory: try it as a file below
            Err(_) => break,
        }
    }

    // files and other objects: the view path is the parent's plus the name
    let (parent, name) = split_name(candidate)?;
    let parent = open_directory_from(parent, root, cwd, AccessRights::TRAVERSE, AccessRights::new()).ok()?;
    let parent_path = view_path(parent);
    let _ = sys_close(parent);
    let view = join(&parent_path.ok()?, name);

    for rights in [AccessRights::READ | AccessRights::WRITE, AccessRights::READ, AccessRights::WRITE] {
        match resolve_from(candidate, root, cwd, rights) {
            Ok(handle) => {
                return Some(Designated {
                    path: view,
                    place: Place { handle, rights, below: AccessRights::new() },
                    creatable: false,
                    explicit: false,
                });
            },
            Err(error) if error.kind == ErrorKind::AccessDenied => continue,
            Err(_) => return None,
        }
    }
    None
}

/// `candidate` as (parent path, name), or None for names that can't be bound
fn split_name(candidate: &str) -> Option<(&str, &str)> {
    let (parent, name) = match candidate.rsplit_once('/') {
        Some(("", name)) => ("/", name),
        Some(split) => split,
        None => (".", candidate),
    };
    (!name.is_empty() && name != "." && name != "..").then_some((parent, name))
}

fn join(parent: &str, name: &str) -> String { if parent == "/" { format!("/{name}") } else { format!("{parent}/{name}") } }

/// a name that doesn't exist yet: offer its parent with just enough to create it.
/// fails quietly if the caller couldn't create there itself
fn designate_creatable(candidate: &str, root: HandleID, cwd: HandleID) -> Option<Designated> {
    let (parent, name) = split_name(candidate)?;
    let (rights, below) = (AccessRights::TRAVERSE | AccessRights::CREATE, AccessRights::READ | AccessRights::WRITE);
    let handle = open_directory_from(parent, root, cwd, rights, below).ok()?;
    let Ok(parent_path) = view_path(handle) else {
        let _ = sys_close(handle);
        return None;
    };
    Some(Designated { path: join(&parent_path, name), place: Place { handle, rights, below }, creatable: true, explicit: false })
}
