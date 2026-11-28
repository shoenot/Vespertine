use alloc::sync::Arc;
use alloc::vec::Vec;

use crate::executor::Executor;
use crate::executor::async_sleep::sleep_async;
use crate::sync::RwLock;
use crate::storage::blockdev::AsyncBlockDevice;
use crate::storage::fs::ext2::Ext2FileSystem;
use crate::storage::fs::ext2::obj::{
    Ext2Directory,
    Ext2File,
};
use crate::storage::partition::gpt::GptTable;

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

pub async fn mount_ext2_rootfs(raw_block_device: Arc<dyn AsyncBlockDevice>) -> Arc<Ext2Directory> {
    #[cfg(feature = "diagnostics")]
    crate::klogln!(Debug, "Filesystem", "Reading GPT for the root disk");
    let gpt = GptTable::parse(raw_block_device).await.expect("Failed to read the GPT partition table");
    let partition = gpt.partitions.into_iter().next().expect("No partition available for the ext2 root");
    let total_sectors = partition.total_sectors;
    #[cfg(feature = "diagnostics")]
    crate::klogln!(Debug, "Filesystem", "Probing ext2 at LBA {}", partition.start_sector);
    let ext2_fs = Arc::new(
        Ext2FileSystem::mount(Arc::new(partition), total_sectors)
            .await.expect("Failed to mount the ext2 root"),
    );

    let root_inode_data = ext2_fs.read_inode(2).await.expect("Failed to read the ext2 root inode");
    let root_blocks = ext2_fs.directory_block_count(&root_inode_data).expect("Invalid ext2 root directory");
    assert!(root_blocks != 0 && root_inode_data.links_count >= 2, "Invalid ext2 root inode");
    let root_dir_object = Arc::new(Ext2Directory {
        fs: Arc::clone(&ext2_fs),
        inode_num: 2,
        inode_data: RwLock::new(root_inode_data),
    });

    ext2_fs.active_dirs.lock().insert(2, Arc::downgrade(&root_dir_object));

    #[cfg(feature = "diagnostics")]
    tests::run(&root_dir_object, total_sectors).await;

    Executor::new().spawn(ext2_writeback_daemon(ext2_fs));
    root_dir_object
}
