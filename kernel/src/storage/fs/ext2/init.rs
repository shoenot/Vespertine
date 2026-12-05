use alloc::sync::Arc;
use alloc::vec::Vec;
use alloc::boxed::Box;
use async_trait::async_trait;
use vespertine_abi::{AccessRights, Invocation};

use crate::executor::Executor;
use crate::executor::async_mutex::AsyncMutex;
use crate::executor::async_sleep::sleep_async;
use crate::object::help::RightsWrapper;
use crate::object::invoke::InvocationError;
use crate::object::obj::KernelObject;
use crate::object::volume::VolumeBackend;
use crate::storage::blockdev::AsyncBlockDevice;
use crate::storage::fs::ext2::Ext2FileSystem;
use crate::storage::fs::ext2::mount::Ext2MountError;
use crate::storage::fs::ext2::obj::{
    Ext2Directory,
    Ext2File,
};
use crate::storage::partition::gpt::{GptPartition, GptTable};
use crate::sync::RwLock;

#[cfg(feature = "diagnostics")]
mod tests;

async fn ext2_writeback_daemon(fs: Arc<Ext2FileSystem>) {
    loop {
        // sleep 5 seconds
        sleep_async(5000).await;

        fs.reap_pending().await;

        let dirty: Vec<Arc<Ext2File>> = {
            let files = fs.dirty_files.lock();
            files.values().cloned().collect()
        };

        for file in dirty {
            if let Err(error) = file.flush_dirty_pages().await {
                crate::klogln!(Error, "Ext2", "Writeback failed for inode {}: {error:?}", file.inode_num);
            }
        }

        if let Err(error) = fs.cache.flush().await {
            crate::klogln!(Error, "Ext2", "Metadata cache flush failed: {error:?}");
        }
    }
}

pub async fn mount_ext2_rootfs(partition: GptPartition) -> Arc<Ext2Directory> {
    #[cfg(feature = "diagnostics")]
    let sectors = partition.total_sectors;

    let root = open_ext2_partition(Arc::new(partition))
        .await
        .expect("Failed to open the ext2 root");

    #[cfg(feature = "diagnostics")]
    tests::run(&root, sectors).await;

    Executor::new().spawn(ext2_writeback_daemon(root.fs.clone()));
    root
}

async fn open_ext2_partition(partition: Arc<GptPartition>) -> Result<Arc<Ext2Directory>, InvocationError> {
    let sectors = partition.total_sectors;
    let fs = Arc::new(
        Ext2FileSystem::mount(partition, sectors)
            .await
            .map_err(|e| match e {
                Ext2MountError::OutOfMemory => InvocationError::OutOfMemory,
                Ext2MountError::BlockRead => InvocationError::Io,
                Ext2MountError::UnsupportedFeatures { .. } => InvocationError::UnsupportedOperation,
                _ => InvocationError::InvalidArgument,
            })?
    );

    let inode = fs.read_inode(2).await?;
    if fs.directory_block_count(&inode)? == 0 || inode.links_count < 2 {
        return Err(InvocationError::InvalidArgument);
    }

    let root = Arc::new(Ext2Directory::new(fs.clone(), 2, inode));
    fs.active_dirs.lock().insert(2, Arc::downgrade(&root));
    Ok(root)
}

#[derive(Debug)]
pub struct Ext2Backend {
    partition: Arc<GptPartition>,
}

impl Ext2Backend {
    pub(crate) fn new(partition: GptPartition) -> Self {
        Self { partition: Arc::new(partition) }
    }
}

#[async_trait]
impl VolumeBackend for Ext2Backend {
    async fn open_root(&self) -> Result<Arc<dyn KernelObject>, InvocationError> {
        let root = open_ext2_partition(self.partition.clone()).await?;
        Executor::new().spawn(ext2_writeback_daemon(root.fs.clone()));
        Ok(root)
    }
}
