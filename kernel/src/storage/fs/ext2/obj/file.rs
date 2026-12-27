use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::sync::{
    Arc,
    Weak,
};
use alloc::vec::Vec;

use async_trait::async_trait;
use hal::usercopy::copy_mapped_bytes;
use vespertine_abi::{
    AccessRights,
    FileOp,
    FileStat,
    FsStats,
    HandleID,
    Invocation,
    IoCompletion,
    ObjectType,
    STAT_DEVICE_EXT2,
    SysError,
    View,
};

use crate::executor::Executor;
use crate::memory::vmo::{
    AnonymousVmo,
    FilePageWriteback,
    FileVmo,
    MappingPage,
    PagedBackingStore,
    PrivateFileVmo,
};
use crate::memory::{
    self,
    DIRECT_MAP_OFFSET,
    Frame4K,
    PhysBuffer,
    PAGE_SIZE_4K,
    PageSize,
};
use crate::object::invoke::output::encode_file_stat;
use crate::object::invoke::{
    InvocationError,
    InvokeContext,
};
use crate::object::io_queue::{
    CompletionSlot,
    IoQueue,
};
use crate::object::obj::{
    FileMetadataChange,
    KernelFile,
    KernelObject,
};
use crate::object::vfs::WRITE_AT_END;
use crate::object::vmo::{
    VmoObject,
    install_private_file_vmo,
    reserve_private_file_mapping,
};
use crate::object::{
    HandleAuthority,
    TimeSet,
    reply,
};
use crate::process::current_process;
use crate::storage::fs::ext2::structs::DiskInode;
use crate::storage::fs::ext2::{
    Allocation,
    Ext2Error,
    Ext2FileSystem,
};
use crate::storage::fs::{
    VfsNode,
    VfsNodeType,
    VfsReadError,
};
use crate::sync::{
    Mutex,
    RwLock,
};
use crate::time::get_realtime;
use crate::object::file_lock::FileLocks;

const MAX_ASYNC_IO: usize = 64 * 1024;

#[derive(Debug)]
pub struct Ext2File {
    pub fs: Arc<Ext2FileSystem>,
    pub inode_num: u32,
    pub inode_data: RwLock<DiskInode>,
    pub file_vmo: Arc<FileVmo>,
    reservations: Mutex<BTreeMap<usize, u32>>,
    self_ref: Weak<Self>,
    locks: FileLocks
}

const MAX_PAGE_BLOCKS: usize = PAGE_SIZE_4K / 1024;

#[derive(Debug, Default)]
struct Charge {
    blocks: [(usize, u32); MAX_PAGE_BLOCKS],
    len: usize,
    total: u64,
}

unsafe impl Send for Ext2File {}
unsafe impl Sync for Ext2File {}

fn prepare_io(
    ctx: InvokeContext<'_>, queue: HandleID, buffer: HandleID, offset: usize, len: usize,
) -> Result<(CompletionSlot, IoBufferRange), InvocationError> {
    let queue = &ctx.handle(queue)?.object;
    let buffer = &ctx.handle(buffer)?.object;

    let queue = queue.as_any().downcast_ref::<IoQueue>().ok_or(InvocationError::InvalidHandle)?;
    let buffer = buffer.as_any().downcast_ref::<VmoObject>().ok_or(InvocationError::InvalidHandle)?;

    let slot = queue.reserve_completion()?;
    let range = IoBufferRange::new(Arc::clone(&buffer.vmo), offset, len)?;
    Ok((slot, range))
}

#[derive(Debug)]
pub(super) struct Symlink(pub(super) Arc<Ext2File>);

#[async_trait]
impl KernelObject for Symlink {
    fn type_name(&self) -> &'static str { "Symlink" }

    fn object_type(&self) -> ObjectType { ObjectType::Symlink }

    async fn invoke(&self, op: Invocation, authority: HandleAuthority, ctx: InvokeContext<'_>) -> Result<usize, InvocationError> {
        match op {
            Invocation::Describe { view: View::Stat, .. } => self.0.invoke(op, authority, ctx).await,
            Invocation::File(op) => {
                let change = match op {
                    FileOp::ChangePermissions { new } => FileMetadataChange::Permissions(new),
                    FileOp::ChangeOwner { new } => FileMetadataChange::Owner(new),
                    FileOp::SetTimes { accessed_time_s, accessed_time_ns, modified_time_s, modified_time_ns } => FileMetadataChange::Times {
                        accessed: TimeSet::from_wire(accessed_time_s, accessed_time_ns)?,
                        modified: TimeSet::from_wire(modified_time_s, modified_time_ns)?,
                    },
                    _ => return Err(InvocationError::UnsupportedOperation),
                };
                self.0.change_metadata(change).await?;
                Ok(0)
            },
            Invocation::Read { offset, buffer_ptr, len } => {
                let target = self.0.link_target().await?;
                let bytes = target.as_bytes().get(offset..).unwrap_or_default();
                let count = len.min(bytes.len());
                unsafe { ctx.write_buffer(buffer_ptr, &bytes[..count])? };
                Ok(count)
            },
            _ => Err(InvocationError::UnsupportedOperation),
        }
    }
}

