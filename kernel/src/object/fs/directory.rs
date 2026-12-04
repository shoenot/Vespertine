use alloc::boxed::Box;
use alloc::collections::btree_map::BTreeMap;
use alloc::string::{
    String,
    ToString,
};
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::borrow::Borrow;
use core::str;

use async_trait::async_trait;
use vespertine_abi::op::{
    DirectoryOp,
    FileOp,
};
use vespertine_abi::packet::{
    KIND_ITEM,
    KIND_TYPE_DESCRIPTION,
    TYPE_FIRST_RECORD,
};
use vespertine_abi::DirEntryType;
use vespertine_abi::{
    AccessRights,
    FileStat,
    HandleID,
    Invocation,
    ObjectType,
};
use vpacket::packet::record::{
    Field,
    NUMBER,
    TEXT,
    encode_description,
    encode_record,
};
use vpacket::packet::{
    RecordDescriptor,
    ReplyBody,
    encode_item,
};

use crate::memory::PAGE_SIZE_4K;
use crate::object::help::RightsWrapper;
use crate::object::invoke::output::encode_file_stat;
use crate::object::invoke::{
    InvocationError,
    InvokeContext,
};
use crate::object::ipc::stream::{
    write_list_frame,
    write_list_reply,
};
use crate::object::obj::{
    KernelDirectory,
    KernelObject,
};
use crate::process::current_process;
use crate::sync::RwLock;

pub const FILENAME_LEN_MAX: usize = 254;

const DIR_ENTRY: RecordDescriptor =
    RecordDescriptor { id: TYPE_FIRST_RECORD, name: "vespertine.os.DirEntry", version: 1, fields: &[("name", TEXT), ("kind", NUMBER)] };

#[derive(Debug)]
pub struct Directory {
    tree: RwLock<BTreeMap<Filename, Arc<dyn KernelObject>>>,
}

#[derive(Debug, Eq, PartialEq, PartialOrd, Ord)]
pub struct Filename {
    pub name: Box<str>,
}

impl Borrow<str> for Filename {
    fn borrow(&self) -> &str { &self.name }
}

impl PartialEq<str> for Filename {
    fn eq(&self, other: &str) -> bool { &*self.name == other }
}

impl PartialOrd<str> for Filename {
    fn partial_cmp(&self, other: &str) -> Option<core::cmp::Ordering> { self.name.as_ref().partial_cmp(other) }
}

impl Filename {
    /// Kernel callers must provide a live readable buffer.
    pub unsafe fn from_buffer(ctx: InvokeContext<'_>, ptr: usize, len: usize) -> Result<Self, InvocationError> {
        if len > FILENAME_LEN_MAX {
            return Err(InvocationError::NameTooLong);
        }
        let mut filename = [0u8; FILENAME_LEN_MAX];
        let name_bytes = &mut filename[..len];
        unsafe { ctx.read_buffer(ptr, name_bytes)? };
        Ok(Self { name: Box::from(str::from_utf8(name_bytes)?) })
    }
}

pub fn validate_child_name(name: &str) -> Result<(), InvocationError> {
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.contains('/')
        || name.as_bytes().contains(&0)
    {
        return Err(InvocationError::InvalidArgument);
    }
    if name.len() > FILENAME_LEN_MAX {
        return Err(InvocationError::NameTooLong);
    }
    Ok(())
}

fn register_lookup_result(object: Arc<dyn KernelObject>) -> Result<usize, InvocationError> {
    let proc = current_process().ok_or(InvocationError::InvalidHandle)?;
    Ok(proc.handles.write().insert(object, AccessRights::all()).0)
}

