use alloc::sync::Arc;
use alloc::vec::Vec;

use super::{
    Ext2Directory,
    Ext2FileSystem,
};
use crate::object::invoke::InvokeContext;
use crate::sync::RwLock;

pub(super) async fn run(root: &Ext2Directory, total_sectors: u64) {
    crate::klogln!(Info, "Test/Ext2", "Owned cache, truncate, and writeback");
    test_ext2_owned_cache(root).await;
    crate::klogln!(Info, "Test/Ext2", "Unlink lifetime and indirect truncate");
    test_ext2_unlink_and_truncate(root).await;
    crate::klogln!(Info, "Test/Ext2", "Sync device completion, cold read, and error propagation");
    test_ext2_sync(root, total_sectors).await;
    crate::klogln!(Info, "Test/Ext2", "File and directory relocation and renaming");
    test_ext2_rename(root).await;
    crate::klogln!(Info, "Test/Ext2", "Passed");
}

async fn test_ext2_owned_cache(root: &Ext2Directory) {
    use alloc::vec;

    use vespertine_abi::{
        AccessRights,
        FileOp,
        Invocation,
    };

    use crate::memory::{
        PAGE_SIZE_4K as PAGE,
        PhysBuffer,
    };
    use crate::object::obj::{
        KernelDirectory,
        KernelObject,
    };
    use crate::storage::fs::VfsNode;

    async fn read_exact(file: &dyn KernelObject, output: &mut [u8]) {
        let len = output.len();
        let bytes = file
            .invoke(
                Invocation::File(FileOp::Read { offset: 0, buffer_ptr: output.as_mut_ptr() as usize, len }),
                AccessRights::READ,
                InvokeContext::kernel(),
            )
            .await
            .expect("read Ext2 test fixture");

        assert_eq!(bytes, len, "short read from Ext2 test fixture");
    }

    const NAME: &str = ".ext2-cache-test";
    const GAP: usize = 13;
    const KEEP: usize = 137;
    const PATTERN: u8 = 0xa7;

    let description = root.lookup_child(NAME).await.expect("open Ext2 test fixture");
    let root_inode = *root.inode_data.read();
    let inode = root.fs.lookup_in_dir(&root_inode, NAME).await.expect("look up fixture inode").expect("fixture inode missing");
    let file = {
        let active = root.fs.active_files.lock();
        active.get(&inode).and_then(|weak| weak.upgrade()).expect("fixture missing from active files")
    };

    let truncate = |size| Invocation::File(FileOp::Truncate { size });
    description.invoke(truncate(0), AccessRights::WRITE, InvokeContext::kernel()).await.unwrap();

    let data = vec![PATTERN; PAGE + 37];
    let end = GAP + data.len();
    let write = Invocation::File(FileOp::Write { offset: GAP, buffer_ptr: data.as_ptr() as usize, len: data.len() });
    assert_eq!(description.invoke(write, AccessRights::WRITE, InvokeContext::kernel()).await.unwrap(), data.len(),);

    let mut expected = vec![0; end];
    expected[GAP..].copy_from_slice(&data);
    let mut actual = vec![0; end];
    read_exact(description.as_ref(), &mut actual).await;
    assert_eq!(actual, expected, "write past EOF or warm read failed");

    file.flush_dirty_pages().await.expect("flush fixture data");
    root.fs.cache.flush().await.expect("flush fixture metadata");

    // Read the partial second page straight from disk.
    {
        let _guard = file.file_vmo.io_lock.lock().await;
        let disk_page = PhysBuffer::new().expect("allocate disk-read buffer");
        let len = end - PAGE;
        let bytes = file.read_at_phys(PAGE, disk_page.phys(), len).await.expect("read partial page from disk");
        assert_eq!(bytes, len);

        let disk_bytes = unsafe { core::slice::from_raw_parts(disk_page.virt() as *const u8, len) };
        assert_eq!(disk_bytes, &expected[PAGE..], "partial-page writeback failed");
    }

    // Hold an extra reference while truncate removes the cache entry.
    let held = file.file_vmo.cached_frame(PAGE).expect("second page is cached");
    let weak_frame = Arc::downgrade(&held);

    description.invoke(truncate(KEEP), AccessRights::WRITE, InvokeContext::kernel()).await.unwrap();
    assert!(file.file_vmo.cached_frame(PAGE).is_none());
    assert!(weak_frame.upgrade().is_some(), "truncate reclaimed a held frame");
    drop(held);
    assert!(weak_frame.upgrade().is_none(), "discarded frame still has an owner");

    description.invoke(truncate(end), AccessRights::WRITE, InvokeContext::kernel()).await.unwrap();
    expected[KEEP..].fill(0);

    read_exact(description.as_ref(), &mut actual).await;
    assert_eq!(actual, expected, "warm shrink/re-extension failed");

    // Write back the retained block's zeroed tail before the cold reopen.
    file.flush_dirty_pages().await.expect("flush truncated tail");
    root.fs.cache.flush().await.expect("flush resized inode");
    let weak_file = Arc::downgrade(&file);
    drop(file);
    drop(description);
    assert!(weak_file.upgrade().is_none(), "fixture cache stayed alive");

    let cold = root.lookup_child(NAME).await.expect("reopen fixture cold");
    read_exact(cold.as_ref(), &mut actual).await;
    assert_eq!(actual, expected, "cold shrink/re-extension failed");

    cold.invoke(truncate(0), AccessRights::WRITE, InvokeContext::kernel()).await.unwrap();
    root.fs.reap_pending().await;
    root.fs.cache.flush().await.expect("flush fixture cleanup");
}

