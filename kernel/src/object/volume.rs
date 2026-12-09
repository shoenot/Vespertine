use alloc::boxed::Box;
use alloc::sync::Arc;
use core::fmt::Debug;

use async_trait::async_trait;
use vespertine_abi::{
    AccessRights,
    HandleID,
    Invocation,
    UserID,
    VolumeOp,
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
use crate::process::current_process;
use crate::storage::fs::backing::{
    Identity,
    Rights,
    RootIssuer,
};
use crate::storage::fs::{
    DiskUsage,
    FilesystemStats,
};

#[derive(Debug)]
pub struct MountedFilesystem {
    pub issuer: Arc<dyn RootIssuer>,
    pub stats: Arc<dyn FilesystemStats>,
}

#[async_trait]
pub trait VolumeBackend: Debug + Send + Sync {
    async fn open_root(&self) -> Result<MountedFilesystem, InvocationError>;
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

    async fn issuer(&self) -> Result<Arc<dyn RootIssuer>, InvocationError> {
        let mut mounted = self.mounted.lock().await;
        if mounted.is_none() {
            *mounted = Some(self.backend.open_root().await?);
        }
        Ok(mounted.as_ref().unwrap().issuer.clone())
    }

    async fn export_subtree(
        &self, namespace: HandleID, path: &str, ceiling: AccessRights, user: UserID, select_account: bool,
    ) -> Result<usize, InvocationError> {
        self.max_ceiling.err_if_no(ceiling)?;
        ceiling.err_if_no(AccessRights::TRAVERSE)?;

        let proc = current_process().ok_or(InvocationError::InvalidHandle)?;
        let entry = {
            let handles = proc.handles.read();
            let entry = handles.resolve_entry(namespace, AccessRights::TRAVERSE)?;
            entry.attenuated(entry.rights, entry.descendant_rights)?
        };
        let account_root = if select_account { Some(self.issuer().await?.issue(user)) } else { None };
        let grant = ProcessNamespace::export_for_volume(&entry, path, ceiling, &self.identity, account_root).await?;
        let handle = proc.handles.write().insert_entry(grant.into_entry());
        Ok(handle.0)
    }

    pub async fn disk_usage(&self) -> Result<DiskUsage, InvocationError> {
        let stats = {
            let mounted = self.mounted.lock().await;
            let fs = mounted.as_ref().ok_or(InvocationError::WouldBlock)?;
            fs.stats.clone()
        };

        Ok(stats.disk_usage())
    }
}

#[async_trait]
impl KernelObject for Volume {
    fn type_name(&self) -> &'static str { "Volume" }

    async fn invoke(&self, invocation: Invocation, calling_rights: AccessRights, ctx: InvokeContext<'_>) -> Result<usize, InvocationError> {
        let proc = current_process().ok_or(InvocationError::InvalidHandle)?;
        match invocation {
            Invocation::Volume(VolumeOp::Mount { ceiling }) => {
                calling_rights.err_if_no(AccessRights::CREATE)?;
                self.max_ceiling.err_if_no(ceiling)?;
                ceiling.err_if_no(AccessRights::TRAVERSE)?;
                let issuer = self.issuer().await?;
                let grant =
                    BackingGrant::issued(issuer.as_ref(), proc.credentials.user(), Some(self.identity.clone()), Rights::for_tree(ceiling))
                        .await?;
                let handle = proc.handles.write().insert_entry(grant.into_entry());
                Ok(handle.0)
            },
            Invocation::Volume(VolumeOp::ExportSubtree { namespace, path_ptr, path_len, ceiling }) => {
                calling_rights.err_if_no(AccessRights::CREATE)?;
                let path = copy_path(path_ptr, path_len, ctx)?;
                self.export_subtree(namespace, &path, ceiling, proc.credentials.user(), false).await
            },
            Invocation::Volume(VolumeOp::ExportSubtreeForUser { namespace, path_ptr, path_len, ceiling, user }) => {
                calling_rights.err_if_no(AccessRights::CREATE)?;
                if !proc.credentials.is_system() {
                    return Err(InvocationError::AccessDenied);
                }
                let path = copy_path(path_ptr, path_len, ctx)?;
                self.export_subtree(namespace, &path, ceiling, user, true).await
            },
            Invocation::Volume(VolumeOp::GetDiskUsage { buffer_ptr }) => {
                calling_rights.err_if_no(AccessRights::READ)?;
                let usage = self.disk_usage().await?;

                let mut bytes = [0u8; 16];
                bytes[..8].copy_from_slice(&usage.total_bytes.to_le_bytes());
                bytes[8..].copy_from_slice(&usage.used_bytes.to_le_bytes());

                unsafe { ctx.write_buffer(buffer_ptr, &bytes)? };
                Ok(bytes.len())
            },
            _ => Err(InvocationError::UnsupportedOperation),
        }
    }
}
