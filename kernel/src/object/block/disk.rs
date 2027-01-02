use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::mem::MaybeUninit;
use core::slice;

use async_trait::async_trait;
use vespertine_abi::{
    AccessRights,
    BlockFlags,
    DeviceNodeId,
    DiskInfo,
    DiskOp,
    Invocation,
    PartitionInfo,
    View,
};

use super::BlockQueue;
use crate::memory::{
    Frame4K,
    PAGE_SIZE_4K,
};
use crate::object::device::bytes_of;
use crate::object::invoke::{
    InvocationError,
    InvokeContext,
};
use crate::object::volume::Volume;
use crate::object::{
    HandleAuthority,
    InvocationResult,
    KernelObject,
    reply,
};
use crate::process::current_process;
use crate::storage::blockdev::{
    AsyncBlockDevice,
    SECTOR_SIZE,
    Segment,
};
use crate::storage::fs::Ext2Backend;
use crate::storage::partition::Partition;
use crate::sync::IrqTicketLock;

#[derive(Debug)]
pub struct Disk {
    pub node: DeviceNodeId,
    pub unit: u32,
    pub queue: Arc<BlockQueue>,
    /// never overlap, so no block belongs to two filesystems
    volumes: IrqTicketLock<Vec<Arc<Volume>>>,
}

impl Disk {
    pub fn new(node: DeviceNodeId, unit: u32, queue: Arc<BlockQueue>) -> Self {
        Self { node, unit, queue, volumes: IrqTicketLock::new(Vec::new()) }
    }

    pub fn create_volume(&self, info: PartitionInfo) -> InvocationResult<Arc<Volume>> {
        let info = PartitionInfo { node: self.node, unit: self.unit, ..info };
        let geometry = self.queue.geometry();
        let block = geometry.sectors_per_logical_block();
        let end = info.start_sector.checked_add(info.total_sectors).ok_or(InvocationError::InvalidArgument)?;
        if info.total_sectors == 0 || info.start_sector % block != 0 || info.total_sectors % block != 0 || end > geometry.sectors {
            return Err(InvocationError::InvalidArgument);
        }

        let mut volumes = self.volumes.lock();
        for volume in volumes.iter() {
            let other = volume.info();
            let same_range = other.start_sector == info.start_sector && other.total_sectors == info.total_sectors;
            if same_range && other.unique_guid == info.unique_guid {
                return Ok(volume.clone());
            }
            if info.start_sector < other.start_sector + other.total_sectors && other.start_sector < end {
                return Err(InvocationError::ResourceBusy);
            }
        }

        let partition = Partition { 
            disk: self.queue.clone(), 
            start_sector: info.start_sector, 
            total_sectors: info.total_sectors 
        };
        let volume = Volume::new(Arc::new(Ext2Backend::new(partition)), info);
        volumes.push(volume.clone());
        Ok(volume)
    }

    /// offset and len must be whole logical blocks. returns less than len at the end of the disk
    async fn read(&self, offset: usize, buffer_ptr: usize, len: usize, ctx: InvokeContext<'_>) -> InvocationResult<usize> {
        let geometry = self.queue.geometry();
        let block = geometry.logical_block_size as usize;
        if offset % block != 0 || len % block != 0 {
            return Err(InvocationError::InvalidArgument);
        }
        ctx.validate_buffer(buffer_ptr, len)?;

        let sector_size = SECTOR_SIZE as usize;
        let len = len.min((geometry.sectors as usize * sector_size).saturating_sub(offset));
        let frame = Arc::new(Frame4K::allocate().ok_or(InvocationError::OutOfMemory)?);
        let mut done = 0;
        while done < len {
            let count = (len - done).min(PAGE_SIZE_4K);
            let sector = ((offset + done) / sector_size) as u64;
            self.queue.read(sector, Segment::new(frame.clone(), 0, count)).await.map_err(|_| InvocationError::Io)?;
            unsafe { ctx.write_buffer(buffer_ptr + done, slice::from_raw_parts(frame.virt() as *const u8, count))? };
            done += count;
        }
        Ok(len)
    }

    fn info(&self) -> DiskInfo {
        let geometry = self.queue.geometry();
        let mut flags = BlockFlags::new();
        if geometry.read_only {
            flags = flags | BlockFlags::READ_ONLY;
        }
        if geometry.can_flush {
            flags = flags | BlockFlags::FLUSH;
        }
        DiskInfo {
            node: self.node,
            sectors: geometry.sectors,
            logical_block_size: geometry.logical_block_size,
            flags,
            unit: self.unit,
            reserved: 0,
        }
    }
}

fn read_partition_info(info_ptr: usize, ctx: InvokeContext<'_>) -> InvocationResult<PartitionInfo> {
    let mut info = MaybeUninit::<PartitionInfo>::zeroed();
    unsafe {
        ctx.read_buffer(info_ptr, slice::from_raw_parts_mut(info.as_mut_ptr().cast(), size_of::<PartitionInfo>()))?;
        // all integers, so any bytes are valid
        Ok(info.assume_init())
    }
}

#[async_trait]
impl KernelObject for Disk {
    fn type_name(&self) -> &'static str { "Disk" }

    async fn invoke(&self, invocation: Invocation, authority: HandleAuthority, ctx: InvokeContext<'_>) -> InvocationResult<usize> {
        match invocation {
            Invocation::Read { offset, buffer_ptr, len } => self.read(offset, buffer_ptr, len, ctx).await,
            Invocation::Disk(DiskOp::CreateVolume { info_ptr }) => {
                let volume = self.create_volume(read_partition_info(info_ptr, ctx)?)?;
                let process = current_process().ok_or(InvocationError::InvalidHandle)?;
                let authority = HandleAuthority::direct(AccessRights::READ | AccessRights::CREATE, authority.delegation);
                Ok(process.handles.write().insert_with_authority(volume, authority).0)
            },
            Invocation::Describe { view: View::Disk, buffer_ptr, len } => unsafe {
                reply(ctx, buffer_ptr, len, bytes_of(&self.info()))
            },
            _ => Err(InvocationError::UnsupportedOperation),
        }
    }
}
