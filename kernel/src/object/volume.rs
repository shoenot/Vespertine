use alloc::boxed::Box;
use alloc::sync::Arc;
use core::fmt::Debug;

use async_trait::async_trait;
use vespertine_abi::{
    AccessRights,
    Delegation,
    Invocation,
    PartitionInfo,
    View,
    VolumeOp,
};

use crate::executor::async_mutex::AsyncMutex;
use crate::object::device::bytes_of;
use crate::object::fs::directory::{
    Directory,
    Filename,
};
use crate::object::help::RightsWrapper;
use crate::object::invoke::output::encode_fs_stat;
use crate::object::invoke::{
    InvocationError,
    InvokeContext,
};
use crate::object::namespace::copy_path;
use crate::object::namespace::resolver::adapter::ProcessNamespace;
use crate::object::obj::KernelObject;
use crate::object::{
    HandleAuthority,
    HandleEntry,
    InvocationResult,
    reply,
};
use crate::process::current_process;
use crate::storage::fs::backing::{
    Mount,
    Name,
};

#[async_trait]
pub trait VolumeBackend: Debug + Send + Sync {
    async fn open_root(&self) -> InvocationResult<Mount>;
}

#[derive(Debug)]
pub struct Volume {
    backend: Arc<dyn VolumeBackend>,
    info: PartitionInfo,
    mounted: AsyncMutex<Option<Mount>>,
}

impl Volume {
    pub fn new(backend: Arc<dyn VolumeBackend>, info: PartitionInfo) -> Arc<Self> {
        Arc::new(Self { backend, info, mounted: AsyncMutex::new(None) })
    }

    pub(crate) fn info(&self) -> &PartitionInfo { &self.info }

    async fn mount(&self) -> InvocationResult<Mount> {
        let mut mounted = self.mounted.lock().await;
        if mounted.is_none() {
            *mounted = Some(self.backend.open_root().await?);
        }
        Ok(mounted.as_ref().unwrap().clone())
    }

    /// fails until the volume has been attached somewhere
    async fn mounted(&self) -> InvocationResult<Mount> {
        self.mounted.lock().await.as_ref().cloned().ok_or(InvocationError::WouldBlock)
    }

    async fn export_subtree(
        &self, namespace: &HandleEntry, path: &str, ceiling: AccessRights, limit: Delegation,
    ) -> InvocationResult<usize> {
        ceiling.err_if_no(AccessRights::TRAVERSE)?;

        let proc = current_process().ok_or(InvocationError::InvalidHandle)?;
        let entry = namespace.derive(namespace.authority)?;

        let grant = ProcessNamespace::export_for_volume(&entry, path, ceiling, &self.mounted().await?.id).await?;
        let delegation = entry.authority.delegation.min(limit);
        let handle = proc.handles.write().insert_entry(grant.into_entry_with(delegation));
        Ok(handle.0)
    }
}

#[async_trait]
impl KernelObject for Volume {
    fn type_name(&self) -> &'static str { "Volume" }

    async fn invoke(&self, invocation: Invocation, authority: HandleAuthority, ctx: InvokeContext<'_>) -> InvocationResult<usize> {
        match invocation {
            Invocation::Volume(VolumeOp::Attach { directory, name_ptr, name_len }) => {
                let directory = ctx.handle(directory)?.object.as_any().downcast_ref::<Directory>().ok_or(InvocationError::NotDirectory)?;
                let name = unsafe { Filename::from_buffer(ctx, name_ptr, name_len)? };
                directory.attach(Name::new(&name.name)?, self.mount().await?)?;
                Ok(0)
            },
            Invocation::Volume(VolumeOp::ExportSubtree { namespace, path_ptr, path_len, ceiling }) => {
                let path = copy_path(path_ptr, path_len, ctx)?;
                self.export_subtree(ctx.handle(namespace)?, &path, ceiling, authority.delegation).await
            },
            Invocation::Describe { view: View::FsStats, buffer_ptr, len } => {
                let stats = self.mounted().await?.dir.fs_stats().await?;
                unsafe { reply(ctx, buffer_ptr, len, &encode_fs_stat(&stats)) }
            },
            Invocation::Describe { view: View::Partition, buffer_ptr, len } => unsafe {
                reply(ctx, buffer_ptr, len, bytes_of(&self.info))
            },
            _ => Err(InvocationError::UnsupportedOperation),
        }
    }
}
