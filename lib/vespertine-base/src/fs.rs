use alloc::string::String;
use core::fmt;

use vespertine_abi::{
    ACCEPT_ANY,
    ACCEPT_DIRECTORY,
    AccessRights,
    DirectoryOp,
    HandleID,
    Invocation,
    LinkPolicy,
    ObjectType,
    PathOp,
    accept_bit,
};
use vpacket::packet::record::{
    Field,
    decode_fields,
};
use vpacket::packet::{
    CallError,
    CallResult,
    ReplyReader,
};
use vsys::{
    SysError,
    SyscallResult,
    sys_invoke,
};

use crate::{
    Error,
    Socket,
    Handle,
};

/// where path lookups start: absolute paths at 'root', relative ones at 'cwd'
#[derive(Debug, Clone, Copy)]
pub struct PathBase {
    pub root: HandleID,
    pub cwd: HandleID,
}

/// what a path may resolve to, and the rights to hold on it
#[derive(Debug, Clone, Copy)]
pub struct OpenRequest {
    /// accepted object types, as 'accept_bit's
    pub accept: u8,
    pub links: LinkPolicy,
    /// required on anything but a directory
    pub rights: AccessRights,
    /// added to 'rights' where available
    pub optional: AccessRights,
    /// required on a directory
    pub directory_rights: AccessRights,
    /// required on everything below a directory
    pub directory_descendants: AccessRights,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    File,
    Directory,
    Object,
    Symlink,
}

#[derive(Debug, Clone)]
pub struct DirEntry {
    pub name: String,
    pub kind: EntryKind,
}

pub struct ReadDir {
    replies: ReplyReader<Socket>,
}

impl OpenRequest {
    pub fn links(mut self, links: LinkPolicy) -> Self {
        self.links = links;
        self
    }

    pub fn any(rights: AccessRights) -> Self {
        Self {
            links: LinkPolicy::Reject,
            accept: ACCEPT_ANY,
            rights,
            optional: AccessRights::new(),
            directory_rights: rights,
            directory_descendants: AccessRights::new(),
        }
    }

    pub fn typed(expected: ObjectType, rights: AccessRights) -> Self { Self { accept: accept_bit(expected), ..Self::any(rights) } }

    pub fn directory(rights: AccessRights, descendants: AccessRights) -> Self {
        Self {
            links: LinkPolicy::Reject,
            accept: ACCEPT_DIRECTORY,
            rights: AccessRights::new(),
            optional: AccessRights::new(),
            directory_rights: rights,
            directory_descendants: descendants,
        }
    }
}

impl PathBase {
    pub fn open(&self, path: &str, request: OpenRequest) -> SyscallResult<Handle> {
        let op = DirectoryOp::OpenAny {
            start: self.cwd,
            path_ptr: path.as_ptr() as usize,
            path_len: path.len(),
            accept: request.accept,
            links: request.links,
            rights: request.rights,
            optional: request.optional,
            directory_rights: request.directory_rights,
            directory_descendants: request.directory_descendants,
        };
        invoke(self.root, op).map(owned)
    }

    pub fn symlink(&self, target: &str, path: &str) -> SyscallResult<()> {
        let op = DirectoryOp::Symlink {
            start: self.cwd,
            target_ptr: target.as_ptr() as usize,
            target_len: target.len(),
            path_ptr: path.as_ptr() as usize,
            path_len: path.len(),
        };
        invoke(self.root, op).map(drop)
    }

    pub fn canonicalize(&self, path: &str, buffer: &mut [u8]) -> SyscallResult<usize> {
        let op = DirectoryOp::Canonicalize {
            start: self.cwd,
            path_ptr: path.as_ptr() as usize,
            path_len: path.len(),
            buffer_ptr: buffer.as_mut_ptr() as usize,
            buffer_len: buffer.len(),
        };
        invoke(self.root, op)
    }

    pub fn create_file(&self, path: &str) -> SyscallResult<Handle> { self.edit(path, PathOp::CreateFile).map(owned) }

    pub fn create_target(&self, path: &str) -> SyscallResult<Handle> { self.edit(path, PathOp::CreateTarget).map(owned) }

    pub fn create_dir(&self, path: &str) -> SyscallResult<Handle> { self.edit(path, PathOp::CreateDirectory).map(owned) }

    pub fn remove_file(&self, path: &str) -> SyscallResult<()> { self.edit(path, PathOp::Unlink).map(drop) }

    pub fn remove_dir(&self, path: &str) -> SyscallResult<()> { self.edit(path, PathOp::RemoveDirectory).map(drop) }

    pub fn rename(&self, from: &str, to: &str) -> SyscallResult<()> {
        let op = DirectoryOp::RenamePath {
            start: self.cwd,
            from_ptr: from.as_ptr() as usize,
            from_len: from.len(),
            to_ptr: to.as_ptr() as usize,
            to_len: to.len(),
        };
        invoke(self.root, op).map(drop)
    }