async fn test_ext2_unlink_and_truncate(root: &Ext2Directory) {
    use alloc::vec;

    use vespertine_abi::{
        AccessRights,
        FileOp,
        Invocation,
        UserID,
    };

    use crate::memory::vmo::PagedBackingStore;
    use crate::object::invoke::InvocationError;
    use crate::object::obj::KernelDirectory;

    const NAME: &str = ".ext2-reclaim-test";
    const REPLACEMENT: &str = ".ext2-reclaim-replacement";

    let fs = &root.fs;
    let inode_for = async |name| {
        let parent = *root.inode_data.read();
        fs.lookup_in_dir(&parent, name).await.unwrap()
    };
    let free_blocks = || fs.bgdt.lock().iter().map(|group| u32::from(group.free_blocks_count)).sum::<u32>();
    let free_inodes = || fs.bgdt.lock().iter().map(|group| u32::from(group.free_inodes_count)).sum::<u32>();

    for name in [NAME, REPLACEMENT] {
        if inode_for(name).await.is_some() {
            root.unlink_child(name).await.expect("remove prior diagnostic fixture");
        }
    }
    fs.reap_pending().await;

    let description = root.create_child_file(NAME, UserID(0)).await.unwrap();
    let inode = inode_for(NAME).await.unwrap();
    let file = fs.active_files.lock().get(&inode).unwrap().upgrade().unwrap();

    let block_size = fs.block_size as usize;
    let old_size = 15 * block_size + 37;
    let keep = 12 * block_size + 137;
    let payload = vec![0x75; old_size];
    let write = Invocation::File(FileOp::Write { offset: 0, buffer_ptr: payload.as_ptr() as usize, len: old_size });
    assert_eq!(description.invoke(write, AccessRights::WRITE, InvokeContext::kernel()).await.unwrap(), old_size);
    file.flush_dirty_pages().await.unwrap();

    let before = free_blocks();
    let truncate = |size| Invocation::File(FileOp::Truncate { size });
    description.invoke(truncate(keep), AccessRights::WRITE, InvokeContext::kernel()).await.unwrap();
    assert_eq!(free_blocks(), before, "truncate released blocks before commit flush");
    fs.reap_pending().await;
    assert_eq!(free_blocks(), before + 3, "single-indirect shrink lost allocation accounting");

    description.invoke(truncate(old_size), AccessRights::WRITE, InvokeContext::kernel()).await.unwrap();
    file.flush_dirty_pages().await.unwrap();
    let weak = Arc::downgrade(&file);
    drop((file, description));
    assert!(weak.upgrade().is_none(), "reopen must be cold");

    let description = root.lookup_child(NAME).await.unwrap();
    let file = fs.active_files.lock().get(&inode).unwrap().upgrade().unwrap();
    let mut output = vec![0xff; old_size];
    let read = Invocation::File(FileOp::Read { offset: 0, buffer_ptr: output.as_mut_ptr() as usize, len: old_size });
    assert_eq!(description.invoke(read, AccessRights::READ, InvokeContext::kernel()).await.unwrap(), old_size);
    assert_eq!(&output[..keep], &payload[..keep]);
    assert!(output[keep..].iter().all(|&byte| byte == 0), "cold regrowth exposed old bytes");

    let live_backing: Arc<dyn PagedBackingStore> = file.clone();
    let allocated = file.inode_data.read().blocks / fs.sectors_per_block;
    root.unlink_child(NAME).await.unwrap();
    assert!(matches!(root.lookup_child(NAME).await, Err(InvocationError::PathNotFound)));
    let mut byte = 0u8;
    let read = Invocation::File(FileOp::Read { offset: 0, buffer_ptr: &mut byte as *mut u8 as usize, len: 1 });
    assert_eq!(description.invoke(read, AccessRights::READ, InvokeContext::kernel()).await.unwrap(), 1);
    assert_eq!(byte, payload[0]);
    let replacement_byte = 0x35u8;
    let write = Invocation::File(FileOp::Write { offset: keep, buffer_ptr: &replacement_byte as *const u8 as usize, len: 1 });
    assert_eq!(description.invoke(write, AccessRights::WRITE, InvokeContext::kernel()).await.unwrap(), 1);

    let replacement = root.create_child_file(REPLACEMENT, UserID(0)).await.unwrap();
    assert_ne!(inode_for(REPLACEMENT).await, Some(inode), "reused an inode while it was open");
    let before_inodes = free_inodes();
    let before_blocks = free_blocks();

    drop((file, description));
    fs.reap_pending().await;
    assert_eq!(free_inodes(), before_inodes, "reaped an inode held by its live backing");

    drop(live_backing);
    fs.reap_pending().await;
    assert_eq!(free_inodes(), before_inodes + 1);
    assert_eq!(free_blocks(), before_blocks + allocated, "unlink leaked allocated pointers");

    drop(replacement);
    root.unlink_child(REPLACEMENT).await.unwrap();
    fs.reap_pending().await;
    fs.cache.flush().await.unwrap();
}