impl Ext2File {
    pub(super) async fn link_target(&self) -> Result<String, InvocationError> {
        let inode = *self.inode_data.read();
        if !inode.is_symlink() {
            return Err(InvocationError::InvalidArgument);
        }
        let len = inode.size as usize;
        let buffer;
        let bytes = if inode.blocks == 0 {
            unsafe { inode.data.symlink_embedded.get(..len) }.ok_or(Ext2Error::InvalidMetadata)?
        } else {
            let block = unsafe { inode.data.blocks.direct[0] };
            if block == 0 || len >= self.fs.metadata_block_size()? as usize || inode.blocks != self.fs.sectors_per_block || inode.file_acl != 0 {
                return Err(Ext2Error::InvalidMetadata.into());
            }
            buffer = PhysBuffer::new().ok_or(InvocationError::OutOfMemory)?;
            self.fs.read_metadata_block(block, &buffer).await?;
            unsafe { core::slice::from_raw_parts(buffer.virt() as *const u8, len) }
        };
        if bytes.is_empty() || bytes.contains(&0) {
            return Err(Ext2Error::InvalidMetadata.into());
        }
        Ok(String::from(core::str::from_utf8(bytes).map_err(|_| InvocationError::InvalidEncoding)?))
    }
}

#[async_trait]
impl KernelObject for Ext2File {
    fn type_name(&self) -> &'static str { "File" }

    fn object_type(&self) -> ObjectType { ObjectType::File }

    fn page_cache(&self) -> Option<Arc<FileVmo>> { Some(Arc::clone(&self.file_vmo)) }

    async fn invoke(&self, invocation: Invocation, authority: HandleAuthority, ctx: InvokeContext<'_>) -> Result<usize, InvocationError> {
        let calling_rights = authority.rights;
        match invocation {
            Invocation::Read { offset, buffer_ptr, len } => self.read_bytes_async(offset, buffer_ptr, len, ctx).await,
            Invocation::Describe { view: View::Stat, buffer_ptr, len } => {
                let inode = *self.inode_data.read();

                let stat = FileStat {
                    object_type: if inode.is_symlink() { ObjectType::Symlink } else { ObjectType::File } as u32,
                    mode: inode.mode as u32,
                    user: inode.uid,
                    _group: 0,
                    inode: self.inode_num as u64,
                    device: STAT_DEVICE_EXT2,
                    size: inode.size as u64,
                    block_size: self.fs.block_size as u32,
                    blocks: inode.blocks as u64,
                    nlink: inode.links_count as u32,
                    atime_sec: inode.atime as i64,
                    atime_nsec: 0,
                    mtime_sec: inode.mtime as i64,
                    mtime_nsec: 0,
                    ctime_sec: inode.ctime as i64,
                    ctime_nsec: 0,
                };

                unsafe { reply(ctx, buffer_ptr, len, &encode_file_stat(&stat)) }
            },
            Invocation::File(FileOp::GetVmo) => {
                let vmo_obj = Arc::new(VmoObject::new(self.arc()));
                let current_proc = current_process().ok_or(InvocationError::UnsupportedOperation)?;
                let rights = calling_rights & AccessRights::READ;
                let handle_id = current_proc.handles.write().insert_with_authority(vmo_obj, authority.derived_object(rights));
                Ok(handle_id.0 as usize)
            },
            Invocation::Write { offset, buffer_ptr, len } => self.write_bytes_async(offset, buffer_ptr, len, ctx).await,
            Invocation::File(FileOp::Seek { .. }) => Err(InvocationError::UnsupportedOperation),
            Invocation::SetSize { size } => {
                self.truncate(size).await?;
                Ok(0)
            },
            Invocation::File(FileOp::GetPrivateVmo { offset, len }) => {
                let file_size = self.inode_data.read().size as usize;
                let reservation = reserve_private_file_mapping(offset, len, file_size)?;
                let size = len.div_ceil(PageSize::Size4K.bytes()) * PageSize::Size4K.bytes();
                let backing =
                    PrivateFileVmo::new(Arc::clone(&self.file_vmo), offset, size, size, Some(reservation)).ok_or(InvocationError::Io)?;
                install_private_file_vmo(backing, authority)
            },
            Invocation::File(FileOp::Sync) => {
                self.sync().await?;
                Ok(0)
            },
            Invocation::File(FileOp::SubmitReadAt { queue, file_offset, buffer, buffer_offset, len, cookie }) => {
                self.submit_read_at(ctx, queue, file_offset, buffer, buffer_offset, len, cookie)
            },
            Invocation::File(FileOp::SubmitWriteAt { queue, file_offset, buffer, buffer_offset, len, cookie }) => {
                self.submit_write_at(ctx, queue, file_offset, buffer, buffer_offset, len, cookie)
            },
            _ => Err(InvocationError::UnsupportedOperation),
        }
    }

