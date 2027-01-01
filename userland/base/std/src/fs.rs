//! Opening and linking things that aren't files, or that another namespace holds.
//! Everything else is in `std::fs`.

pub use vespertine_abi::LinkPolicy;
use vespertine_abi::{
    AccessRights,
    HandleID,
    ObjectType,
};
use vespertine_base::fs::{link, unlink};
pub use vespertine_base::fs::open_beneath;
pub use vespertine_base::fs::{
    OpenRequest,
    PathBase,
    read_dir,
    watch,
};
use vsys::sys_view_path;

use crate::{
    Error, StdResult, env,
};

const PATH_MAX: usize = 4096;

pub fn resolve(path: &str, rights: AccessRights) -> StdResult<HandleID> { 
    resolve_from(path, env::root(), env::cwd(), rights) 
}

pub fn resolve_from(path: &str, root: HandleID, cwd: HandleID, rights: AccessRights) -> StdResult<HandleID> {
    open_from(path, root, cwd, OpenRequest::any(rights))
        .map_err(|error| error.context(format_args!("cannot open '{path}'")))
}

pub fn open_typed_from(
    path: &str,
    root: HandleID,
    cwd: HandleID,
    rights: AccessRights,
    expected: ObjectType,
) -> StdResult<HandleID> {
    open_from(path, root, cwd, OpenRequest::typed(expected, rights))
        .map_err(|error| error.context(format_args!("cannot open '{path}' as {expected:?} with {rights:?}")))
}

pub fn open_directory_from(
    path: &str,
    root: HandleID,
    cwd: HandleID,
    rights: AccessRights,
    descendant_rights: AccessRights,
) -> StdResult<HandleID> {
    open_from(path, root, cwd, OpenRequest::directory(rights, descendant_rights))
}

/// links are refused unless it says otherwise
pub fn open_from(path: &str, root: HandleID, cwd: HandleID, request: OpenRequest) -> StdResult<HandleID> {
    Ok(PathBase { root, cwd }.open(path, request)?.into_id())
}

pub fn link_object(parent: HandleID, name: &str, object: HandleID) -> StdResult<()> {
    Ok(link(parent, name, object)?)
}

pub fn unlink_object(parent: HandleID, name: &str) -> StdResult<()> {
    Ok(unlink(parent, name)?)
}

/// where `dir` is in its own namespace
pub fn view_path(dir: HandleID) -> StdResult<String> {
    let mut buffer = vec![0; PATH_MAX];
    let len = sys_view_path(dir, &mut buffer)?;
    buffer.truncate(len);
    String::from_utf8(buffer).map_err(|_| Error::invalid_encoding("view path is not UTF-8".into()))
}


