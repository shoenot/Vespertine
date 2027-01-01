use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec::Vec;
use vespertine_common::once::KernelOnceCell;
use core::fmt::Debug;

use async_trait::async_trait;
use vespertine_abi::{
    AccessRights,
    Delegation,
    FsStats,
    Invocation,
    View,
    VolumeInventoryOp,
    VolumeOp,
};
use vpacket::volume::{
    VOLUME_INFO_SIZE,
    VolumeInfo,
};

use crate::executor::async_mutex::AsyncMutex;
use crate::object::help::RightsWrapper;
use crate::object::invoke::{
    InvocationError,
    InvokeContext,
};
use crate::object::namespace::copy_path;
use crate::object::namespace::resolver::adapter::{
    BackingGrant,
    ProcessNamespace,
};
use crate::object::obj::KernelObject;
use crate::object::system::System;
use crate::object::{
    HandleAuthority,
    HandleEntry,
    InvocationResult,
    reply,
};
use crate::process::current_process;
use crate::storage::blockdev::{AsyncBlockDevice, BlockError};
use crate::storage::fs::Ext2Backend;
use crate::storage::fs::backing::{
    DirRef,
    Identity,
    Rights,
    RootIssuer,
};
use crate::storage::partition::gpt::GptTable;
use crate::sync::IrqTicketLock;

#[derive(Debug)]
pub struct MountedFilesystem {
    pub issuer: Arc<dyn RootIssuer>,
    pub root: DirRef,
}

#[async_trait]
pub trait VolumeBackend: Debug + Send + Sync {
    async fn open_root(&self) -> InvocationResult<MountedFilesystem>;
}

#[derive(Debug)]
pub struct Volume {
    backend: Arc<dyn VolumeBackend>,
    identity: Identity,
    max_ceiling: AccessRights,
    mounted: AsyncMutex<Option<MountedFilesystem>>,
}

impl Volume {
    pub fn new(backend: Arc<dyn VolumeBackend>, max_ceiling: AccessRights) -> Arc<Self> {
        Arc::new(Self { backend, identity: Arc::new(()), max_ceiling, mounted: AsyncMutex::new(None) })
    }

    async fn issuer(&self) -> InvocationResult<Arc<dyn RootIssuer>> {
        let mut mounted = self.mounted.lock().await;
        if mounted.is_none() {
            *mounted = Some(self.backend.open_root().await?);
        }
        Ok(mounted.as_ref().unwrap().issuer.clone())
    }

    async fn export_subtree(
        &self, namespace: &HandleEntry, path: &str, ceiling: AccessRights, limit: Delegation,
    ) -> InvocationResult<usize> {
        self.max_ceiling.err_if_no(ceiling)?;
        ceiling.err_if_no(AccessRights::TRAVERSE)?;

        let proc = current_process().ok_or(InvocationError::InvalidHandle)?;
        let entry = namespace.derive(namespace.authority)?;

        let grant = ProcessNamespace::export_for_volume(&entry, path, ceiling, &self.identity).await?;
        let delegation = entry.authority.delegation.min(limit);
        let handle = proc.handles.write().insert_entry(grant.into_entry_with(delegation));
        Ok(handle.0)
    }

    pub async fn fs_stats(&self) -> InvocationResult<FsStats> {
        let root = {
            let mounted = self.mounted.lock().await;
            mounted.as_ref().ok_or(InvocationError::WouldBlock)?.root.clone()
        };
        root.fs_stats().await
    }
}

#[async_trait]
impl KernelObject for Volume {
    fn type_name(&self) -> &'static str { "Volume" }