    async fn copy_file_into_vmo(&self, offset: usize, bytes: usize, backing: &AnonymousVmo) -> Result<(), InvocationError> {
        let _guard = self.file_vmo.io_lock.lock().await;
        let file_size = self.inode_data.read().size as usize;
        let page = PageSize::Size4K.bytes();

        if offset % page != 0 || offset.checked_add(bytes).is_none_or(|end| end > file_size) {
            return Err(InvocationError::InvalidArgument);
        }

        self.copy_pages_into_vmo_locked(offset, bytes, backing).await
    }
}

impl Ext2File {
    pub(super) fn active(fs: &Ext2FileSystem, inode_num: u32) -> Option<Arc<Self>> {
        fs.active_files.lock().get(&inode_num).and_then(Weak::upgrade)
    }

    pub(super) fn get_or_open(fs: &Arc<Ext2FileSystem>, inode_num: u32, inode: DiskInode) -> Arc<Self> {
        let mut active = fs.active_files.lock();
        if let Some(file) = active.get(&inode_num).and_then(Weak::upgrade) {
            return file;
        }

        let file = Arc::new_cyclic(|me: &Weak<Self>| {
            let node = me.clone() as Weak<dyn VfsNode>;
            Self {
                fs: Arc::clone(fs),
                inode_num,
                inode_data: RwLock::new(inode),
                file_vmo: FileVmo::new(node),
                reservations: Mutex::new(BTreeMap::new()),
                self_ref: me.clone(),
                locks: FileLocks::new(),
            }
        });
        active.insert(inode_num, Arc::downgrade(&file));
        file
    }

    fn arc(&self) -> Arc<Self> { self.self_ref.upgrade().expect("live ext2 file lost its owning Arc") }

    async fn read_chunks(
        &self, offset: usize, req_len: usize, ctx: InvokeContext<'_>,
        mut copy_chunk: impl FnMut(usize, usize, usize) -> Result<(), InvocationError> + Send,
    ) -> Result<usize, InvocationError> {
        let cache = &self.file_vmo;
        let mut copied = 0;
        let mut limit = req_len;

        'read: while copied < limit {
            let next = offset.checked_add(copied).ok_or(InvocationError::InvalidArgument)?;
            let next_page = next - next % PAGE_SIZE_4K;

            let io = match cache.io_lock.try_lock() {
                Some(io) => io,
                None => {
                    if let Some(fill) = cache.pending_fill(next_page) {
                        ctx.wait(fill.wait()).await?;
                        continue 'read;
                    }

                    cache.io_lock.lock().await
                },
            };

            let file_size = self.inode_data.read().size as usize;
            limit = limit.min(file_size.saturating_sub(offset));

            while copied < limit {
                let pos = offset + copied;
                let within_page = pos % PAGE_SIZE_4K;
                let page_offset = pos - within_page;

                let Some(frame) = cache.cached_frame(page_offset) else {
                    let fill = cache.start_or_join_fill_locked(page_offset)?;
                    drop(io);
                    ctx.wait(fill.wait()).await?;
                    continue 'read;
                };

                let count = (PAGE_SIZE_4K - within_page).min(limit - copied);
                copy_chunk(copied, frame.virt() + within_page, count)?;
                copied += count;
            }
        }