async fn test_ext2_sync(root: &Ext2Directory, total_sectors: u64) {
    use alloc::vec;
    use core::sync::atomic::Ordering::SeqCst;

    use vespertine_abi::{
        AccessRights,
        FileOp,
        Invocation,
        UserID,
    };

    use crate::drivers::virtio::blk::{
        DIAGNOSTIC_FAIL_FLUSH,
        DIAGNOSTIC_FLUSH_COUNT,
    };
    use crate::memory::PAGE_SIZE_4K;
    use crate::object::invoke::{
        InvocationError,
        InvokeContext,
    };
    use crate::object::obj::KernelDirectory;

    const NAME: &str = ".ext2-sync-test";

    let parent = *root.inode_data.read();
    if root.fs.lookup_in_dir(&parent, NAME).await.unwrap().is_some() {
        root.unlink_child(NAME).await.unwrap();
        root.fs.reap_pending().await;
    }

    let file = root.create_child_file(NAME, UserID(0)).await.unwrap();
    let payload: Vec<u8> = (0..PAGE_SIZE_4K + 73).map(|i| ((i * 31) ^ (i >> 8)) as u8).collect();

    let write = Invocation::File(FileOp::Write { offset: 0, buffer_ptr: payload.as_ptr() as usize, len: payload.len() });
    assert_eq!(file.invoke(write, AccessRights::WRITE, InvokeContext::kernel()).await.unwrap(), payload.len());

    let sync = || Invocation::File(FileOp::Sync);
    let completed = DIAGNOSTIC_FLUSH_COUNT.load(SeqCst);
    assert_eq!(file.invoke(sync(), AccessRights::READ, InvokeContext::kernel()).await, Err(InvocationError::AccessDenied));

    // Before the daemon starts, simulate an allocator with no free blocks.
    let counts: Vec<u16> = {
        let mut groups = root.fs.bgdt.lock();
        groups
            .iter_mut()
            .map(|group| {
                let saved = group.free_blocks_count;
                group.free_blocks_count = 0;
                saved
            })
            .collect()
    };
    let no_space = file.invoke(sync(), AccessRights::WRITE, InvokeContext::kernel()).await;
    {
        let mut groups = root.fs.bgdt.lock();
        for (group, count) in groups.iter_mut().zip(counts) {
            group.free_blocks_count = count;
        }
    }
    assert_eq!(no_space, Err(InvocationError::NoSpace));
    assert_eq!(DIAGNOSTIC_FLUSH_COUNT.load(SeqCst), completed);

    DIAGNOSTIC_FAIL_FLUSH.store(true, SeqCst);
    assert_eq!(file.invoke(sync(), AccessRights::WRITE, InvokeContext::kernel()).await, Err(InvocationError::Io));
    assert!(!DIAGNOSTIC_FAIL_FLUSH.load(SeqCst), "sync never submitted a device flush");
    assert_eq!(DIAGNOSTIC_FLUSH_COUNT.load(SeqCst), completed);

    file.invoke(sync(), AccessRights::WRITE, InvokeContext::kernel()).await.unwrap();
    assert_eq!(DIAGNOSTIC_FLUSH_COUNT.load(SeqCst), completed + 1);

    // Read with independent inode, metadata, and file caches.
    let cold_fs = Arc::new(Ext2FileSystem::mount(root.fs.partition.clone(), total_sectors).await.unwrap());
    let cold_root = Ext2Directory::new(Arc::clone(&cold_fs), 2, cold_fs.read_inode(2).await.unwrap());
    let cold_file = cold_root.lookup_child(NAME).await.unwrap();
    let mut actual = vec![0; payload.len() + 1];
    let read = Invocation::File(FileOp::Read { offset: 0, buffer_ptr: actual.as_mut_ptr() as usize, len: actual.len() });
    assert_eq!(cold_file.invoke(read, AccessRights::READ, InvokeContext::kernel()).await.unwrap(), payload.len());
    assert_eq!(&actual[..payload.len()], &payload);

    drop((cold_file, cold_root, file));
    root.unlink_child(NAME).await.unwrap();
    root.fs.reap_pending().await;
    root.fs.cache.flush().await.unwrap();
}

