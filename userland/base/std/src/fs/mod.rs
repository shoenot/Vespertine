mod dir;
mod file;

pub use dir::*;
pub use file::*;
use vespertine_abi::{
    AccessRights,
    DirectoryOp,
    FileStat,
    HandleID,
    Invocation, UserID,
};
use vsys::{sys_invoke, sys_remove_dir, sys_rename, sys_unlink};

use super::prelude::alloc::format;
use crate::{
    Error,
    ErrorKind,
    env,
};

pub fn resolve(path: &Path<'_>, rights: AccessRights) -> Result<HandleID, Error> {
    path.validate().map_err(Error::from)?;
    resolve_from(path, env::root(), env::cwd(), rights)
}

pub fn resolve_from(path: &Path<'_>, root: HandleID, cwd: HandleID, rights: AccessRights) -> Result<HandleID, Error> {
    path.validate().map_err(Error::from)?;
    let op = DirectoryOp::Resolve { start: cwd, path_ptr: path.as_str().as_ptr() as usize, path_len: path.as_str().len(), rights };
    sys_invoke(root, &Invocation::Directory(op)).map(HandleID).map_err(|e| {
        let mut err = Error::from(e);
        if err.message.is_empty() {
            err.message = match err.kind {
                ErrorKind::AccessDenied => format!("permission denied resolving '{}'", path.as_str()),
                _ => format!("failed to resolve '{}'", path.as_str()),
            };
        }
        err
    })
}

pub fn stat(path: &Path<'_>) -> Result<FileStat, Error> {
    let handle = resolve(path, AccessRights::new())?;
    let file = File::from_handle(handle);
    file.stat().map_err(|error| error.context(format_args!("cannot stat '{}'", path.as_str())))
}

pub fn link_object(parent: HandleID, name: &str, object: HandleID) -> Result<(), Error> {
    let op = DirectoryOp::Link { name: name.as_ptr() as usize, name_len: name.len(), handle_id: object };
    sys_invoke(parent, &Invocation::Directory(op)).map(|_| ()).map_err(Error::from)
}

fn open_parent<'a>(path: &'a Path<'a>, rights: AccessRights) -> Result<(Dir, &'a str), Error> {
    let (parent, name) = split_parent_name(path)?;
    let dir = Dir::open_with_rights(&parent.as_path(), rights)?;
    Ok((dir, name))
}

pub fn remove_file(path: &Path<'_>) -> Result<(), Error> {
    let context = |error: Error| error.context(format_args!("cannot remove file '{}'", path.as_str()));
    let (parent, name) = open_parent(path, AccessRights::REMOVE).map_err(context)?;

    sys_unlink(parent.handle(), name).map_err(|error| context(error.into()))
}

pub fn remove_dir(path: &Path<'_>) -> Result<(), Error> {
    let context = |error: Error| error.context(format_args!("cannot remove directory '{}'", path.as_str()));
    let (parent, name) = open_parent(path, AccessRights::REMOVE).map_err(context)?;

    sys_remove_dir(parent.handle(), name).map_err(|error| context(error.into()))
}

pub fn rename(from: &Path<'_>, to: &Path<'_>) -> Result<(), Error> {
    let context = |error: Error| {
        error.context(format_args!("cannot rename '{}' to '{}'", from.as_str(), to.as_str()))
    };

    let (source, source_name) = open_parent(from, AccessRights::REMOVE).map_err(context)?;
    let (destination, destination_name) = match open_parent(to, AccessRights::CREATE | AccessRights::REMOVE) {
        Err(error) if error.kind == ErrorKind::AccessDenied => {
            open_parent(to, AccessRights::CREATE).map_err(context)?
        },
        result => result.map_err(context)?,
    };

    sys_rename(source.handle(), destination.handle(), source_name, destination_name)
        .map_err(|error| context(error.into()))
}

pub fn set_permissions(path: &Path<'_>, permissions: Permissions) -> Result<(), Error> {
    let context = |error: Error| {
        error.context(format_args!("cannot set permissions on '{}'", path.as_str()))
    };

    let file = File::open_with_rights(path, AccessRights::MUTATE).map_err(context)?;
    file.set_permissions(permissions).map_err(context)
}

pub fn set_owner(path: &Path<'_>, owner: UserID) -> Result<(), Error> {
    let context = |error: Error| {
        error.context(format_args!("cannot change owner of '{}'", path.as_str()))
    };

    let file = File::open_with_rights(path, AccessRights::MUTATE).map_err(context)?;
    file.set_owner(owner).map_err(context)
}

pub fn remove(path: &Path<'_>) -> Result<(), Error> {
    let context = |error: Error| error.context(format_args!("cannot remove '{}'", path.as_str()));
    let (parent, name) = open_parent(path, AccessRights::REMOVE).map_err(context)?;
    let res = parent.remove_child(name);
    res.map_err(|error| context(error.into()))
}