        Ok(copied)
    }

    async fn read_bytes_async(
        &self, offset: usize, buffer_ptr: usize, len: usize, ctx: InvokeContext<'_>,
    ) -> Result<usize, InvocationError> {
        let available = (self.inode_data.read().size as usize).saturating_sub(offset).min(len);
        memory::fault_in_user(buffer_ptr, available, true).await;
        self.read_chunks(offset, len, ctx, |copied, src, count| {
            let dst = buffer_ptr.checked_add(copied).ok_or(InvocationError::InvalidPointer)?;
            let bytes = unsafe { core::slice::from_raw_parts(src as *const u8, count) };
            memory::without_fault_sleep(|| unsafe { ctx.write_buffer(dst, bytes) })
        })
        .await
    }

    fn submit_read_at(
        &self, ctx: InvokeContext<'_>, queue_handle: HandleID, file_offset: usize, buffer_handle: HandleID, buffer_offset: usize,
        len: usize, cookie: usize,
    ) -> Result<usize, InvocationError> {
        if len == 0 || len > MAX_ASYNC_IO || file_offset.checked_add(len).is_none() {
            return Err(InvocationError::InvalidArgument);
        }

        let (slot, destination) = prepare_io(ctx, queue_handle, buffer_handle, buffer_offset, len)?;
        let file = self.arc();

        Executor::new().spawn(async move {
            let mut bytes = 0;
            let result = file
                .read_chunks(file_offset, len, InvokeContext::kernel(), |copied, src, count| {
                    destination.copy_from_cache(copied, src, count);
                    bytes = copied + count;
                    Ok(())
                })
                .await;

            let status = match result {
                Ok(_) => SysError::Success,
                Err(error) => SysError::from(error),
            };

            // end the request's access to the destination before publishing
            drop(destination);
            drop(file);
            slot.complete(IoCompletion { cookie, bytes, status: status as usize });
        });

        Ok(0)
    }

    async fn write_bytes_async(
        &self, offset: usize, buffer_ptr: usize, len: usize, ctx: InvokeContext<'_>,
    ) -> Result<usize, InvocationError> {
        if len == 0 {
            return Ok(0);
        };
        // an append's offset is only known under the io lock
        if offset != WRITE_AT_END {
            validate_write_range(offset, len)?;
        }
        buffer_ptr.checked_add(len).ok_or(InvocationError::InvalidPointer)?;

        let mut staging = Vec::new();
        let staging_len = len.min(PAGE_SIZE_4K);
        staging.try_reserve_exact(staging_len).map_err(|_| InvocationError::OutOfMemory)?;
        staging.resize(staging_len, 0);
        let source = WriteSource::Pointer { address: buffer_ptr, staging, ctx };
        memory::fault_in_user(buffer_ptr, len, false).await;
        let outcome = self.write_chunks(offset, len, source).await;

        if let Some(error) = outcome.inode_error {
            return Err(error);
        }
        match (outcome.bytes, outcome.chunk_error) {
            (0, Some(error)) => Err(error),
            (bytes, _) => Ok(bytes),
        }
    }

    async fn write_chunks(&self, offset: usize, len: usize, mut source: WriteSource<'_>) -> WriteOutcome {
        let _io = self.file_vmo.io_lock.lock().await;
        let inode = *self.inode_data.read();
        let old_size = inode.size as usize;
        let linked = inode.links_count != 0;
        let mut outcome = WriteOutcome::default();
        if self.file_vmo.is_executing() {
            outcome.chunk_error = Some(InvocationError::TextBusy);
            return outcome;
        }
        let offset = if offset == WRITE_AT_END { old_size } else { offset };
        if let Err(error) = validate_write_range(offset, len) {
            outcome.chunk_error = Some(error);
            return outcome;
        }

        while outcome.bytes < len {
            let written = outcome.bytes;
            let pos = offset + written;
            let in_page = pos % PAGE_SIZE_4K;
            let page_offset = pos - in_page;
            let count = (len - written).min(PAGE_SIZE_4K - in_page);
            let size = (self.inode_data.read().size as usize).max(pos + count);
            let charge = match linked {
                true => match self.charge_page(page_offset, size).await {
                    Ok(charge) => Some(charge),
                    Err(error) => {
                        outcome.chunk_error = Some(error.into());
                        break;
                    },
                },
                false => None,
            };

            let chunk = async {
                memory::without_fault_sleep(|| source.stage(written, count))?;
                let frame = self.file_vmo.get_frame_locked(page_offset, old_size).await?;
                self.file_vmo.mark_dirty(page_offset).map_err(|_| InvocationError::Io)?;
                source.copy_into_cache(written, frame.virt() + in_page, count);
                Ok::<(), InvocationError>(())
            }
            .await;

            if let Err(error) = chunk {
                if let Some(charge) = charge {
                    self.uncharge(charge);
                }
                outcome.chunk_error = Some(error);
                break;
            }

            outcome.bytes += count;
            {
                let mut inode = self.inode_data.write();
                inode.size = inode.size.max((offset + outcome.bytes) as u32);
            }

            if written == 0 && linked {
                self.fs.dirty_files.lock().insert(self.inode_num, self.arc());
            }
        }

        if linked && outcome.bytes != 0 {
            let now = get_realtime().0 as u32;
            let inode = {
                let mut inode = self.inode_data.write();
                inode.mtime = now;
                inode.ctime = now;
                *inode
            };
            outcome.inode_error = self.fs.write_inode(self.inode_num, &inode).await.err().map(InvocationError::from);
        }
        outcome
    }

    fn submit_write_at(
        &self, ctx: InvokeContext<'_>, queue: HandleID, file_offset: usize, buffer: HandleID, buffer_offset: usize, len: usize,
        cookie: usize,
    ) -> Result<usize, InvocationError> {
        if len == 0 || len > MAX_ASYNC_IO {
            return Err(InvocationError::InvalidArgument);
        };
        validate_write_range(file_offset, len)?;

        let (slot, source) = prepare_io(ctx, queue, buffer, buffer_offset, len)?;
        let file = self.arc();

        Executor::new().spawn(async move {
            let outcome = file.write_chunks(file_offset, len, WriteSource::Vmo(&source)).await;
            let status = outcome.inode_error.or(outcome.chunk_error).map_or(SysError::Success, SysError::from);

            drop(source);
            drop(file);
            slot.complete(IoCompletion { cookie, bytes: outcome.bytes, status: status as usize });
        });

        Ok(0)
    }

    async fn truncate(&self, new_size: usize) -> Result<(), InvocationError> {
        let size = u32::try_from(new_size).map_err(|_| InvocationError::InvalidArgument)?;
        let _guard = self.file_vmo.io_lock.lock().await;
        if self.file_vmo.is_executing() {
            return Err(InvocationError::TextBusy);
        }
        let mut inode = *self.inode_data.read();
        if inode.mode & 0xf000 != 0x8000 || inode.dir_acl != 0 {
            return Err(InvocationError::UnsupportedOperation);
        }
        if size == inode.size {
            return Ok(());
        }

        let now = get_realtime().0 as u32;
        inode.mtime = now;
        inode.ctime = now;

        if size > inode.size {
            inode.size = size;
            self.fs.write_inode(self.inode_num, &inode).await?;
            *self.inode_data.write() = inode;
            return Ok(());
        }

        let plan = self.fs.plan_shrink(inode, size).await?;
        let block_size = self.fs.metadata_block_size()? as usize;
        let dirty_tail = if new_size % block_size != 0 && self.fs.resolve_file_block(&inode, new_size / block_size).await? != 0 {
            let page_offset = new_size - new_size % PAGE_SIZE_4K;
            self.file_vmo.get_frame_locked(page_offset, inode.size as usize).await?;
            Some(new_size - page_offset - new_size % block_size)
        } else {
            None
        };

        // Reserve all edited metadata blocks before publishing any pointer change.
        self.fs.write_inode_and_tables(self.inode_num, &plan.inode, &plan.edits).await?;
        *self.inode_data.write() = plan.inode;
        self.file_vmo.truncate_cached_locked(new_size, dirty_tail);
        if dirty_tail.is_some() && plan.inode.links_count != 0 {
            self.fs.dirty_files.lock().insert(self.inode_num, self.arc());
        }
        self.fs.queue_retired_blocks(plan.retired);
        Ok(())
    }

    async fn copy_pages_into_vmo_locked(&self, offset: usize, bytes: usize, backing: &AnonymousVmo) -> Result<(), InvocationError> {
        let page = PageSize::Size4K.bytes();

        for dst_offset in (0..bytes).step_by(page) {
            let src_offset = offset + dst_offset;
            let count = (bytes - dst_offset).min(page);
            let frame = backing.get_page(dst_offset).map_err(|_| InvocationError::OutOfMemory)?;
            let dst_virt = frame.virt();

            if let Some(src_frame) = self.file_vmo.cached_frame(src_offset) {
                unsafe {
                    core::ptr::copy_nonoverlapping(src_frame.virt() as *const u8, dst_virt as *mut u8, count);
                }
            } else {
                let read = self.read_at_phys(src_offset, frame.phys(), count).await?;
                if read != count {
                    return Err(InvocationError::Io);
                }
            }

            unsafe {
                (dst_virt as *mut u8).add(count).write_bytes(0, page - count);
            }
        }

        Ok(())
    }

    pub async fn flush_dirty_pages(&self) -> Result<(), Ext2Error> {
        let _guard = self.file_vmo.io_lock.lock().await;
        self.flush_dirty_pages_locked().await
    }

    async fn sync(&self) -> Result<(), InvocationError> {
        let _guard = self.file_vmo.io_lock.lock().await;
        let inode = *self.inode_data.read();

        // no name leads to it any more, so there's nothing to keep
        if inode.links_count == 0 {
            return Ok(());
        }
        if !inode.is_symlink() && inode.mode & 0xf000 != 0x8000 {
            return Err(InvocationError::UnsupportedOperation);
        }

        self.flush_dirty_pages_locked().await?;
        self.fs.flush_to_disk().await
    }

    async fn flush_dirty_pages_locked(&self) -> Result<(), Ext2Error> {
        let inode = *self.inode_data.read();
        if inode.links_count == 0 {
            self.release_reservations_from(0);
            return Ok(());
        }
        let size = inode.size as usize;

        for (offset, frame, writeback) in self.file_vmo.dirty_frames() {
            let remaining = size.checked_sub(offset).filter(|&bytes| bytes != 0).ok_or(Ext2Error::InvalidMetadata)?;

            match writeback {
                FilePageWriteback::Page => {
                    self.write_page_locked(offset, frame.phys(), remaining.min(PAGE_SIZE_4K)).await?;
                },
                FilePageWriteback::TailBlock { offset: within_page } => {
                    let block_size = self.fs.metadata_block_size()? as usize;
                    self.write_page_locked(offset + within_page, frame.phys() + within_page, block_size).await?;
                },
            }
            self.file_vmo.clear_dirty(offset);
        }

        // Unlink can enqueue a link-count change without any dirty pages.
        let inode = *self.inode_data.read();
        self.fs.write_inode(self.inode_num, &inode).await?;
        self.fs.dirty_files.lock().remove(&self.inode_num);
        Ok(())
    }

    async fn write_page_locked(&self, offset: usize, src_phys: usize, bytes: usize) -> Result<(), Ext2Error> {
        let block_size = self.fs.metadata_block_size()? as usize;
        let first_block = offset / block_size;
        let block_count = bytes.div_ceil(block_size);
        let sectors = self.fs.sectors_per_block;

        for index in 0..block_count {
            let file_block = first_block + index;
            let mut inode = *self.inode_data.read();
            let mut disk_block = self.fs.resolve_file_block(&inode, file_block).await?;

            if disk_block == 0 {
                let reserved = self.reservations.lock().get(&file_block).is_some_and(|&blocks| blocks != 0);
                let allocation = if reserved { Allocation::Reserved } else { Allocation::Unreserved };
                disk_block = self.fs.allocate_file_block(&mut inode, file_block, allocation).await?;
                *self.inode_data.write() = inode;
            }
            if let Some(blocks) = self.reservations.lock().remove(&file_block) {
                self.fs.release_blocks(u64::from(blocks));
            }

            let sector = u64::from(disk_block) * u64::from(sectors);
            let block_phys = src_phys + index * block_size;
            self.fs
                .partition
                .write_sectors(sector, sectors, block_phys as u64)
                .map_err(|_| Ext2Error::BlockWrite)?
                .await
                .map_err(|_| Ext2Error::BlockWrite)?;
        }

        let inode = *self.inode_data.read();
        self.fs.write_inode(self.inode_num, &inode).await
    }

    fn page_blocks(&self, page_offset: usize, size: usize) -> Result<core::ops::Range<usize>, Ext2Error> {
        let block_size = self.fs.metadata_block_size()? as usize;
        let end = (page_offset + PAGE_SIZE_4K).min(size);
        Ok(page_offset / block_size..end.div_ceil(block_size))
    }

    async fn charge_page(&self, page_offset: usize, size: usize) -> Result<Charge, Ext2Error> {
        let inode = *self.inode_data.read();
        let mut charge = Charge::default();
        for block in self.page_blocks(page_offset, size)? {
            if self.reservations.lock().contains_key(&block) {
                continue;
            }
            let needed = self.fs.blocks_needed(&inode, block).await?;
            charge.blocks[charge.len] = (block, needed);
            charge.len += 1;
            charge.total += u64::from(needed);
        }
        self.fs.reserve_blocks(charge.total).await?;
        let mut reservations = self.reservations.lock();
        for &(block, needed) in &charge.blocks[..charge.len] {
            reservations.insert(block, needed);
        }
        Ok(charge)
    }

    fn uncharge(&self, charge: Charge) {
        let mut reservations = self.reservations.lock();
        for (block, _) in &charge.blocks[..charge.len] {
            reservations.remove(block);
        }
        self.fs.release_blocks(charge.total);
    }

    fn release_reservations_from(&self, first_block: usize) {
        let dropped = self.reservations.lock().split_off(&first_block);
        self.fs.release_blocks(dropped.values().map(|&blocks| u64::from(blocks)).sum());
    }
}

