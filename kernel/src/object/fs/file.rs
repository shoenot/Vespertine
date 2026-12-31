use alloc::boxed::Box;
use alloc::sync::Arc;

use async_trait::async_trait;
use vespertine_abi::op::FileOp;
use vespertine_abi::{
    AccessRights,
    FileStat,
    FilesystemFlags,
    FilesystemKind,
    FsStats,
    Invocation,
    ObjectType,
    STAT_DEVICE_INITRD,
    STAT_DEVICE_KERNEL,
    View,
};

use crate::memory::PAGE_SIZE_4K;
use crate::memory::vmo::AnonymousVmo;
use crate::object::invoke::output::{
    encode_file_stat,
};
use crate::object::invoke::{
    InvocationError,
    InvokeContext,
};
use crate::object::obj::KernelObject;
use crate::object::vmo::{
    VmoObject,
    install_private_file_vmo,
    new_private_file_vmo,
};
use crate::object::{
    FileMetadataChange, HandleAuthority, InvocationResult, KernelFile, reply,
};
use crate::process::current_process;

#[derive(Debug)]
pub struct FileObj {
    bytes: &'static [u8],
}

pub fn device_stat(calling_rights: AccessRights) -> FileStat {
    let mut mode = 0;
    if calling_rights.contains(AccessRights::READ) {
        mode |= 0o444
    };
    if calling_rights.contains(AccessRights::WRITE) {
        mode |= 0o222
    };
    FileStat {
        object_type: ObjectType::Device as u32,
        mode,
        user: 0,
        _group: 0,
        inode: 1,
        device: STAT_DEVICE_KERNEL,
        size: 0,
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

#[async_trait]
impl KernelObject for FileObj {
    fn object_type(&self) -> ObjectType { ObjectType::File }

    async fn invoke(&self, invocation: Invocation, authority: HandleAuthority, ctx: InvokeContext<'_>) -> Result<usize, InvocationError> {
        let calling_rights = authority.rights;
        match invocation {
            Invocation::Read { offset, buffer_ptr, len } => {
                let bytes = self.bytes.get(offset..).unwrap_or_default();
                let count = len.min(bytes.len());
                unsafe { ctx.write_buffer(buffer_ptr, &bytes[..count])? };
                Ok(count)
            },
            Invocation::Describe { view: View::Stat, buffer_ptr, len } => {
                let stat = FileStat {
                    object_type: ObjectType::File as u32,
                    mode: 0o444,
                    inode: self.bytes.as_ptr() as u64,
                    device: STAT_DEVICE_INITRD,
                    size: self.bytes.len() as u64,
                    block_size: PAGE_SIZE_4K as u32,
                    blocks: self.bytes.len().div_ceil(512) as u64,
                    nlink: 1,
                    ..FileStat::zeroed()
                };
                unsafe { reply(ctx, buffer_ptr, len, &encode_file_stat(&stat)) }
            },
            Invocation::File(FileOp::GetVmo) => {
                let proc = current_process().ok_or(InvocationError::InvalidHandle)?;
                let backing = proc.default_pool.allocate_backing(self.bytes.len())?;
                self.copy_file_into_vmo(0, self.bytes.len(), &backing).await?;

                let access = AccessRights::READ | AccessRights::WRITE | AccessRights::EXECUTE;
                let rights = AccessRights::MUTATE | AccessRights::CREATE | (calling_rights & access);
                let handle = proc.handles.write().insert_with_authority(Arc::new(VmoObject::new(backing)), authority.derived_object(rights));
                Ok(handle.0)
            },
            Invocation::File(FileOp::GetPrivateVmo { offset, len }) => {
                let backing = new_private_file_vmo(offset, len, self.bytes.len())?;
                let bytes = len.next_multiple_of(PAGE_SIZE_4K).min(self.bytes.len() - offset);
                self.copy_file_into_vmo(offset, bytes, &backing).await?;
                install_private_file_vmo(backing, authority)
            },
            _ => Err(InvocationError::UnsupportedOperation),
        }
    }

    fn type_name(&self) -> &'static str { "File" }

    async fn copy_file_into_vmo(&self, offset: usize, bytes: usize, backing: &AnonymousVmo) -> Result<(), InvocationError> {
        if offset % PAGE_SIZE_4K != 0 {
            return Err(InvocationError::InvalidArgument);
        }
        let end = offset.checked_add(bytes).ok_or(InvocationError::InvalidArgument)?;
        let source = self.bytes.get(offset..end).ok_or(InvocationError::InvalidArgument)?;

        for (idx, chunk) in source.chunks(PAGE_SIZE_4K).enumerate() {
            let frame = backing.get_page(idx * PAGE_SIZE_4K).map_err(|_| InvocationError::OutOfMemory)?;
            unsafe { core::ptr::copy_nonoverlapping(chunk.as_ptr(), frame.virt() as *mut u8, chunk.len()) };
        }
        Ok(())
    }
}

#[async_trait]
impl KernelFile for FileObj {
    async fn change_metadata(&self, _change: FileMetadataChange) -> InvocationResult<()> {
        Err(InvocationError::UnsupportedOperation)
    }

    async fn fs_stats(&self) -> InvocationResult<FsStats> {
        let mut stats = FsStats::zeroed();
        stats.filesystem_kind = FilesystemKind::Ramfs;
        stats.flags = FilesystemFlags::READ_ONLY;
        Ok(stats)
    }
}

impl FileObj {
    pub const fn new(bytes: &'static [u8]) -> Self { Self { bytes } }
}
