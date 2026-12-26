use alloc::boxed::Box;
use alloc::sync::Arc;
use core::sync::atomic::{
    AtomicBool,
    AtomicUsize,
    Ordering,
};

use async_trait::async_trait;
use vespertine_abi::op::DirectoryOp;
use vespertine_abi::{
    ACCEPT_ANY,
    AccessRights,
    FileOp,
    HandleID,
    Invocation,
    Invoke,
    View,
};

use crate::memory::vmo::{
    AnonymousVmo,
    FileVmo,
};
use crate::object::handle::HandleTable;
use crate::object::invoke::output::encode_fs_stat;
use crate::object::invoke::{
    InvocationError,
    InvokeContext,
    ResolvedHandles,
};
use crate::object::{
    FileMetadataChange,
    HandleAuthority,
    HandleEntry,
    InvocationResult,
    KObj,
    KernelFile,
    KernelObject,
    TimeSet,
    local,
    reply,
    stat_of,
};
use crate::process::{
    Process,
    current_process,
};
use crate::{
    klogln,
    klogln_serial,
};
use crate::object::file_lock::LockKind;

pub fn kernel_register_obj(obj: KObj, init_rights: AccessRights) -> HandleID {
    current_process().expect("No active process").handles.write().insert(obj, init_rights)
}

pub async fn kernel_invoke(handle: HandleID, invocation: Invocation, ctx: InvokeContext<'_>) -> InvocationResult<usize> {
    let invocation = match (handle, invocation) {
        (HandleID::LOCAL, Invocation::Local(op)) => return local::invoke(op, ctx).await,
        (HandleID::LOCAL, _) | (_, Invocation::Local(_)) => return Err(InvocationError::InvalidArgument),
        (_, invocation) => invocation,
    };
    let process = current_process().expect("No active process");

    let mut resolved = ResolvedHandles::new();
    let (obj, authority) = {
        let table = process.handles.read();
        let floor = table.get(&handle).ok_or(InvocationError::InvalidHandle)?.object.rights_floor();
        let entry = checked(&table, process, handle, invocation.required_rights() | floor)?;
        for &(id, rights) in invocation.extra_handles().as_slice() {
            if id == HandleID::NONE {
                continue;
            }
            let extra = checked(&table, process, id, rights)?;
            resolved.insert(id, HandleEntry::new(extra.object.clone(), extra.authority));
        }
        (entry.object.clone(), entry.authority)
    };
    obj.invoke(invocation, authority, ctx.with_handles(&resolved)).await
}

/// resolve_entry, logging the missing rights when access is denied
fn checked<'t>(table: &'t HandleTable, process: &Process, id: HandleID, required: AccessRights) -> InvocationResult<&'t HandleEntry> {
    table.resolve_entry(id, required).inspect_err(|error| {
        if *error != InvocationError::AccessDenied {
            return;
        }
        if let Some(entry) = table.get(&id) {
            klogln_serial!(
                "[Access] pid={} invoke {} handle={}: need {required}, held {}, missing {}",
                process.proc_id,
                entry.object.type_name(),
                id.0,
                entry.authority.rights,
                required.difference(entry.authority.rights),
            );
        }
    })
}

pub async fn write_all_to_object(object: &dyn KernelObject, rights: AccessRights, mut bytes: &[u8]) -> InvocationResult<()> {
    while !bytes.is_empty() {
        let op = Invocation::Write { offset: 0, buffer_ptr: bytes.as_ptr() as usize, len: bytes.len() };

        let count = object.invoke(op, HandleAuthority::local(rights), InvokeContext::kernel()).await?;
        if count == 0 {
            return Err(InvocationError::UnsupportedOperation);
        }

        bytes = bytes.get(count..).ok_or(InvocationError::Io)?;
    }

    Ok(())
}

pub fn kernel_close(handle: HandleID) -> InvocationResult<()> { current_process().expect("No active process").close_handle(handle) }

pub fn kernel_duplicate(handle: HandleID, requested_rights: AccessRights) -> InvocationResult<HandleID> {
    current_process().expect("No active process").handles.write().duplicate(handle, requested_rights)
}

pub fn debug_dump_handles() {
    let table = current_process().expect("No active process").handles.read();
    klogln!("{:#?}", *table);
}

pub async fn kernel_walk(path: &str, start: HandleID, rights: AccessRights, ctx: InvokeContext<'_>) -> InvocationResult<HandleID> {
    let root = HandleID(0);

    kernel_invoke(
        root,
        Invocation::Directory(DirectoryOp::OpenAny {
            start,
            path_ptr: path.as_ptr() as usize,
            path_len: path.len(),
            accept: ACCEPT_ANY,
            rights,
            optional: AccessRights::new(),
            directory_rights: rights,
            directory_descendants: AccessRights::new(),
        }),
        ctx.with_kernel_buffers(),
    )
    .await
    .map(HandleID)
}

pub fn proc_register_obj(proc: &Process, obj: KObj, rights: AccessRights) -> HandleID { proc.handles.write().insert(obj, rights) }

/// write offset meaning "at the end of the file", resolved by the file under its own lock so
/// concurrent appends never overwrite each other
pub const WRITE_AT_END: usize = usize::MAX - 1;

#[derive(Debug)]
pub struct FileDescription {
    inner: Arc<dyn KernelFile>, // the globally shared file
    cursor: AtomicUsize,        // shared by every handle to this description
    append: AtomicBool,         // O_APPEND
}

impl FileDescription {
    pub fn new(inner: Arc<dyn KernelFile>) -> Self { Self { inner, cursor: AtomicUsize::new(0), append: AtomicBool::new(false) } }

