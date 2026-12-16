use crate::object::HandleAuthority;
use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::fmt::Debug;

use async_trait::async_trait;
use vpacket::volume::{VolumeInfo, VOLUME_INFO_SIZE};
use vespertine_abi::{
    AccessRights, Delegation, FsStats, HandleID, Invocation, PartitionGuid, VolumeInventoryOp, VolumeOp
};

use crate::executor::async_mutex::AsyncMutex;
use crate::object::InvocationResult;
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
use crate::process::current_process;
use crate::storage::fs::backing::{
    DirRef, Identity, Rights, RootIssuer,
};
use crate::storage::fs::{
    DiskUsage,
};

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

    async fn export_subtree(&self, namespace: HandleID, path: &str, ceiling: AccessRights, limit: Delegation) -> InvocationResult<usize> {
        self.max_ceiling.err_if_no(ceiling)?;
        ceiling.err_if_no(AccessRights::TRAVERSE)?;

        let proc = current_process().ok_or(InvocationError::InvalidHandle)?;

        let entry = {
            let handles = proc.handles.read();
            let entry = handles.resolve_entry(namespace, AccessRights::TRAVERSE)?;
            entry.derive(entry.authority)?
        };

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
        let calling_rights = authority.rights;
        let proc = current_process().ok_or(InvocationError::InvalidHandle)?;
        match invocation {
            Invocation::Volume(VolumeOp::Mount { ceiling }) => {
                calling_rights.err_if_no(AccessRights::CREATE)?;
                self.max_ceiling.err_if_no(ceiling)?;
                ceiling.err_if_no(AccessRights::TRAVERSE)?;
                let issuer = self.issuer().await?;
                let grant = BackingGrant::issued(issuer.as_ref(), Some(self.identity.clone()), Rights::for_tree(ceiling)).await?;
                let handle = proc.handles.write().insert_entry(grant.into_entry_with(authority.delegation));
                Ok(handle.0)
            },
            Invocation::Volume(VolumeOp::ExportSubtree { namespace, path_ptr, path_len, ceiling }) => {
                calling_rights.err_if_no(AccessRights::CREATE)?;
                let path = copy_path(path_ptr, path_len, ctx)?;
                self.export_subtree(namespace, &path, ceiling, authority.delegation).await
            },
            Invocation::Volume(VolumeOp::GetDiskUsage { buffer_ptr }) => {
                calling_rights.err_if_no(AccessRights::READ)?;
                let stats = self.fs_stats().await?;
                let block_size = u64::from(stats.block_size);
                let total = stats.total_blocks * block_size;
                let used = stats.total_blocks.saturating_sub(stats.free_blocks) * block_size;

                let mut bytes = [0u8; 16];
                bytes[..8].copy_from_slice(&total.to_le_bytes());
                bytes[8..].copy_from_slice(&used.to_le_bytes());
                unsafe { ctx.write_buffer(buffer_ptr, &bytes)? };
                Ok(bytes.len())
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

#[derive(Debug)]
pub struct VolumeInventory {
    entries: Vec<AttachedVolume>,
}

impl VolumeInventory {
    pub(crate) fn new(volumes: impl IntoIterator<Item = (VolumeInfo, Arc<Volume>)>) -> Arc<Self> {
        let entries = volumes.into_iter()
            .map(|(info, volume)| AttachedVolume { info, volume })
            .collect();
        Arc::new(Self { entries })
    }

    fn attached(&self, attachment: usize) -> InvocationResult<&AttachedVolume> {
        self.entries.iter().find(|entry| entry.info.attachment == attachment as u64)
            .ok_or(InvocationError::NotFound)
    }
}

#[async_trait]
impl KernelObject for VolumeInventory {
    fn type_name(&self) -> &'static str { "VolumeInventory" }
    
    async fn invoke(&self, invocation: Invocation, authority: HandleAuthority, ctx: InvokeContext<'_>) -> InvocationResult<usize> {
        let calling_rights = authority.rights;
        match invocation {
            Invocation::VolumeInventory(VolumeInventoryOp::Acquire { attachment }) => {
                calling_rights.err_if_no(AccessRights::CREATE)?;
                let entry = self.entries.iter().find(|entry| entry.info.attachment == attachment as u64)
                    .ok_or(InvocationError::NotFound)?;

                let process = current_process().ok_or(InvocationError::InvalidHandle)?;
                let handle = process.handles.write().insert(entry.volume.clone(), AccessRights::READ | AccessRights::CREATE);
                Ok(handle.0)
            },
            Invocation::VolumeInventory(VolumeInventoryOp::Count) => {
                calling_rights.err_if_no(AccessRights::READ)?;
                Ok(self.entries.len())
            },
            Invocation::VolumeInventory(VolumeInventoryOp::Describe { index, buffer_ptr, len }) => {
                calling_rights.err_if_no(AccessRights::READ)?;
                if len < VOLUME_INFO_SIZE {
                    return Err(InvocationError::InvalidArgument);
                }
                let entry = self.entries.get(index).ok_or(InvocationError::NotFound)?;
                let bytes = entry.info.encode().map_err(|_| InvocationError::InvalidArgument)?;
                if bytes.len() != VOLUME_INFO_SIZE {
                    return Err(InvocationError::InvalidArgument);
                }
                unsafe { ctx.write_buffer(buffer_ptr, &bytes)? };
                Ok(bytes.len())
            },
            Invocation::VolumeInventory(VolumeInventoryOp::CreateSystemInfo { attachment }) => {
                calling_rights.err_if_no(AccessRights::CREATE)?;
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

