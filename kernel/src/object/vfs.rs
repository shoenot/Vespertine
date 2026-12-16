use crate::object::HandleAuthority;
use alloc::boxed::Box;
use alloc::sync::Arc;
use core::mem::MaybeUninit;
use core::sync::atomic::{
    AtomicBool,
    AtomicUsize,
    Ordering,
};

use async_trait::async_trait;
use vespertine_abi::op::DirectoryOp;
use vespertine_abi::{
    AccessRights,
    FileOp,
    FileStat,
    HandleID,
    Invocation,
};

use crate::memory::vmo::{
    AnonymousVmo,
    FileVmo,
};
use crate::object::help::RightsWrapper;
use crate::object::invoke::output::encode_fs_stat;
use crate::object::invoke::{
    InvocationError,
    InvokeContext,
};
use crate::object::{
    FileMetadataChange, InvocationResult, KObj, KernelFile, KernelObject, TimeSet, local
};
use crate::process::{
    Process,
    current_process,
};
use crate::{
    klogln,
    klogln_serial,
};

pub fn kernel_register_obj(obj: KObj, init_rights: AccessRights) -> HandleID {
    current_process().expect("No active process").handles.write().insert(obj, init_rights)
}

pub async fn kernel_invoke(handle: HandleID, invocation: Invocation, ctx: InvokeContext<'_>) -> InvocationResult<usize> {
    let invocation = match (handle, invocation) {
        (HandleID::LOCAL, Invocation::Local(op)) => return local::invoke(op, ctx).await,
        (HandleID::LOCAL, _) | (_, Invocation::Local(_)) => return Err(InvocationError::InvalidArgument),
        (_, invocation) => invocation,
    };
    let required = invocation.required_rights();
    let process = current_process().expect("No active process");
    let (obj, authority) = {
        let table = process.handles.read();
        match table.resolve_entry(handle, required) {
            Ok(entry) => (entry.object.clone(), entry.authority),
            Err(e) => {
                if e == InvocationError::AccessDenied {
                    let details = table.get(&handle).map(|entry| (entry.object.clone(), entry.authority.rights));
                    drop(table);

                    if let Some((object, held)) = details {
                        klogln_serial!(
                            "[Access] pid={} invoke {} handle={}: need {required}, held {held}, missing {}",
                            process.proc_id,
                            object.type_name(),
                            handle.0,
                            required.difference(held),
                        );
                    }
                }
                return Err(e);
            },
        }
    };
    obj.invoke(invocation, authority, ctx).await
}

pub async fn write_all_to_object(object: &dyn KernelObject, rights: AccessRights, mut bytes: &[u8]) -> InvocationResult<()> {
    while !bytes.is_empty() {
        let op = FileOp::Write { offset: 0, buffer_ptr: bytes.as_ptr() as usize, len: bytes.len() };

        let count = object.invoke(Invocation::File(op), HandleAuthority::local(rights), InvokeContext::kernel()).await?;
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
        Invocation::Directory(DirectoryOp::Resolve { start, path_ptr: path.as_ptr() as usize, path_len: path.len(), rights }),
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
        let mut stat = MaybeUninit::<FileStat>::uninit();
        self.inner
            .invoke(Invocation::File(FileOp::Stat { stat_ptr: stat.as_mut_ptr() as usize }), authority, ctx.with_kernel_buffers())
            .await?;
        Ok(unsafe { stat.assume_init().size as usize })
    }

    async fn change_metadata(&self, change: FileMetadataChange, rights: AccessRights) -> InvocationResult<usize> {
        rights.err_if_no(AccessRights::MUTATE)?;
        self.inner.change_metadata(change).await?;
        Ok(0)
    }
}

#[async_trait]
impl KernelObject for FileDescription {
    fn as_any(&self) -> &dyn core::any::Any { self }

    async fn invoke(&self, mut invocation: Invocation, authority: HandleAuthority, ctx: InvokeContext<'_>) -> InvocationResult<usize> {
        let rights = authority.rights;
        match &mut invocation {
            Invocation::File(FileOp::Read { offset, .. }) => {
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
            Invocation::File(FileOp::Write { offset, .. }) => {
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
                let file_size = if *whence == 2 {
                    let mut stat = MaybeUninit::<FileStat>::uninit();
                    self.inner
                        .invoke(Invocation::File(FileOp::Stat { stat_ptr: stat.as_mut_ptr() as usize }), authority, ctx.with_kernel_buffers())
                        .await?;
                    unsafe { stat.assume_init().size as i64 }
                } else {
                    0
                };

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
            Invocation::File(FileOp::ChangePermissions { new }) => {
                self.change_metadata(FileMetadataChange::Permissions(*new), rights).await
            },
            Invocation::File(FileOp::ChangeOwner { new }) => self.change_metadata(FileMetadataChange::Owner(*new), rights).await,
            Invocation::File(FileOp::FilesystemStat { stat_ptr }) => {
                rights.err_if_no(AccessRights::READ)?;
                let stat = self.inner.fs_stats().await?;
                unsafe { ctx.write_buffer(*stat_ptr, &encode_fs_stat(&stat))? };
                Ok(0)
            },
            Invocation::File(FileOp::SetTimes { accessed_time_s, accessed_time_ns, modified_time_s, modified_time_ns }) => {
                let change = FileMetadataChange::Times {
                    accessed: TimeSet::from_wire(*accessed_time_s, *accessed_time_ns)?,
                    modified: TimeSet::from_wire(*modified_time_s, *modified_time_ns)?,
                };
                self.change_metadata(change, rights).await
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
