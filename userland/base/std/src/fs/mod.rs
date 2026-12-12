mod dir;
mod file;

pub use dir::*;
pub use file::*;
use vespertine_abi::{
    AccessRights,
    DirectoryOp,
    FileStat,
    HandleID,
    Invocation,
    ObjectType,
    PathEdit,
    UserID,
};
use vsys::sys_invoke;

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

pub fn open_directory_from(
    path: &Path<'_>,
    root: HandleID,
    cwd: HandleID,
    rights: AccessRights,
    descendant_rights: AccessRights,
) -> Result<HandleID, Error> {
    path.validate().map_err(Error::from)?;
    let op = DirectoryOp::OpenDirectory {
        start: cwd,
        path_ptr: path.as_str().as_ptr() as usize,
        path_len: path.as_str().len(),
        rights,
        descendant_rights,
    };
    sys_invoke(root, &Invocation::Directory(op)).map(HandleID).map_err(Error::from)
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

fn edit_path(path: &Path<'_>, edit: PathEdit) -> Result<usize, Error> {
    path.validate()?;
    let op = DirectoryOp::EditPath { start: env::cwd(), path_ptr: path.as_str().as_ptr() as usize, path_len: path.as_str().len(), edit };
    sys_invoke(env::root(), &Invocation::Directory(op)).map_err(Error::from)
}

pub fn remove_file(path: &Path<'_>) -> Result<(), Error> {
    edit_path(path, PathEdit::Unlink).map(|_| ()).map_err(|e| e.context(format_args!("cannot remove file '{}'", path)))
}

pub fn remove_dir(path: &Path<'_>) -> Result<(), Error> {
    edit_path(path, PathEdit::RemoveDirectory).map(|_| ()).map_err(|e| e.context(format_args!("cannot remove directory '{}'", path)))
}

pub fn rename(from: &Path<'_>, to: &Path<'_>) -> Result<(), Error> {
    let run = || -> Result<(), Error> {
        from.validate()?;
        to.validate()?;
        let op = DirectoryOp::RenamePath {
            start: env::cwd(),
            from_ptr: from.as_str().as_ptr() as usize,
            from_len: from.as_str().len(),
            to_ptr: to.as_str().as_ptr() as usize,
            to_len: to.as_str().len(),
        };
        sys_invoke(env::root(), &Invocation::Directory(op))?;
        Ok(())
    };
    run().map_err(|e| e.context(format_args!("cannot rename '{}' to '{}'", from, to)))
}

pub fn set_permissions(path: &Path<'_>, permissions: Permissions) -> Result<(), Error> {
    let context = |error: Error| error.context(format_args!("cannot set permissions on '{}'", path.as_str()));

    let file = File::open_with_rights(path, AccessRights::MUTATE).map_err(context)?;
    file.set_permissions(permissions).map_err(context)
}

pub fn set_owner(path: &Path<'_>, owner: UserID) -> Result<(), Error> {
    let context = |error: Error| error.context(format_args!("cannot change owner of '{}'", path.as_str()));

    let file = File::open_with_rights(path, AccessRights::MUTATE).map_err(context)?;
    file.set_owner(owner).map_err(context)
}

pub fn remove(path: &Path<'_>) -> Result<(), Error> {
    if path.as_str().ends_with('/') {
        return remove_dir(path);
    }
    match remove_file(path) {
        Err(error) if error.kind == ErrorKind::IsDirectory => remove_dir(path),
        result => result,
    }
}
pub fn open_typed_from(
    path: &Path<'_>,
    root: HandleID,
    cwd: HandleID,
    rights: AccessRights,
    expected: ObjectType,
) -> Result<HandleID, Error> {
    path.validate().map_err(Error::from)?;
    let op =
        DirectoryOp::OpenTyped { start: cwd, path_ptr: path.as_str().as_ptr() as usize, path_len: path.as_str().len(), rights, expected };

    sys_invoke(root, &Invocation::Directory(op))
        .map(HandleID)
        .map_err(|e| Error::from(e).context(format_args!("opening '{}' as {expected:?} with {rights:?}", path.as_str())))
}