impl Drop for Ext2File {
    fn drop(&mut self) {
        self.release_reservations_from(0);
        let inode = *self.inode_data.read();
        if inode.links_count == 0 {
            self.fs.queue_orphan(self.inode_num, inode);
        }
    }
}

impl PagedBackingStore for Ext2File {
    fn page_for_mapping(&self, offset: usize) -> Result<MappingPage, ()> { self.file_vmo.page_for_mapping(offset) }
}

#[async_trait]
impl KernelFile for Ext2File {
    async fn change_metadata(&self, change: FileMetadataChange) -> Result<(), InvocationError> {
        let _guard = self.file_vmo.io_lock.lock().await;
        let mut inode = *self.inode_data.read();

        if (!inode.is_symlink() && inode.mode & 0xf000 != 0x8000) || inode.links_count == 0 {
            return Err(InvocationError::UnsupportedOperation);
        };
        match change {
            FileMetadataChange::Permissions(new) => {
                const PERMISSION_MASK: u16 = 0o707;
                if new & !PERMISSION_MASK != 0 {
                    return Err(InvocationError::InvalidArgument);
                };
                inode.mode = (inode.mode & !PERMISSION_MASK) | new;
            },
            FileMetadataChange::Owner(new) => {
                if new.0 == inode.uid {
                    return Ok(());
                }
                inode.uid = new.0;
            },
            FileMetadataChange::Times { accessed, modified } => {
                let now = get_realtime().0 as u32;
                if !inode.apply_times(accessed, modified, now)? {
                    return Ok(());
                }
            },
        }

        inode.ctime = get_realtime().0 as u32;
        self.fs.write_inode(self.inode_num, &inode).await?;
        *self.inode_data.write() = inode;
        Ok(())
    }

