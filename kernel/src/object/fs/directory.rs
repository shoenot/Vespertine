use alloc::boxed::Box;
use alloc::collections::btree_map::BTreeMap;
use alloc::string::{
    String,
    ToString,
};
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::str;
use core::borrow::Borrow;
use core::cmp;

use async_trait::async_trait;
use vespertine_abi::op::{
    DirectoryOp,
    FileOp,
};
use vespertine_abi::protocol::{
    AbiDirEntry,
    DirEntryType,
    PacketFlags,
    PacketHeader,
    VESPER_MAGIC,
};
use vespertine_abi::{
    AccessRights,
    FileStat,
    HandleID,
    Invocation,
    ObjectType,
};

use crate::object::help::RightsWrapper;
use crate::object::invoke::{InvocationError, InvokeContext};
use crate::object::invoke::output::{encode_file_stat, encode_packet_header};
use crate::object::obj::{
    KernelDirectory,
    KernelObject,
};
use crate::object::vfs::write_all_to_object;
use crate::sync::RwLock;
use crate::process::current_process;
use crate::memory::PAGE_SIZE_4K;

pub const FILENAME_LEN_MAX: usize = 254;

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
    if name.is_empty() || name == "." || name == ".." || name.contains('/') {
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
            }
            Invocation::Directory(DirectoryOp::Unlink { name, name_len }) => {
                let filename = unsafe { Filename::from_buffer(ctx, name, name_len)? };
                KernelDirectory::unlink_child(self, &filename.name).await?;
                Ok(0)
            }
            Invocation::Directory(DirectoryOp::Lookup { name, name_len }) => {
                let filename = unsafe { Filename::from_buffer(ctx, name, name_len)? };
                let object = KernelDirectory::lookup_child(self, &filename.name).await?;
                register_lookup_result(object)
            }
            Invocation::Directory(DirectoryOp::List { offset, sink }) => self.list_contents(offset, sink).await,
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
            }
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

    async fn list_contents(&self, _offset: usize, sink: HandleID) -> Result<usize, InvocationError> {
        let proc = current_process().ok_or(InvocationError::InvalidHandle)?;

        let sink_obj = proc.handles.read().resolve(sink, AccessRights::WRITE)?;

        let entries: Vec<(String, &'static str)> = {
            let tree = self.tree.read();
            tree.iter().map(|(name, obj)| (name.name.to_string(), obj.type_name())).collect()
        }; // drop read lock

        crate::executor::Executor::new().spawn(async move {
            let mut iter = entries.iter().peekable();
            while let Some((name_str, type_name)) = iter.next() {
                let mut entry = AbiDirEntry {
                    entry_type: match *type_name {
                        "Directory" => DirEntryType::Directory as u8,
                        "File" => DirEntryType::File as u8,
                        _ => DirEntryType::Object as u8,
                    },
                    name_len: cmp::min(name_str.len(), 254) as u8,
                    name: [0u8; 254],
                };
                let len = entry.name_len as usize;
                entry.name[..len].copy_from_slice(&name_str.as_bytes()[..len]);

                // Dynamically set HAS_NEXT if there are more entries in the vector
                let mut flags = PacketFlags::IS_STREAM;
                if iter.peek().is_some() {
                    flags = flags.insert(PacketFlags::HAS_NEXT);
                }

                let header = PacketHeader {
                    magic: VESPER_MAGIC,
                    version: 1,
                    packet_flags: flags, // Use the correct flags
                    packet_type: 1,
                    payload_len: size_of::<AbiDirEntry>() as u32,
                    reserved: 0,
                };

                let mut buffer = [0u8; size_of::<PacketHeader>() + size_of::<AbiDirEntry>()];
                let (header_bytes, entry_bytes) = buffer.split_at_mut(size_of::<PacketHeader>());
                header_bytes.copy_from_slice(&encode_packet_header(&header));
                entry_bytes[0] = entry.entry_type;
                entry_bytes[1] = entry.name_len;
                entry_bytes[2..].copy_from_slice(&entry.name);

                if write_all_to_object(sink_obj.as_ref(), AccessRights::WRITE, &buffer).await.is_err() {
                    break;
                }

            }
        });

        Ok(0)
    }
}
