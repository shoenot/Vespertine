use alloc::boxed::Box;
use alloc::sync::Arc;
use core::mem::MaybeUninit;
use core::sync::atomic::{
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

use crate::memory::vmo::AnonymousVmo;
use crate::object::invoke::{
    InvocationError,
    InvokeContext,
};
use crate::object::mount::mount;
use crate::object::namespace::DirLocation;
use crate::object::help::RightsWrapper;
use crate::object::obj::{
    FileMetadataChange,
    KernelFile,
    KernelObject,
};
use crate::process::{
    Process,
    current_process,
};
use crate::security::permissions::FilePermissions;
use crate::sync::KernelOnceCell;
use crate::{
    klogln,
    klogln_serial,
};

pub static ROOT_DIRECTORY: KernelOnceCell<Arc<dyn KernelObject>> = KernelOnceCell::new();

pub fn kernel_register_obj(obj: Arc<dyn KernelObject>, init_rights: AccessRights) -> HandleID {
    current_process().expect("No active process").handles.write().insert(obj, init_rights)
}

pub async fn kernel_invoke(handle: HandleID, invocation: Invocation, ctx: InvokeContext<'_>) -> Result<usize, InvocationError> {
    let required = invocation.required_rights();
    let process = current_process().expect("No active process");
    let (obj, rights) = {
        let table = current_process().expect("No active processes").handles.read();
        match table.resolve_entry(handle, required) {
            Ok(entry) => (entry.object.clone(), entry.rights),
            Err(e) => {
                if e == InvocationError::AccessDenied {
                    let details = table.get(&handle).map(|entry| (entry.object.clone(), entry.rights));
                    drop(table);

                    if let Some((object, held)) = details {
                        klogln_serial!(
                            "[Access] pid={} invoke {} handle={}: \
                             need {required}, held {held}, missing {}",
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
    }; // drop the lock 
    obj.invoke(invocation, rights, ctx).await
}

pub async fn write_all_to_object(object: &dyn KernelObject, rights: AccessRights, mut bytes: &[u8]) -> Result<(), InvocationError> {
    while !bytes.is_empty() {
        let op = FileOp::Write { offset: 0, buffer_ptr: bytes.as_ptr() as usize, len: bytes.len() };

        let count = object.invoke(Invocation::File(op), rights, InvokeContext::kernel()).await?;
        if count == 0 {
            return Err(InvocationError::UnsupportedOperation);
        }

        bytes = bytes.get(count..).ok_or(InvocationError::Io)?;
    }

    Ok(())
}

pub fn kernel_close(handle: HandleID) -> Result<(), InvocationError> { current_process().expect("No active process").close_handle(handle) }

pub fn kernel_duplicate(handle: HandleID, requested_rights: AccessRights) -> Result<HandleID, InvocationError> {
    current_process().expect("No active process").handles.write().duplicate(handle, requested_rights)
}

pub fn debug_dump_handles() {
    let table = current_process().expect("No active process").handles.read();
    klogln!("{:#?}", *table);
}

pub async fn mount_kernel_object(parent: Arc<dyn KernelObject>, name: &str, root: Arc<dyn KernelObject>) -> Result<(), InvocationError> {
    let covered = parent.as_directory().ok_or(InvocationError::UnsupportedOperation)?.lookup_child(name).await?;

    mount(covered, root)
}

pub async fn link_kernel_object(parent: Arc<dyn KernelObject>, name: &str, object: Arc<dyn KernelObject>) -> Result<(), InvocationError> {
    parent.as_directory().ok_or(InvocationError::UnsupportedOperation)?.link_child(name, object).await
}

pub async fn kernel_walk(path: &str, start: HandleID, rights: AccessRights, ctx: InvokeContext<'_>) -> Result<HandleID, InvocationError> {
    let root = HandleID(0);

    kernel_invoke(
        root,
        Invocation::Directory(DirectoryOp::Resolve { start, path_ptr: path.as_ptr() as usize, path_len: path.len(), rights }),
        ctx.with_kernel_buffers(),
    )
    .await
    .map(HandleID)
}

pub fn kernel_root_location() -> Arc<DirLocation> {
    let root = ROOT_DIRECTORY.get().expect("[FATAL] ROOT_DIRECTORY uninitialized");
    root.as_any().downcast_ref::<DirLocation>().expect("[FATAL] ROOT_DIRECTORY is not a DirLocation").arc_clone()
}

pub fn proc_register_obj(proc: &Process, obj: Arc<dyn KernelObject>, rights: AccessRights) -> HandleID {
    proc.handles.write().insert(obj, rights)
}

pub fn proc_cpy_handle(
    src_proc: &Process, src_handle: HandleID, dst_proc: &Process, dst_rights: AccessRights, dst_handle: Option<HandleID>,
) -> Result<HandleID, InvocationError> {
    if let Some(entry) = src_proc.handles.read().get(&src_handle) {
        if let Some(id) = dst_handle {
            dst_proc.handles.write().insert_at(id, entry.object.clone(), dst_rights);
            Ok(id)
        } else {
            Ok(dst_proc.handles.write().insert(entry.object.clone(), dst_rights))
        }
    } else {
        Err(InvocationError::PathNotFound)
    }
}

#[derive(Debug)]
pub struct FileDescription {
    inner: Arc<dyn KernelFile>,  // the globally shared file
    cursor: AtomicUsize,         // per process cursor
    opened_generation: u64,
}

impl FileDescription {
    pub fn new(inner: Arc<dyn KernelFile>) -> Self {
        let opened_generation = inner.access_snapshot().ownership_generation;
        Self { inner, cursor: AtomicUsize::new(0), opened_generation }
    }

    async fn change_metadata(
        &self, change: FileMetadataChange, rights: AccessRights,
    ) -> Result<usize, InvocationError> {
        rights.err_if_no(AccessRights::MUTATE)?;
        self.inner.change_metadata(change, self.opened_generation).await?;
        Ok(0)
    }
}

#[async_trait]
impl KernelObject for FileDescription {
    async fn invoke(&self, mut invocation: Invocation, rights: AccessRights, ctx: InvokeContext<'_>) -> Result<usize, InvocationError> {
        match &mut invocation {
            Invocation::File(FileOp::Read { offset, .. }) => {
                let use_cursor = *offset == usize::MAX; // (uintptr_t)-1 from mlibc
                if use_cursor {
                    *offset = self.cursor.load(Ordering::SeqCst);
                }

                // Delegate to Ext2File with the explicit offset
                let bytes = self.inner.invoke(invocation, rights, ctx).await?;

                if use_cursor {
                    self.cursor.fetch_add(bytes, Ordering::SeqCst);
                }
                Ok(bytes)
            },
            Invocation::File(FileOp::Write { offset, .. }) => {
                let use_cursor = *offset == usize::MAX;
                if use_cursor {
                    *offset = self.cursor.load(Ordering::SeqCst);
                }

                let bytes = self.inner.invoke(invocation, rights, ctx).await?;

                if use_cursor {
                    self.cursor.fetch_add(bytes, Ordering::SeqCst);
                }
                Ok(bytes)
            },
            Invocation::File(FileOp::Seek { offset, whence }) => {
                let current = self.cursor.load(Ordering::SeqCst) as i64;
                let file_size = if *whence == 2 {
                    let mut stat = MaybeUninit::<FileStat>::uninit();
                    self.inner
                        .invoke(Invocation::File(FileOp::Stat { stat_ptr: stat.as_mut_ptr() as usize }), rights, ctx.with_kernel_buffers())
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
            Invocation::File(FileOp::ChangeOwner { new }) => {
                self.change_metadata(FileMetadataChange::Owner(*new), rights).await
            },
            _ => self.inner.invoke(invocation, rights, ctx).await,
            // Transparently pass through GetVmo, Stat, etc. directly to Ext2File
            _ => self.inner.invoke(invocation, rights, ctx).await,
        }
    }

    fn permissions(&self) -> Option<FilePermissions> {
        let snapshot = self.inner.access_snapshot();
        let mut permissions = snapshot.permissions;

        if snapshot.ownership_generation != self.opened_generation {
            permissions.owner_rights = permissions.owner_rights.difference(AccessRights::MUTATE);
            permissions.other_rights = permissions.other_rights.difference(AccessRights::MUTATE);
        }

        Some(permissions)
    }

    async fn copy_file_into_vmo(&self, offset: usize, bytes: usize, backing: &AnonymousVmo) -> Result<(), InvocationError> {
        self.inner.copy_file_into_vmo(offset, bytes, backing).await
    }
}