    async fn fs_stats(&self) -> Result<FsStats, InvocationError> { Ok(self.fs.stats()) }

    fn locks(&self) -> Option<&FileLocks> { Some(&self.locks) }
}

#[async_trait]
impl VfsNode for Ext2File {
    async fn read_at_phys(&self, offset: usize, dest_phys: usize, len: usize) -> Result<usize, VfsReadError> {
        if offset % PAGE_SIZE_4K != 0 || len > PAGE_SIZE_4K {
            return Err(VfsReadError::InvalidArgument);
        }

        let file_size = self.inode_data.read().size as usize;
        if offset >= file_size {
            return Ok(0);
        }

        let bytes_available = file_size - offset;
        let read_len = core::cmp::min(bytes_available, len);
        if read_len == 0 {
            return Ok(0);
        }

        let block_size = self.fs.metadata_block_size().map_err(|_| VfsReadError::Io)? as usize;
        let block_count = read_len.div_ceil(block_size);
        let start_file_block = offset / block_size;

        let mut block_ids = [0u32; PAGE_SIZE_4K / 1024];
        let inode = *self.inode_data.read();
        let blocks = &mut block_ids[..block_count];
        for (index, block) in blocks.iter_mut().enumerate() {
            *block = self.fs.resolve_file_block(&inode, start_file_block + index).await.map_err(|error| match error {
                Ext2Error::OutOfMemory => VfsReadError::OutOfMemory,
                _ => VfsReadError::Io,
            })?;
        }

        let sectors = self.fs.sectors_per_block;
        let is_contiguous = blocks[0] != 0 && blocks.windows(2).all(|pair| pair[0].checked_add(1) == Some(pair[1]));

        if is_contiguous {
            let first_sector = u64::from(blocks[0]) * u64::from(sectors);
            let count = block_count as u32 * sectors;
            self.fs
                .partition
                .read_sectors(first_sector, count, dest_phys as u64)
                .map_err(|_| VfsReadError::Io)?
                .await
                .map_err(|_| VfsReadError::Io)?;
        } else {
            for (index, &block) in blocks.iter().enumerate() {
                let phys = dest_phys + index * block_size;
                if block == 0 {
                    unsafe {
                        let virt = phys + *DIRECT_MAP_OFFSET;
                        core::ptr::write_bytes(virt as *mut u8, 0, block_size);
                    }
                } else {
                    let sector = u64::from(block) * u64::from(sectors);
                    self.fs
                        .partition
                        .read_sectors(sector, sectors, phys as u64)
                        .map_err(|_| VfsReadError::Io)?
                        .await
                        .map_err(|_| VfsReadError::Io)?;
                }
            }
        }

        Ok(read_len)
    }