    fn edit(&self, path: &str, edit: PathOp) -> SyscallResult<usize> {
        invoke(self.root, DirectoryOp::EditPath { start: self.cwd, path_ptr: path.as_ptr() as usize, path_len: path.len(), edit })
    }

    /// fails with AlreadyExists 
    pub fn rename_new(&self, from: &str, to: &str) -> SyscallResult<()> {
        let op = DirectoryOp::RenamePathNew {
            start: self.cwd,
            from_ptr: from.as_ptr() as usize,
            from_len: from.len(),
            to_ptr: to.as_ptr() as usize,
            to_len: to.len(),
        };
        invoke(self.root, op).map(drop)
    }

    /// takes READ, WRITE and MUTATE on 'from'
    pub fn hard_link(&self, from: &str, to: &str) -> SyscallResult<()> {
        let op = DirectoryOp::LinkPath {
            start: self.cwd,
            from_ptr: from.as_ptr() as usize,
            from_len: from.len(),
            to_ptr: to.as_ptr() as usize,
            to_len: to.len(),
        };
        invoke(self.root, op).map(drop)
    }
}

/// opens a relative path that cannot leave 'dir'
pub fn open_beneath(dir: HandleID, path: &str, rights: AccessRights, descendant_rights: AccessRights) -> SyscallResult<Handle> {
    let op = DirectoryOp::OpenBeneath { path_ptr: path.as_ptr() as usize, path_len: path.len(), rights, descendant_rights };
    invoke(dir, op).map(owned)
}

pub fn link(dir: HandleID, name: &str, object: HandleID) -> SyscallResult<()> {
    invoke(dir, DirectoryOp::Link { name: name.as_ptr() as usize, name_len: name.len(), handle_id: object }).map(drop)
}

pub fn unlink(dir: HandleID, name: &str) -> SyscallResult<()> {
    invoke(dir, DirectoryOp::Unlink { name: name.as_ptr() as usize, name_len: name.len() }).map(drop)
}

pub fn watch(dir: HandleID) -> SyscallResult<Handle> { invoke(dir, DirectoryOp::Watch).map(owned) }

pub fn read_dir(dir: HandleID) -> Result<ReadDir, Error> {
    let request_id = 1;
    let (source, sink) = Socket::new_pair()?;
    invoke(dir, DirectoryOp::List { offset: 0, sink: sink.handle(), request_id })?;
    Ok(ReadDir { replies: ReplyReader::new(source, request_id) })
}

impl Iterator for ReadDir {
    type Item = Result<DirEntry, Error>;

    fn next(&mut self) -> Option<Self::Item> {
        match self.replies.next_item() {
            Ok(item) => item.map(|item| decode_entry(&item)),
            Err(error) => Some(Err(match error {
                CallError::Io(error) => error,
                CallError::Protocol(error) => error.into(),
                CallError::Remote { code, .. } => SysError::from_raw(code.get() as usize).into(),
                CallError::Closed => SysError::BrokenPipe.into(),
            })),
        }
    }
}

impl fmt::Display for EntryKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::File => "file",
            Self::Directory => "directory",
            Self::Object => "object",
            Self::Symlink => "symlink",
        })
    }
}

fn invoke(dir: HandleID, op: DirectoryOp) -> SyscallResult<usize> { sys_invoke(dir, &Invocation::Directory(op)) }

fn owned(id: usize) -> Handle { Handle::from_id(HandleID(id)) }

fn decode_entry(item: &CallResult) -> Result<DirEntry, Error> {
    let invalid = |message: &str| Error::Packet(vpacket::Error::invalid_encoding(message.into()));

    let schema = item.schema().ok_or_else(|| invalid("expected a directory record"))?;
    if schema.name != "vespertine.os.DirEntry" || schema.version != 1 {
        return Err(invalid("unsupported directory record"));
    }

    let mut name = None;
    let mut kind = None;
    for ((key, _), value) in schema.fields.iter().zip(decode_fields(schema, item.bytes())?) {
        match (key.as_str(), value) {
            ("name", Field::Text(text)) => name = Some(String::from(text)),
            ("kind", Field::Number(1)) => kind = Some(EntryKind::Directory),
            ("kind", Field::Number(2)) => kind = Some(EntryKind::File),
            ("kind", Field::Number(4)) => kind = Some(EntryKind::Symlink),
            ("kind", Field::Number(_)) => kind = Some(EntryKind::Object),
            _ => {},
        }
    }

    Ok(DirEntry {
        name: name.ok_or_else(|| invalid("missing directory entry name"))?,
        kind: kind.ok_or_else(|| invalid("missing directory entry kind"))?,
    })
}