    pub(crate) fn file(&self) -> &Arc<dyn KernelFile> { &self.inner }

    async fn file_size(&self, authority: HandleAuthority, ctx: InvokeContext<'_>) -> InvocationResult<usize> {
        Ok(stat_of(self.inner.as_ref(), authority, ctx).await?.size as usize)
    }

    async fn change_metadata(&self, change: FileMetadataChange) -> InvocationResult<usize> {
        self.inner.change_metadata(change).await?;
        Ok(0)
    }

    fn lock_owner(&self) -> usize { core::ptr::from_ref(self).addr() }
}

#[async_trait]
impl KernelObject for FileDescription {
    fn as_any(&self) -> &dyn core::any::Any { self }

    async fn invoke(&self, mut invocation: Invocation, authority: HandleAuthority, ctx: InvokeContext<'_>) -> InvocationResult<usize> {
        match &mut invocation {
            Invocation::Read { offset, .. } => {
                let use_cursor = *offset == usize::MAX; // (uintptr_t)-1 from mlibc
                if use_cursor {
                    *offset = self.cursor.load(Ordering::SeqCst);
                }

                let bytes = self.inner.invoke(invocation, authority, ctx).await?;

                if use_cursor {
                    self.cursor.fetch_add(bytes, Ordering::SeqCst);
                }
                Ok(bytes)
            },
            Invocation::Write { offset, .. } => {
                let use_cursor = *offset == usize::MAX;
                let append = use_cursor && self.append.load(Ordering::SeqCst);
                if append {
                    *offset = WRITE_AT_END;
                } else if use_cursor {
                    *offset = self.cursor.load(Ordering::SeqCst);
                }

                let bytes = self.inner.invoke(invocation, authority, ctx).await?;

                if append {
                    self.cursor.store(self.file_size(authority, ctx).await?, Ordering::SeqCst);
                } else if use_cursor {
                    self.cursor.fetch_add(bytes, Ordering::SeqCst);
                }
                Ok(bytes)
            },
            Invocation::File(FileOp::SetAppend { enabled }) => {
                self.append.store(*enabled != 0, Ordering::SeqCst);
                Ok(0)
            },
            Invocation::File(FileOp::Seek { offset, whence }) => {
                let current = self.cursor.load(Ordering::SeqCst) as i64;
                let file_size = if *whence == 2 { stat_of(self.inner.as_ref(), authority, ctx).await?.size as i64 } else { 0 };

                let new_cursor = match *whence {
                    0 => *offset,             // SEEK_SET
                    1 => current + *offset,   // SEEK_CUR
                    2 => file_size + *offset, // SEEK_END
                    _ => return Err(InvocationError::InvalidArgument),
                };

                if new_cursor < 0 {
                    return Err(InvocationError::InvalidArgument);
                }

                self.cursor.store(new_cursor as usize, Ordering::SeqCst);
                Ok(new_cursor as usize)
            },
            Invocation::File(FileOp::ChangePermissions { new }) => self.change_metadata(FileMetadataChange::Permissions(*new)).await,
            Invocation::File(FileOp::ChangeOwner { new }) => self.change_metadata(FileMetadataChange::Owner(*new)).await,
            Invocation::Describe { view: View::FsStats, buffer_ptr, len } => {
                let stat = self.inner.fs_stats().await?;
                unsafe { reply(ctx, *buffer_ptr, *len, &encode_fs_stat(&stat)) }
            },
            Invocation::File(FileOp::SetTimes { accessed_time_s, accessed_time_ns, modified_time_s, modified_time_ns }) => {
                let change = FileMetadataChange::Times {
                    accessed: TimeSet::from_wire(*accessed_time_s, *accessed_time_ns)?,
                    modified: TimeSet::from_wire(*modified_time_s, *modified_time_ns)?,
                };
                self.change_metadata(change).await
            },
            Invocation::File(FileOp::Lock { exclusive, wait }) => {
                if (authority.rights & (AccessRights::READ | AccessRights::WRITE)).is_empty() {
                    return Err(InvocationError::AccessDenied);
                }
                let locks = self.inner.locks().ok_or(InvocationError::UnsupportedOperation)?;
                let kind = if *exclusive { LockKind::Exclusive } else { LockKind::Shared };
                if locks.try_acquire(self.lock_owner(), kind) {
                    return Ok(0);
                }
                if !*wait {
                    return Err(InvocationError::WouldBlock);
                }
                ctx.wait(async { Ok(locks.acquire(self.lock_owner(), kind).await) }).await?;
                Ok(0)
            },
            Invocation::File(FileOp::Unlock) => {
                self.inner.locks().ok_or(InvocationError::UnsupportedOperation)?.release(self.lock_owner());
                Ok(0)
            },
            _ => self.inner.invoke(invocation, authority, ctx).await,
        }
    }

    fn page_cache(&self) -> Option<Arc<FileVmo>> { self.inner.page_cache() }

    fn object_type(&self) -> vespertine_abi::ObjectType { self.inner.object_type() }

    fn type_name(&self) -> &'static str { "File description" }

    async fn copy_file_into_vmo(&self, offset: usize, bytes: usize, backing: &AnonymousVmo) -> InvocationResult<()> {
        self.inner.copy_file_into_vmo(offset, bytes, backing).await
    }
}

impl Drop for FileDescription {
    fn drop(&mut self) {
        if let Some(locks) = self.inner.locks() {
            locks.release(self.lock_owner());
        }
    }
}
