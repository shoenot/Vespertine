use core::fmt::Display;
use alloc::vec;

use vespertine_abi::{
    AccessRights,
    DirectoryOp,
    FileStat,
    HandleID,
    Invocation,
};
use vpacket::packet::record::{
    Field,
    decode_fields,
};
use vsys::{
    sys_close, sys_invoke, sys_remove_dir, sys_stat, sys_unlink, sys_view_path
};

use crate::{Error, ErrorKind};
use crate::fs::{
    Path,
    resolve,
};
use crate::packet::{
    CallResult,
    ReplyReader,
    kernel_reply_error,
};
use crate::socket::Socket;

extern crate alloc;

use alloc::string::String;

pub struct Dir(HandleID);

#[repr(C)]
pub struct DirEntry {
    pub name: String,
    pub kind: EntryKind,
}

impl Display for DirEntry {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self.kind {
            EntryKind::File => write!(f, "{}", self.name),
            EntryKind::Directory => write!(f, "{}/", self.name),
            EntryKind::Object => write!(f, "*{}*", self.name),
        }
    }
}

impl PartialEq<&str> for DirEntry {
    fn eq(&self, other: &&str) -> bool { self.name == *other }
}

#[repr(C)]
pub enum EntryKind {
    File,
    Directory,
    Object,
}

impl Display for EntryKind {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::File => write!(f, "file"),
            Self::Directory => write!(f, "directory"),
            Self::Object => write!(f, "object"),
        }
    }
}

pub struct ReadDir {
    replies: ReplyReader<Socket>,
    finished: bool,
}

fn decode_dir_entry(value: &CallResult) -> Result<DirEntry, Error> {
    let schema = value.schema().ok_or_else(|| Error::invalid_encoding("expected directory record".into()))?;
    if schema.name != "vespertine.os.DirEntry" || schema.version != 1 {
        return Err(Error::invalid_encoding("unsupported directory record".into()));
    }

    let fields = decode_fields(schema, value.bytes())?;
    let mut name = None;
    let mut kind = None;
    for ((key, _), value) in schema.fields.iter().zip(fields) {
        match (key.as_str(), value) {
            ("name", Field::Text(text)) => name = Some(String::from(text)),
            ("kind", Field::Number(number)) => {
                kind = Some(match number {
                    1 => EntryKind::Directory,
                    2 => EntryKind::File,
                    _ => EntryKind::Object,
                })
            },
            _ => {},
        }
    }

    Ok(DirEntry {
        name: name.ok_or_else(|| Error::invalid_encoding("missing directory entry name".into()))?,
        kind: kind.ok_or_else(|| Error::invalid_encoding("missing directory entry kind".into()))?,
    })
}

impl Iterator for ReadDir {
    type Item = Result<DirEntry, Error>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.finished {
            return None;
        }

        let result = self.replies.next_item().map_err(kernel_reply_error).and_then(|item| item.as_ref().map(decode_dir_entry).transpose());
        if !matches!(&result, Ok(Some(_))) {
            self.finished = true;
        }
        result.transpose()
    }
}

impl Dir {
    pub fn open(path: &Path<'_>) -> Result<Self, Error> { Self::open_with_rights(path, AccessRights::LIST | AccessRights::TRAVERSE) }

    pub fn open_with_rights(path: &Path<'_>, rights: AccessRights) -> Result<Self, Error> {
        resolve(path, rights).map(Dir).map_err(|error| error.context(format_args!("cannot open directory '{}'", path.as_str())))
    }

    pub fn handle(&self) -> HandleID { self.0 }

    pub fn from_handle(handle: HandleID) -> Self { Dir(handle) }

    pub fn list(&self) -> Result<ReadDir, Error> {
        let (read_end, write_end) = Socket::new_pair()?;
        let request_id = 1;
        let op = DirectoryOp::List { offset: 0, sink: write_end.handle(), request_id };
        sys_invoke(self.0, &Invocation::Directory(op)).map_err(Error::from)?;
        write_end.close();
        Ok(ReadDir { replies: ReplyReader::new(read_end, request_id), finished: false })
    }

    pub fn export_tree(&self, rights: AccessRights, descendant_rights: AccessRights) -> Result<crate::volume::SubtreeGrant, Error> {
        let op = DirectoryOp::ExportTree { rights, descendant_rights };
        let id = sys_invoke(self.0, &Invocation::Directory(op))?;
        Ok(crate::volume::SubtreeGrant(HandleID(id)))
    }

    pub fn open_beneath(
        &self, path: &Path<'_>, rights: AccessRights, descendant_rights: AccessRights,
    ) -> Result<HandleID, Error> {
        path.validate().map_err(Error::from)?;
        let op = DirectoryOp::OpenBeneath {
            path_ptr: path.as_str().as_ptr() as usize,
            path_len: path.as_str().len(),
            rights, descendant_rights,
        };
        sys_invoke(self.0, &Invocation::Directory(op)).map(HandleID).map_err(Error::from)
    }

    pub fn subdir(&self, name: &str) -> Result<Dir, Error> {
        if name.contains('/') || matches!(name, "." | "..") {
            return Err(Error::invalid_argument("expected a child name".into()));
        }
        self.open_beneath(&Path::new(name), AccessRights::TRAVERSE, AccessRights::new())
            .map(Self::from_handle)
    }

    pub fn lookup(&self, name: &str) -> Result<HandleID, Error> {
        let op = DirectoryOp::Lookup { name: name.as_ptr() as usize, name_len: name.len() };
        let handle = sys_invoke(self.0, &Invocation::Directory(op)).map_err(Error::from)?;
        Ok(HandleID(handle))
    }

    pub fn create_dir(path: &Path<'_>) -> Result<Self, Error> {
        let context = |error: Error| error.context(format_args!("cannot create directory '{}'", path.as_str()));

        super::edit_path(path, vespertine_abi::PathEdit::CreateDirectory)
            .map(|id| Dir::from_handle(HandleID(id))).map_err(context)
    }

    pub fn remove(path: &Path<'_>) -> Result<(), Error> {
        super::remove_file(path)
    }

    pub fn stat(&self) -> Result<FileStat, Error> {
        let mut stat = FileStat::zeroed();
        sys_stat(self.handle(), &mut stat)?;
        Ok(stat)
    }

    pub fn remove_child(&self, name: &str) -> Result<(), Error> {
        match sys_unlink(self.handle(), name).map_err(Error::from) {
            Err(e) if e.kind == ErrorKind::IsDirectory => self.remove_child_dir(name),
            result => result.map_err(Error::from),
        }
    }

    pub fn remove_child_dir(&self, name: &str) -> Result<(), Error> {
        sys_remove_dir(self.handle(), name).map_err(Error::from)
    }

    pub fn view_path(&self) -> Result<String, Error> {
        let mut buffer = vec![0u8; 4096];
        let len = sys_view_path(self.0, &mut buffer)?;
        buffer.truncate(len);
        String::from_utf8(buffer.into()).map_err(|_| Error::invalid_encoding("view path is not UTF-8".into()))
    }
}

impl Drop for Dir {
    fn drop(&mut self) { let _ = sys_close(self.0); }
}