    fn size(&self) -> usize { self.inode_data.read().size as usize }

    fn node_type(&self) -> VfsNodeType { VfsNodeType::File }
}

struct IoBufferRange {
    _backing: Arc<dyn PagedBackingStore>,
    frames: Vec<Arc<Frame4K>>,
    first_byte: usize,
}

impl IoBufferRange {
    fn new(backing: Arc<dyn PagedBackingStore>, offset: usize, len: usize) -> Result<Self, InvocationError> {
        let vmo = backing.as_anonymous().ok_or(InvocationError::UnsupportedOperation)?;
        let end = offset.checked_add(len).ok_or(InvocationError::InvalidArgument)?;

        if len == 0 || end > vmo.len() {
            return Err(InvocationError::InvalidArgument);
        };

        let first_page = offset - offset % PAGE_SIZE_4K;
        let page_count = (end - first_page).div_ceil(PAGE_SIZE_4K);
        let mut frames = Vec::new();
        frames.try_reserve_exact(page_count).map_err(|_| InvocationError::OutOfMemory)?;

        for page in 0..page_count {
            let frame = vmo.get_page(first_page + page * PAGE_SIZE_4K).map_err(|_| InvocationError::OutOfMemory)?;
            frames.push(frame);
        }

        Ok(Self { _backing: backing, frames, first_byte: offset % PAGE_SIZE_4K })
    }

