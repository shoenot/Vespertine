use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec::Vec;

use async_trait::async_trait;

use crate::executor::Executor;
use crate::executor::async_sleep::sleep_async;
use crate::object::invoke::InvocationError;
use crate::object::volume::{
    VolumeBackend,
};
use crate::storage::fs::backing::Mount;
use crate::storage::fs::ext2::Ext2FileSystem;
use crate::storage::fs::ext2::mount::Ext2MountError;
use crate::storage::fs::ext2::obj::{
    Ext2BackingDir,
    Ext2Directory,
    Ext2File,
};
use crate::storage::partition::Partition;

#[cfg(feature = "diagnostics")]
mod tests;

async fn ext2_writeback_daemon(fs: Arc<Ext2FileSystem>) {
    loop {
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

async fn open_ext2_partition(partition: Arc<Partition>) -> Result<Arc<Ext2Directory>, InvocationError> {
    let sectors = partition.total_sectors;
    let fs = Arc::new(Ext2FileSystem::mount(partition, sectors).await.map_err(|e| match e {
        Ext2MountError::OutOfMemory => InvocationError::OutOfMemory,
        Ext2MountError::BlockRead => InvocationError::Io,
        Ext2MountError::UnsupportedFeatures { .. } => InvocationError::UnsupportedOperation,
        _ => InvocationError::InvalidArgument,
    })?);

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
    partition: Arc<Partition>,
}

impl Ext2Backend {
    pub(crate) fn new(partition: Partition) -> Self { Self { partition: Arc::new(partition) } }
}

#[async_trait]
impl VolumeBackend for Ext2Backend {
    async fn open_root(&self) -> Result<Mount, InvocationError> {
        let root = open_ext2_partition(self.partition.clone()).await?;
        Executor::new().spawn(ext2_writeback_daemon(root.fs.clone()));
        Ok(Mount { id: root.clone(), dir: Ext2BackingDir::issued_root(root) })
    }
}
