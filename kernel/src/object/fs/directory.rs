use crate::object::HandleAuthority;
use crate::object::InvocationResult;
use crate::storage::fs::backing::CommitAt;
use crate::storage::fs::backing::Identity;
mod backing;
use alloc::boxed::Box;
use alloc::collections::btree_map::BTreeMap;
use alloc::string::{
    String,
    ToString,
};
use alloc::sync::Arc;
use alloc::vec::Vec;
use vespertine_abi::Delegation;
use core::borrow::Borrow;
use core::str;
use core::sync::atomic::AtomicU64;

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
use vespertine_abi::{
    AccessRights, DirEntryType, FileStat, FilesystemFlags, FilesystemKind, FsStats, HandleID, Invocation, ObjectType, STAT_DEVICE_INITRD,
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
use crate::object::invoke::output::{encode_file_stat, encode_fs_stat};
use crate::object::invoke::{
    InvocationError,
    InvokeContext,
};
use crate::object::ipc::stream::{
    write_list_frame,
    write_list_reply,
};
use crate::object::obj::KernelObject;
use crate::process::current_process;
use crate::storage::fs::backing::{
    NAME_MAX,
    Name,
};
use crate::sync::RwLock;

const DIR_ENTRY: RecordDescriptor =
    RecordDescriptor { id: TYPE_FIRST_RECORD, name: "vespertine.os.DirEntry", version: 1, fields: &[("name", TEXT), ("kind", NUMBER)] };

#[derive(Debug, Clone)]
struct Published {
    object: crate::object::KObj,
    rights: AccessRights,
    delegation: Delegation,
    id: Identity,
}

#[derive(Debug)]
pub struct Directory {
    tree: RwLock<BTreeMap<Filename, Published>>,
    epoch: AtomicU64,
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
    pub unsafe fn from_buffer(ctx: InvokeContext<'_>, ptr: usize, len: usize) -> Result<Self, InvocationError> {
        if len > NAME_MAX {
            return Err(InvocationError::NameTooLong);
        }
        let mut filename = [0u8; NAME_MAX];
        let name_bytes = &mut filename[..len];
        unsafe { ctx.read_buffer(ptr, name_bytes)? };
        Ok(Self { name: Box::from(str::from_utf8(name_bytes)?) })
    }
}

pub fn validate_child_name(name: &str) -> Result<(), InvocationError> { Name::new(name).map(|_| ()) }

#[async_trait]
impl KernelObject for Directory {
    async fn invoke(&self, invocation: Invocation, authority: HandleAuthority, ctx: InvokeContext<'_>) -> Result<usize, InvocationError> {
        let calling_rights = authority.rights;
        match invocation {
            Invocation::Directory(DirectoryOp::Link { name, name_len, handle_id }) => {
                calling_rights.err_if_no(AccessRights::CREATE)?;

                let filename = unsafe { Filename::from_buffer(ctx, name, name_len)? };
                let proc = current_process().ok_or(InvocationError::InvalidHandle)?;
                let published = {
                    let handles = proc.handles.read();
                    let entry = handles.resolve_entry(handle_id, AccessRights::new())?;
                    let entry = entry.transferred(entry.authority.rights, AccessRights::new())?;
                    if entry.object.object_type() == ObjectType::Directory {
                        return Err(InvocationError::UnsupportedOperation);
                    }
                    Published { object: entry.object.clone(), rights: entry.authority.rights, delegation: entry.authority.delegation, id: Arc::new(()) }
                };

                Name::new(&filename.name)?;
                let mut tree = self.tree.write();
                if tree.contains_key(&filename) {
                    return Err(InvocationError::InvalidArgument);
                }
                tree.insert(filename, published);
                self.advance_epoch();
                Ok(0)
            },
            Invocation::Directory(DirectoryOp::Unlink { name, name_len }) => {
                let filename = unsafe { Filename::from_buffer(ctx, name, name_len)? };
                self.remove(Name::new(&filename.name)?, CommitAt::HeldDirectory)?;
                Ok(0)
            },
            Invocation::Directory(DirectoryOp::Lookup { name, name_len }) => {
                let filename = unsafe { Filename::from_buffer(ctx, name, name_len)? };
                let item = self.published(Name::new(&filename.name)?)?;
                let proc = current_process().ok_or(InvocationError::InvalidHandle)?;
                let granted = HandleAuthority::direct(item.rights, item.delegation.min(authority.delegation));
                Ok(proc.handles.write().insert_with_authority(item.object, granted).0)
            },
            Invocation::Directory(DirectoryOp::List { offset, sink, request_id }) => self.list_contents(offset, sink, request_id).await,
            Invocation::File(FileOp::Stat { stat_ptr }) => {
                let stat = self.stat_value();

                unsafe { ctx.write_buffer(stat_ptr, &encode_file_stat(&stat))? };
                Ok(0)
            },
            Invocation::File(FileOp::FilesystemStat { stat_ptr }) => {
                let mut stat = FsStats::zeroed();
                stat.filesystem_kind = FilesystemKind::Ramfs;
                stat.flags = FilesystemFlags::READ_ONLY;
                unsafe { ctx.write_buffer(stat_ptr, &encode_fs_stat(&stat))? };
                Ok(0)
            },
            _ => Err(InvocationError::UnsupportedOperation),
        }
    }

    fn as_any(&self) -> &dyn core::any::Any { self }

    fn type_name(&self) -> &'static str { "Directory" }

    fn object_type(&self) -> ObjectType { ObjectType::Directory }
}

impl Directory {
    fn published(&self, name: Name<'_>) -> InvocationResult<Published> {
        self.tree.read().get(name.as_str()).cloned().ok_or(InvocationError::PathNotFound)
    }

    fn remove(&self, name: Name<'_>, at: CommitAt) -> InvocationResult<()> {
        let mut tree = self.tree.write();
        if let CommitAt::Epoch(expected) = at &&
            self.epoch.load(core::sync::atomic::Ordering::Relaxed) != expected
        {
            return Err(InvocationError::StalePrecondition);
        }
        tree.remove(name.as_str()).ok_or(InvocationError::PathNotFound)?;
        self.advance_epoch();
        Ok(())
    }

    fn stat_value(&self) -> FileStat {
        FileStat {
            object_type: ObjectType::Directory as u32,
            mode: 0x4000 | 0o755,
            user: 0,
            _group: 0,
            inode: self as *const _ as u64,
            device: STAT_DEVICE_INITRD,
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
        }
    }

    pub const fn new() -> Self { Self { tree: RwLock::new(BTreeMap::new()), epoch: core::sync::atomic::AtomicU64::new(0) } }

    // Call with the tree locked so a reader cannot sample a partial edit.
    fn advance_epoch(&self) { self.epoch.fetch_add(1, core::sync::atomic::Ordering::Relaxed); }

    pub(crate) fn namespace_epoch(&self) -> u64 {
        let _tree = self.tree.read();
        self.epoch.load(core::sync::atomic::Ordering::Relaxed)
    }

    async fn list_contents(&self, offset: usize, sink: HandleID, request_id: u32) -> Result<usize, InvocationError> {
        start_directory_list(sink, request_id, self.list_entries(offset))
    }

    pub(crate) fn list_entries(&self, offset: usize) -> Vec<(String, DirEntryType)> {
        self.tree
            .read()
            .iter()
            .skip(offset)
            .map(|(name, object)| {
                let kind = match object.object.object_type() {
                    ObjectType::Directory => DirEntryType::Directory,
                    ObjectType::File => DirEntryType::File,
                    _ => DirEntryType::Object,
                };
                (name.name.to_string(), kind)
            })
            .collect()
    }
}

pub fn start_directory_list(sink: HandleID, request_id: u32, entries: Vec<(String, DirEntryType)>) -> Result<usize, InvocationError> {
    stream_directory_list(sink, request_id, entries, None)
}

pub(crate) async fn start_backing_list(
    sink: HandleID, request_id: u32, dir: DirRef, held: Rights, offset: usize,
) -> InvocationResult<usize> {
    let mut reader = DirectoryPages { epoch: dir.clock().epoch().await?, dir, held };
    let page = reader.page(offset).await?;
    stream_directory_list(sink, request_id, page.entries, page.next.map(|next| (reader, next)))
}

use crate::storage::fs::backing::{
    DirRef,
    Page,
    Rights,
};
const LIST_PAGE: core::num::NonZeroUsize = core::num::NonZeroUsize::new(64).unwrap();

struct DirectoryPages {
    dir: DirRef,
    held: Rights,
    epoch: u64,
}

impl DirectoryPages {
    async fn page(&mut self, offset: usize) -> InvocationResult<Page> {
        let page = self.dir.list(self.held, offset, LIST_PAGE).await?;
        if self.dir.clock().epoch().await? != self.epoch {
            return Err(InvocationError::WouldBlock);
        }
        if page.next.is_some_and(|next| next <= offset) {
            return Err(InvocationError::Io);
        }
        Ok(page)
    }
}

fn stream_directory_list(
    sink: HandleID, request_id: u32, mut entries: Vec<(String, DirEntryType)>, mut rest: Option<(DirectoryPages, usize)>,
) -> InvocationResult<usize> {
    let proc = current_process().ok_or(InvocationError::InvalidHandle)?;
    let endpoint = proc.handles.read().resolve(sink, AccessRights::WRITE)?;

    let description = encode_description(DIR_ENTRY.id, DIR_ENTRY.name, DIR_ENTRY.version, DIR_ENTRY.fields)
        .map_err(|_| InvocationError::InvalidArgument)?;

    crate::executor::Executor::new().spawn(async move {
        let sink = endpoint.as_ref();
        if write_list_frame(sink, KIND_TYPE_DESCRIPTION, &description).await.is_err() {
            return;
        }

        loop {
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

            let Some((mut reader, offset)) = rest.take() else { break };
            match reader.page(offset).await {
                Ok(page) => {
                    entries = page.entries;
                    rest = page.next.map(|next| (reader, next));
                },
                Err(InvocationError::Terminating) => return,
                Err(error) => {
                    let code = core::num::NonZeroU32::new(vespertine_abi::SysError::from(error) as u32).unwrap();
                    let _ = write_list_reply(sink, request_id, ReplyBody::Failure { code, message: "directory listing failed" }).await;
                    return;
                },
            }
        }

        let _ = write_list_reply(sink, request_id, ReplyBody::Success(&[])).await;
    });

    Ok(0)
}