    fn copy_from_cache(&self, offset: usize, src: usize, len: usize) {
        self.for_each_part(offset, len, |addr, copied, count| unsafe {
            copy_mapped_bytes((src + copied) as *const u8, addr as *mut u8, count);
        });
    }

    fn copy_to_cache(&self, offset: usize, dst: usize, len: usize) {
        self.for_each_part(offset, len, |addr, copied, count| unsafe {
            copy_mapped_bytes(addr as *const u8, (dst + copied) as *mut u8, count);
        });
    }

    fn for_each_part(&self, offset: usize, len: usize, mut visit: impl FnMut(usize, usize, usize)) {
        let start = self.first_byte + offset;
        let mut copied = 0;

        while copied < len {
            let pos = start + copied;
            let within_page = pos % PAGE_SIZE_4K;
            let frame = &self.frames[pos / PAGE_SIZE_4K];
            let count = (len - copied).min(PAGE_SIZE_4K - within_page);

            visit(frame.virt() + within_page, copied, count);
            copied += count;
        }
    }
}

#[derive(Default)]
struct WriteOutcome {
    bytes: usize,
    chunk_error: Option<InvocationError>,
    inode_error: Option<InvocationError>,
}

enum WriteSource<'a> {
    Pointer { address: usize, staging: Vec<u8>, ctx: InvokeContext<'a> },
    Vmo(&'a IoBufferRange),
}

impl WriteSource<'_> {
    fn stage(&mut self, offset: usize, count: usize) -> Result<(), InvocationError> {
        let Self::Pointer { address, staging, ctx } = self else {
            return Ok(());
        };

        // The blocking adapter checks address + len before entering the loop.
        unsafe { ctx.read_buffer(*address + offset, &mut staging[..count]) }
    }

    fn copy_into_cache(&self, offset: usize, dst: usize, count: usize) {
        match self {
            Self::Pointer { staging, .. } => unsafe {
                core::ptr::copy_nonoverlapping(staging.as_ptr(), dst as *mut u8, count);
            },
            Self::Vmo(range) => range.copy_to_cache(offset, dst, count),
        }
    }
}

fn validate_write_range(offset: usize, len: usize) -> Result<(), InvocationError> {
    if offset.checked_add(len).is_none_or(|end| end > u32::MAX as usize) {
        return Err(InvocationError::InvalidArgument);
    }
    Ok(())
}