async fn test_ext2_rename(root: &Ext2Directory) {
    use vespertine_abi::{AccessRights, FileOp, Invocation, UserID};

    use crate::object::invoke::InvocationError;
    use crate::object::obj::{KernelDirectory, KernelObject};

    const OWNER: UserID = UserID(0);
    const RIGHTS: AccessRights = AccessRights::CREATE.union(AccessRights::REMOVE);

    async fn stat(object: &dyn KernelObject) -> vespertine_abi::FileStat {
        let mut stat = vespertine_abi::FileStat::zeroed();
        let op = Invocation::File(FileOp::Stat {
            stat_ptr: &mut stat as *mut _ as usize,
        });
        object.invoke(op, AccessRights::new(), InvokeContext::kernel()).await.unwrap();
        stat
    }

    let left = root.create_child_dir(".ext2-rename-left", OWNER).await.unwrap();
    let right = root.create_child_dir(".ext2-rename-right", OWNER).await.unwrap();
    let from = left.as_directory().unwrap();
    let to = right.as_directory().unwrap();

    let file = from.create_child_file("source", OWNER).await.unwrap();
    let old = to.create_child_file("target", OWNER).await.unwrap();
    let original = stat(file.as_ref()).await.inode;
    let replaced = stat(old.as_ref()).await.inode;

    assert!(matches!(
        from.rename_child("source", right.as_ref(), "target", AccessRights::CREATE).await,
        Err(InvocationError::AccessDenied)
    ));
    assert_eq!(stat(from.lookup_child("source").await.unwrap().as_ref()).await.inode, original);
    assert_eq!(stat(to.lookup_child("target").await.unwrap().as_ref()).await.inode, replaced);

    from.rename_child("source", right.as_ref(), "target", RIGHTS).await.unwrap();
    assert!(matches!(from.lookup_child("source").await, Err(InvocationError::PathNotFound)));
    assert_eq!(stat(to.lookup_child("target").await.unwrap().as_ref()).await.inode, original);
    assert_eq!(stat(old.as_ref()).await.inode, replaced);
    assert_eq!(stat(old.as_ref()).await.nlink, 0);

    let held = from.create_child_dir("stored", OWNER).await.unwrap();
    from.remove_child_dir("stored").await.unwrap();
    assert_eq!(stat(held.as_ref()).await.nlink, 0);
    assert!(matches!(
        held.as_directory().unwrap().create_child_file("detached", OWNER).await,
        Err(InvocationError::PathNotFound)
    ));
    drop(held);

    let nested = from.create_child_dir("nested", OWNER).await.unwrap();
    nested.as_directory().unwrap().create_child_file("contents", OWNER).await.unwrap();
    assert!(matches!(
        from.remove_child_dir("nested").await,
        Err(InvocationError::InvalidArgument)
    ));
    assert!(matches!(
        from.rename_child("nested", nested.as_ref(), "cycle", RIGHTS).await,
        Err(InvocationError::InvalidArgument)
    ));

    to.create_child_dir("replacement", OWNER).await.unwrap();
    from.rename_child("nested", right.as_ref(), "replacement", RIGHTS).await.unwrap();
    assert!(matches!(
        nested.as_directory().unwrap().validate_parent(left.as_ref()).await,
        Err(InvocationError::PathNotFound)
    ));
    nested.as_directory().unwrap().validate_parent(right.as_ref()).await.unwrap();
    assert!(matches!(from.lookup_child("nested").await, Err(InvocationError::PathNotFound)));

    let nested_dir = nested.as_directory().unwrap();
    assert!(nested_dir.lookup_child("contents").await.is_ok());
    nested_dir.unlink_child("contents").await.unwrap();
    to.remove_child_dir("replacement").await.unwrap();

    to.rename_child("target", right.as_ref(), "longer-target-name", RIGHTS).await.unwrap();
    to.unlink_child("longer-target-name").await.unwrap();
    root.remove_child_dir(".ext2-rename-left").await.unwrap();
    root.remove_child_dir(".ext2-rename-right").await.unwrap();
}