    async fn invoke(&self, invocation: Invocation, authority: HandleAuthority, ctx: InvokeContext<'_>) -> InvocationResult<usize> {
        let proc = current_process().ok_or(InvocationError::InvalidHandle)?;
        match invocation {
            Invocation::Volume(VolumeOp::Mount { ceiling }) => {
                self.max_ceiling.err_if_no(ceiling)?;
                ceiling.err_if_no(AccessRights::TRAVERSE)?;
                let issuer = self.issuer().await?;
                let grant = BackingGrant::issued(issuer.as_ref(), Some(self.identity.clone()), Rights::for_tree(ceiling)).await?;
                let handle = proc.handles.write().insert_entry(grant.into_entry_with(authority.delegation));
                Ok(handle.0)
            },
            Invocation::Volume(VolumeOp::ExportSubtree { namespace, path_ptr, path_len, ceiling }) => {
                let path = copy_path(path_ptr, path_len, ctx)?;
                self.export_subtree(ctx.handle(namespace)?, &path, ceiling, authority.delegation).await
            },
            Invocation::Describe { view: View::DiskUsage, buffer_ptr, len } => {
                let stats = self.fs_stats().await?;
                let block_size = u64::from(stats.block_size);
                let total = stats.total_blocks * block_size;
                let used = stats.total_blocks.saturating_sub(stats.free_blocks) * block_size;

                let mut bytes = [0u8; 16];
                bytes[..8].copy_from_slice(&total.to_le_bytes());
                bytes[8..].copy_from_slice(&used.to_le_bytes());
                unsafe { reply(ctx, buffer_ptr, len, &bytes) }
            },
            _ => Err(InvocationError::UnsupportedOperation),
        }
    }
}

#[derive(Debug)]
struct AttachedVolume {
    info: VolumeInfo,
    volume: Arc<Volume>,
}

static INVENTORY: KernelOnceCell<Arc<VolumeInventory>> = KernelOnceCell::new();

pub fn inventory() -> Arc<VolumeInventory> {
    INVENTORY.get_or_init(|| Arc::new(VolumeInventory { entries: IrqTicketLock::new(Vec::new()) })).clone()
}

#[derive(Debug)]
pub struct VolumeInventory {
    entries: IrqTicketLock<Vec<Arc<AttachedVolume>>>,
}

impl VolumeInventory {
    pub async fn attach_disk(&self, disk: Arc<dyn AsyncBlockDevice>) -> Result<(), BlockError> {
        let gpt = GptTable::parse(disk).await?;
        let mut entries = self.entries.lock();
        for partition in gpt.partitions {
            let info = VolumeInfo {
                attachment: entries.len() as u64 + 1,
                unique_guid: partition.unique_guid,
                type_guid: partition.type_guid,
                start_sector: partition.start_sector,
                total_sectors: partition.total_sectors,
            };
            let volume = Volume::new(Arc::new(Ext2Backend::new(partition)), AccessRights::all());
            entries.push(Arc::new(AttachedVolume { info, volume }));
        }
        Ok(())
    }

    fn attached(&self, attachment: usize) -> InvocationResult<Arc<AttachedVolume>> {
        self.entries.lock().iter().find(|entry| entry.info.attachment == attachment as u64).cloned().ok_or(InvocationError::NotFound)
    }
}

#[async_trait]
impl KernelObject for VolumeInventory {
    fn type_name(&self) -> &'static str { "VolumeInventory" }

    async fn invoke(&self, invocation: Invocation, _authority: HandleAuthority, ctx: InvokeContext<'_>) -> InvocationResult<usize> {
        match invocation {
            Invocation::VolumeInventory(VolumeInventoryOp::Acquire { attachment }) => {
                let entry = self.attached(attachment)?;
                let process = current_process().ok_or(InvocationError::InvalidHandle)?;
                let handle = process.handles.write().insert(entry.volume.clone(), AccessRights::READ | AccessRights::CREATE);
                Ok(handle.0)
            },
            Invocation::VolumeInventory(VolumeInventoryOp::Count) => Ok(self.entries.lock().len()),
            Invocation::VolumeInventory(VolumeInventoryOp::Describe { index, buffer_ptr, len }) => {
                if len < VOLUME_INFO_SIZE {
                    return Err(InvocationError::InvalidArgument);
                }
                let entry = self.entries.lock().get(index).cloned().ok_or(InvocationError::NotFound)?;
                let bytes = entry.info.encode().map_err(|_| InvocationError::InvalidArgument)?;
                if bytes.len() != VOLUME_INFO_SIZE {
                    return Err(InvocationError::InvalidArgument);
                }
                unsafe { ctx.write_buffer(buffer_ptr, &bytes)? };
                Ok(bytes.len())
            },
            Invocation::VolumeInventory(VolumeInventoryOp::CreateSystemInfo { attachment }) => {
                let entry = self.attached(attachment)?;
                let system = Arc::new(System::new(entry.volume.clone()));

                let process = current_process().ok_or(InvocationError::InvalidHandle)?;
                let handle = process.handles.write().insert(system, AccessRights::READ);
                Ok(handle.0)
            },
            _ => Err(InvocationError::UnsupportedOperation),
        }
    }
}
