use alloc::boxed::Box;
use alloc::sync::Arc;
use core::fmt::Debug;

use async_trait::async_trait;
use vespertine_abi::{AccessRights, Invocation, VolumeOp};

use crate::executor::async_mutex::AsyncMutex;
use crate::object::help::RightsWrapper;
use crate::object::invoke::{InvocationError, InvokeContext};
use crate::object::namespace::{NamespaceView, SubtreeGrant, copy_path};
use crate::object::obj::KernelObject;
use crate::process::current_process;

#[async_trait]
pub trait VolumeBackend: Debug + Send + Sync {
    async fn open_root(&self) -> Result<Arc<dyn KernelObject>, InvocationError>;
}

#[derive(Debug)]
pub struct VolumeIdentity {
    _private: (),
}

impl VolumeIdentity {
    pub fn new() -> Arc<Self> { Arc::new(Self { _private: () }) }
}

#[derive(Debug)]
pub struct Volume {
    backend: Arc<dyn VolumeBackend>,
    identity: Arc<VolumeIdentity>,
    max_ceiling: AccessRights,
    root: AsyncMutex<Option<Arc<dyn KernelObject>>>,
}

impl Volume {
    pub fn new(backend: Arc<dyn VolumeBackend>, max_ceiling: AccessRights) -> Arc<Self> {
        Arc::new(Self { backend, identity: VolumeIdentity::new(), max_ceiling, root: AsyncMutex::new(None) })
    }

    async fn mount(&self) -> Result<SubtreeGrant, InvocationError> {
        let mut mounted = self.root.lock().await;
        if let Some(root) = mounted.as_ref() {
            return Ok(SubtreeGrant::new(self.identity.clone(), root.clone()));
        }
        let root = self.backend.open_root().await?;
        if root.as_directory().is_none() { return Err(InvocationError::NotDirectory) }
        *mounted = Some(root.clone());
        Ok(SubtreeGrant::new(self.identity.clone(), root))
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
                let grant = self.mount().await?;
                let handle = proc.handles.write().insert(Arc::new(grant), ceiling);
                Ok(handle.0)
            },
            Invocation::Volume(VolumeOp::ExportSubtree { namespace, path_ptr, path_len, ceiling }) => {
                calling_rights.err_if_no(AccessRights::CREATE)?;
                self.max_ceiling.err_if_no(ceiling)?;
                ceiling.err_if_no(AccessRights::TRAVERSE)?;
                let path = copy_path(path_ptr, path_len, ctx)?;
                let object = {
                    let handles = proc.handles.read();
                    handles.resolve(namespace, AccessRights::TRAVERSE)?
                };
                let view = object.as_any().downcast_ref::<NamespaceView>()
                    .ok_or(InvocationError::InvalidArgument)?;

                let grant = view.export_subtree(
                    &path,
                    ceiling,
                    proc.credentials.user(),
                    &self.identity,
                ).await?;
                let handle = proc.handles.write().insert(Arc::new(grant), ceiling);
                Ok(handle.0)
            },
            _ => Err(InvocationError::UnsupportedOperation),
        }
    }
}