#[async_trait]
impl KernelObject for Directory {
    async fn invoke(&self, invocation: Invocation, calling_rights: AccessRights, ctx: InvokeContext<'_>) -> Result<usize, InvocationError> {
        match invocation {
            Invocation::Directory(DirectoryOp::Link { name, name_len, handle_id }) => {
                calling_rights.err_if_no(AccessRights::CREATE)?;

                let filename = unsafe { Filename::from_buffer(ctx, name, name_len)? };
                let proc = current_process().ok_or(InvocationError::InvalidHandle)?;
                let object = {
                    let handles = proc.handles.read();
                    handles.resolve(handle_id, AccessRights::READ)?
                };

                KernelDirectory::link_child(self, &filename.name, object).await?;
                Ok(0)
            },
            Invocation::Directory(DirectoryOp::Unlink { name, name_len }) => {
                let filename = unsafe { Filename::from_buffer(ctx, name, name_len)? };
                KernelDirectory::unlink_child(self, &filename.name).await?;
                Ok(0)
            },
            Invocation::Directory(DirectoryOp::Lookup { name, name_len }) => {
                let filename = unsafe { Filename::from_buffer(ctx, name, name_len)? };
                let object = KernelDirectory::lookup_child(self, &filename.name).await?;
                register_lookup_result(object)
            },
            Invocation::Directory(DirectoryOp::List { offset, sink, request_id }) => self.list_contents(offset, sink, request_id).await,
            Invocation::File(FileOp::Stat { stat_ptr }) => {
                let stat = FileStat {
                    object_type: ObjectType::Directory as u32,
                    mode: 0x4000 | 0o755,
                    user: 0,
                    _group: 0,
                    inode: self as *const _ as u64,
                    device: 0,
                    size: 0 as u64,
                    block_size: PAGE_SIZE_4K as u32,
                    blocks: 0,
                    nlink: 1,
                    atime_sec: 0,
                    atime_nsec: 0,
                    mtime_sec: 0,
                    mtime_nsec: 0,
                    ctime_sec: 0,
                    ctime_nsec: 0,
                };

                unsafe { ctx.write_buffer(stat_ptr, &encode_file_stat(&stat))? };
                Ok(0)
            },
            _ => Err(InvocationError::UnsupportedOperation),
        }
    }

    fn as_directory(&self) -> Option<&dyn KernelDirectory> { Some(self) }

    fn type_name(&self) -> &'static str { "Directory" }

    fn object_type(&self) -> ObjectType { ObjectType::Directory }
}

#[async_trait]
impl KernelDirectory for Directory {
    async fn lookup_child(&self, name: &str) -> Result<Arc<dyn KernelObject>, InvocationError> {
        validate_child_name(name)?;
        self.tree.read().get(name).cloned().ok_or(InvocationError::PathNotFound)
    }

    async fn link_child(&self, name: &str, object: Arc<dyn KernelObject>) -> Result<(), InvocationError> {
        validate_child_name(name)?;
        let filename = Filename { name: Box::from(name) };
        let mut tree = self.tree.write();
        if tree.contains_key(&filename) {
            return Err(InvocationError::InvalidArgument);
        }
        tree.insert(filename, object);
        Ok(())
    }

    async fn unlink_child(&self, name: &str) -> Result<(), InvocationError> {
        validate_child_name(name)?;
        self.tree.write().remove(name).ok_or(InvocationError::PathNotFound)?;
        Ok(())
    }
}

impl Directory {
    pub const fn new() -> Self { Self { tree: RwLock::new(BTreeMap::new()) } }

    async fn list_contents(&self, offset: usize, sink: HandleID, request_id: u32) -> Result<usize, InvocationError> {
        let entries = self
            .tree
            .read()
            .iter()
            .skip(offset)
            .map(|(name, object)| {
                let kind = match object.type_name() {
                    "Directory" => DirEntryType::Directory,
                    "File" => DirEntryType::File,
                    _ => DirEntryType::Object,
                };
                (name.name.to_string(), kind)
            })
            .collect();
        start_directory_list(sink, request_id, entries)
    }
}

pub fn start_directory_list(sink: HandleID, request_id: u32, entries: Vec<(String, DirEntryType)>) -> Result<usize, InvocationError> {
    let proc = current_process().ok_or(InvocationError::InvalidHandle)?;
    let endpoint = proc.handles.read().resolve(sink, AccessRights::WRITE)?;

    let description = encode_description(DIR_ENTRY.id, DIR_ENTRY.name, DIR_ENTRY.version, DIR_ENTRY.fields)
        .map_err(|_| InvocationError::InvalidArgument)?;

    crate::executor::Executor::new().spawn(async move {
        let sink = endpoint.as_ref();
        if write_list_frame(sink, KIND_TYPE_DESCRIPTION, &description).await.is_err() {
            return;
        }

        for (name, kind) in entries {
            let fields = [Field::Text(&name), Field::Number(kind as u64)];
            let item = encode_record(DIR_ENTRY, &fields).and_then(|record| encode_item(request_id, &record));

            let payload = match item {
                Ok(payload) => payload,
                Err(_) => {
                    let code = core::num::NonZeroU32::new(vespertine_abi::SysError::InvalidEncoding as u32)
                        .expect("InvalidEncoding is a failure status");

                    let body = ReplyBody::Failure { code, message: "invalid directory record" };
                    let _ = write_list_reply(sink, request_id, body).await;
                    return;
                },
            };

            if write_list_frame(sink, KIND_ITEM, &payload).await.is_err() {
                return;
            }
        }

        let _ = write_list_reply(sink, request_id, ReplyBody::Success(&[])).await;
    });

    Ok(0)
}
