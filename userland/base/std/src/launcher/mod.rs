extern crate alloc;

mod builder;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::mem::ManuallyDrop;

use vespertine_abi::app::launcher::*;
use vespertine_abi::tag::CAP_LAUNCHER_CONNECT;
use vespertine_abi::{
    AccessRights,
    CapabilityGrant,
    HandleID,
};
use vsys::sys_close;

use crate::fs::{
    Dir,
    Path,
    open_directory_from,
    resolve_from,
};
use crate::packet::{
    CallError,
    ServiceClient,
};
use crate::portal::{
    self,
    PortalOfferId,
    accept_handle,
    offer_handle,
    offer_handle_with_descendants,
    revoke_offer,
};
use crate::socket::Socket;
use crate::task_group::TaskGroup;
use crate::{
    Error,
    ErrorKind,
    Process,
    env,
};

pub use builder::{
    AsHandle,
    Exec,
    Program,
    SuspendedProcess,
};
pub use vpacket::launcher::*;

pub struct Launcher {
    session: ServiceClient<Socket>,
}
impl Launcher {
    pub fn connect() -> Result<Self, Error> {
        let grant = env::capability(CAP_LAUNCHER_CONNECT).ok_or_else(|| Error::access_denied("no launcher capability".into()))?;
        let handle = portal::connect(grant.id, CAP_LAUNCHER_CONNECT, AccessRights::READ | AccessRights::WRITE)?;

        Ok(Self { session: ServiceClient::from_transport(Socket::from_handle(handle)) })
    }

    pub fn execute(&mut self, request: ExecuteRequest) -> Result<ExecuteResponse, Error> {
        let argument = request.encode()?;
        match self.session.call(LAUNCHER_EXECUTE_REQUEST, Some(&argument)) {
            Ok(result) => {
                Ok(ExecuteResponse { status: LAUNCHER_STATUS_OK, process_offer: Some(positive(result.as_u64()?)?), message: String::new() })
            },
            Err(CallError::Remote { code, message }) => Ok(ExecuteResponse { status: code.get(), process_offer: None, message }),
            Err(e) => Err(e.into()),
        }
    }

    pub fn offer(&self, handle: HandleID, max_rights: AccessRights) -> Result<PortalOfferId, Error> {
        offer_handle(self.session.session_handle()?, handle, max_rights)
    }

    pub fn accept(&self, offer_id: PortalOfferId, requested_rights: AccessRights) -> Result<HandleID, Error> {
        accept_handle(self.session.session_handle()?, offer_id, requested_rights)
    }

    pub fn revoke(&self, offer_id: PortalOfferId) -> Result<(), Error> { revoke_offer(self.session.session_handle()?, offer_id) }
}

pub fn cwd_rights(below: AccessRights) -> AccessRights { AccessRights::TRAVERSE | AccessRights::LIST | below.directory_operations() }

/// a directory-like handle and exactly the rights held on it
#[derive(Debug, Clone, Copy)]
pub struct Place {
    pub handle: HandleID,
    pub rights: AccessRights,
    pub below: AccessRights,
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
    let path = Path::new(candidate);
    path.validate().map_err(Error::from)?;
    let explicit = |path, place, creatable| Designated { path, place, creatable, explicit: true };

    let below = access.below();
    let as_dir = open_directory_from(&path, root, cwd, cwd_rights(below), below);
    match as_dir {
        Ok(handle) => {
            let view = ManuallyDrop::new(Dir::from_handle(handle)).view_path();
            let view = view.inspect_err(|_| {
                let _ = sys_close(handle);
            })?;
            return Ok(explicit(view, Place { handle, rights: cwd_rights(below), below }, false));
        },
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
    let parent = open_directory_from(&Path::new(parent), root, cwd, AccessRights::TRAVERSE, AccessRights::new())?;
    let parent_path = ManuallyDrop::new(Dir::from_handle(parent)).view_path();
    let _ = sys_close(parent);
    let view = join(&parent_path?, name);

    let rights = access.file();
    match resolve_from(&path, root, cwd, rights) {
        Ok(handle) => Ok(explicit(view, Place { handle, rights, below: AccessRights::new() }, false)),
        // a directory we lack the rights for says more than the file attempt does
        Err(error) => Err(match as_dir {
            Err(dir) if dir.kind == ErrorKind::AccessDenied => dir,
            _ => error,
        }),
    }
}

fn designate_one(candidate: &str, root: HandleID, cwd: HandleID) -> Option<Designated> {
    let path = Path::new(candidate);
    path.validate().ok()?;

    // directories: the strongest delegable rights the view allows, then read-only, then none
    let ceiling = env::root_descendant_rights();
    let read = AccessRights::READ | AccessRights::TRAVERSE | AccessRights::LIST;
    for below in [ceiling, ceiling & read, AccessRights::new()] {
        match open_directory_from(&path, root, cwd, cwd_rights(below), below) {
            Ok(handle) => {
                let view = ManuallyDrop::new(Dir::from_handle(handle)).view_path();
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
            Err(error) if error.kind == ErrorKind::NotFound => return designate_creatable(candidate, root, cwd),
            // not a directory: try it as a file below
            Err(_) => break,
        }
    }

    // files and other objects: the view path is the parent's plus the name
    let (parent, name) = split_name(candidate)?;
    let parent = open_directory_from(&Path::new(parent), root, cwd, AccessRights::TRAVERSE, AccessRights::new()).ok()?;
    let parent_path = ManuallyDrop::new(Dir::from_handle(parent)).view_path();
    let _ = sys_close(parent);
    let view = join(&parent_path.ok()?, name);

    for rights in [AccessRights::READ | AccessRights::WRITE, AccessRights::READ, AccessRights::WRITE] {
        match resolve_from(&path, root, cwd, rights) {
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
    let handle = open_directory_from(&Path::new(parent), root, cwd, rights, below).ok()?;
    let Ok(parent_path) = ManuallyDrop::new(Dir::from_handle(handle)).view_path() else {
        let _ = sys_close(handle);
        return None;
    };
    Some(Designated { path: join(&parent_path, name), place: Place { handle, rights, below }, creatable: true, explicit: false })
}
