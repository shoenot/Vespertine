#[cfg(feature = "diagnostics")]
use crate::object::KObj;
#[cfg(feature = "diagnostics")]
use crate::storage::fs::backing::CommitAt;
mod backing;
mod rename;
use alloc::boxed::Box;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::{
    ptr,
    slice,
    str,
};

use async_trait::async_trait;
pub(in crate::storage::fs::ext2) use backing::Ext2BackingDir;
use vespertine_abi::{
    AccessRights,
    DirEntryType,
    FileStat,
    ObjectType,
    STAT_DEVICE_EXT2,
    UserID,
};

use super::file::Ext2File;
use crate::klogln;
use crate::memory::PhysBuffer;
use crate::object::fs::watch::Changes;
use crate::object::help::RightsWrapper;
use crate::object::invoke::InvocationError;
use crate::object::obj::InvocationResult;
use crate::object::vfs::FileDescription;
use crate::storage::fs::backing::{
    ListedEntry,
    Name,
    Page,
};
use crate::storage::fs::ext2::structs::{
    DiskDirHeader,
    DiskInode,
};
use crate::storage::fs::ext2::{
    Allocation,
    Ext2Error,
    Ext2FileSystem,
};
use crate::sync::RwLock;
use crate::time::get_realtime;

#[derive(Debug)]
pub struct Ext2Directory {
    pub fs: Arc<Ext2FileSystem>,
    pub inode_num: u32,
    pub inode_data: RwLock<DiskInode>,
    pub changes: Arc<Changes>,
}

enum Ext2Entry {
    Directory(Arc<Ext2Directory>),
    File(Arc<Ext2File>),
}

// The storage diagnostics exercise inode lifetime with direct fixture references.
#[cfg(feature = "diagnostics")]
impl Ext2Directory {
    pub(in crate::storage::fs::ext2) async fn lookup_child(&self, name: &str) -> InvocationResult<KObj> {
        crate::storage::fs::backing::Name::new(name)?;
        let _guard = self.fs.namespace_lock.lock().await;
        match self.lookup_entry_locked(name).await? {
            Ext2Entry::Directory(_) => Err(InvocationError::IsDirectory),
            Ext2Entry::File(file) if file.inode_data.read().is_symlink() => Err(InvocationError::SymlinkLoop),
            Ext2Entry::File(file) => Ok(Arc::new(FileDescription::new(file))),
        }
    }

    pub(in crate::storage::fs::ext2) async fn unlink_child(&self, name: &str) -> InvocationResult<()> {
        let _guard = self.fs.begin_namespace_mutation(CommitAt::HeldDirectory).await?;
        self.unlink_file_locked(name).await
    }

    pub(in crate::storage::fs::ext2) async fn create_child_file(&self, name: &str, owner: UserID) -> InvocationResult<KObj> {
        let _guard = self.fs.begin_namespace_mutation(CommitAt::HeldDirectory).await?;
        Ok(Arc::new(FileDescription::new(self.create_file_locked(name, owner).await?)))
    }
}

impl Ext2Directory {
    async fn unlink_file_locked(&self, name: &str) -> InvocationResult<()> {
        Name::new(name)?;

        let mut parent = *self.inode_data.read();
        Self::check_live_parent(&parent)?;
        self.fs.check_directory_writable(&parent)?;

        let (record, mut buffer) = self.read_entry(&parent, name).await?.ok_or(InvocationError::PathNotFound)?;
        let inode_num = record.inode;

        let file = if let Some(file) = Ext2File::active(&self.fs, inode_num) {
            file
        } else {
            let inode = self.fs.read_inode(inode_num).await?;
            if inode.mode & 0xf000 == 0x4000 {
                return Err(InvocationError::IsDirectory);
            }
            if !inode.is_symlink() && inode.mode & 0xf000 != 0x8000 {
                return Err(InvocationError::UnsupportedOperation);
            }
            if inode.links_count == 0 {
                return Err(Ext2Error::InvalidMetadata.into());
            }
            Ext2File::get_or_open(&self.fs, inode_num, inode)
        };

        let _io = file.file_vmo.io_lock.lock().await;
        let mut inode = *file.inode_data.read();
        if (!inode.is_symlink() && inode.mode & 0xf000 != 0x8000) || (inode.links_count == 1 && inode.file_acl != 0) {
            return Err(InvocationError::UnsupportedOperation);
        }

        let now = get_realtime().0 as u32;
        inode.links_count = inode.links_count.checked_sub(1).ok_or(Ext2Error::InvalidMetadata)?;
        inode.ctime = now;
        parent.mtime = now;
        parent.ctime = now;

        let bytes = self.block_bytes_mut(&mut buffer)?;
        Self::remove_record(bytes, record.offset)?;
        self.commit_directory_edit(&[(record.block, bytes)], &[(self.inode_num, parent), (inode_num, inode)], None).await?;

        *self.inode_data.write() = parent;
        self.publish_unlinked_file(&file, inode);
        self.changes.advance();
        Ok(())
    }

    async fn remove_dir_locked(&self, name: &str) -> InvocationResult<()> {
        Name::new(name)?;

        let mut parent = *self.inode_data.read();
        Self::check_live_parent(&parent)?;
        self.fs.check_directory_writable(&parent)?;

        let (record, mut buffer) = self.read_entry(&parent, name).await?.ok_or(InvocationError::PathNotFound)?;
        if record.inode == self.inode_num {
            return Err(Ext2Error::InvalidMetadata.into());
        }

        let child = self.open_directory_entry(record.inode).await?;
        let mut inode = *child.inode_data.read();
        self.check_empty_directory(&inode).await?;
        if parent.links_count < 3 {
            return Err(Ext2Error::InvalidMetadata.into());
        }

        let now = get_realtime().0 as u32;
        parent.links_count -= 1;
        parent.mtime = now;
        parent.ctime = now;
        inode.links_count = 0;
        inode.ctime = now;

        let bytes = self.block_bytes_mut(&mut buffer)?;
        Self::remove_record(bytes, record.offset)?;
        self.commit_directory_edit(&[(record.block, bytes)], &[(self.inode_num, parent), (record.inode, inode)], None).await?;

        *self.inode_data.write() = parent;
        *child.inode_data.write() = inode;
        self.changes.advance();
        child.changes.advance();
        Ok(())
    }

    async fn create_file_locked(&self, name: &str, owner: UserID) -> InvocationResult<Arc<Ext2File>> {
        self.create_leaf_locked(name, owner, None).await
    }

    async fn create_leaf_locked(&self, name: &str, owner: UserID, target: Option<&str>) -> InvocationResult<Arc<Ext2File>> {
        Name::new(name)?;
        let creator_uid = owner.0;
        let parent = *self.inode_data.read();
        Self::check_live_parent(&parent)?;
        self.fs.check_directory_writable(&parent)?;
        if self.fs.lookup_in_dir(&parent, name).await?.is_some() {
            return Err(InvocationError::AlreadyExists);
        }

        let buffer = match target {
            Some(path) if path.len() >= self.fs.metadata_block_size()? as usize => return Err(InvocationError::NameTooLong),
            Some(path) if path.len() >= 60 => Some(PhysBuffer::new().ok_or(InvocationError::OutOfMemory)?),
            _ => None,
        };
        let new_inode_num = self.fs.allocate_inode(false).await?;

        let current_time = get_realtime().0 as u32;

        let mut child_inode = DiskInode {
            mode: 0x81A4, // regular file (0x8000) + permissions (0o644)
            uid: creator_uid,
            size: 0,
            atime: current_time,
            ctime: current_time,
            mtime: current_time,
            dtime: 0,
            gid: 0,
            links_count: 1,
            blocks: 0,
            flags: 0,
            osdl1: 0,
            data: crate::storage::fs::ext2::structs::FileData {
                blocks: crate::storage::fs::ext2::structs::DiskBlockPointers {
                    direct: [0; 12],
                    single_indirect: 0,
                    double_indirect: 0,
                    triple_indirect: 0,
                },
            },
            generation: 0,
            file_acl: 0,
            dir_acl: 0,
            faddr: 0,
            osd2: [0; 12],
        };

        let mut contents = None;
        if let Some(path) = target {
            child_inode.mode = 0xa1ff;
            child_inode.size = path.len() as u32;
            if let Some(buffer) = &buffer {
                let block = match self.fs.allocate_block(Allocation::Unreserved).await {
                    Ok(block) => block,
                    Err(error) => {
                        self.fs.free_inode(new_inode_num, false).await?;
                        return Err(error.into());
                    },
                };
                let bytes = unsafe { slice::from_raw_parts_mut(buffer.virt() as *mut u8, self.fs.block_size as usize) };
                bytes.fill(0);
                bytes[..path.len()].copy_from_slice(path.as_bytes());
                unsafe { child_inode.data.blocks.direct[0] = block };
                child_inode.blocks = self.fs.sectors_per_block;
                contents = Some((block, buffer));
            } else {
                unsafe { child_inode.data.symlink_embedded[..path.len()].copy_from_slice(path.as_bytes()) };
            }
        }
        self.publish_child(&parent, name, new_inode_num, child_inode, contents).await?;

        let file = Ext2File::get_or_open(&self.fs, new_inode_num, child_inode);
        Ok(file)
    }

    async fn create_dir_locked(&self, name: &str, owner: UserID) -> InvocationResult<Arc<Ext2Directory>> {
        Name::new(name)?;
        let creator_uid = owner.0;
        let mut parent = *self.inode_data.read();
        Self::check_live_parent(&parent)?;
        self.fs.check_directory_writable(&parent)?;
        if self.fs.lookup_in_dir(&parent, name).await?.is_some() {
            return Err(InvocationError::AlreadyExists);
        }

        parent.links_count = parent.links_count.checked_add(1).ok_or(Ext2Error::InvalidMetadata)?;
        let block_size = self.fs.metadata_block_size()? as usize;
        let buffer = PhysBuffer::new().ok_or(InvocationError::OutOfMemory)?;
        let new_inode_num = self.fs.allocate_inode(true).await?;

        let block_id = match self.fs.allocate_block(Allocation::Unreserved).await {
            Ok(block) => block,
            Err(error) => {
                if let Err(cleanup_error) = self.fs.free_inode(new_inode_num, true).await {
                    klogln!("[EXT2] could not release inode {} after block allocation failed: {:?}", new_inode_num, cleanup_error);
                }
                return Err(error.into());
            },
        };

        let bytes = unsafe { slice::from_raw_parts_mut(buffer.virt() as *mut u8, block_size) };
        bytes.fill(0);
        self.write_record(&mut bytes[..12], new_inode_num, 2, b".");
        self.write_record(&mut bytes[12..], self.inode_num, 2, b"..");

        let current_time = get_realtime().0 as u32;

        let child_inode = DiskInode {
            mode: 0x41ED, // directory (0x4000) + permissions (0o755)
            uid: creator_uid,
            size: self.fs.block_size,
            atime: current_time,
            ctime: current_time,
            mtime: current_time,
            dtime: 0,
            gid: 0,
            links_count: 2, // "." plus parent's link
            blocks: self.fs.sectors_per_block,
            flags: 0,
            osdl1: 0,
            data: crate::storage::fs::ext2::structs::FileData {
                blocks: crate::storage::fs::ext2::structs::DiskBlockPointers {
                    direct: {
                        let mut d = [0; 12];
                        d[0] = block_id;
                        d
                    },
                    single_indirect: 0,
                    double_indirect: 0,
                    triple_indirect: 0,
                },
            },
            generation: 0,
            file_acl: 0,
            dir_acl: 0,
            faddr: 0,
            osd2: [0; 12],
        };

        self.publish_child(&parent, name, new_inode_num, child_inode, Some((block_id, &buffer))).await?;

        let new_dir = Arc::new(Ext2Directory::new(Arc::clone(&self.fs), new_inode_num, child_inode));

        self.fs.active_dirs.lock().insert(new_inode_num, Arc::downgrade(&new_dir));

        Ok(new_dir)
    }

    pub fn new(fs: Arc<Ext2FileSystem>, inode_num: u32, inode: DiskInode) -> Self {
        Self { fs, inode_num, inode_data: RwLock::new(inode), changes: Changes::new() }
    }

    async fn lookup_entry_locked(&self, name: &str) -> InvocationResult<Ext2Entry> {
        let parent = *self.inode_data.read();
        Self::check_live_parent(&parent)?;

        let ino = self.fs.lookup_in_dir(&parent, name).await?.ok_or(InvocationError::PathNotFound)?;
        if let Some(file) = Ext2File::active(&self.fs, ino) {
            return Ok(Ext2Entry::File(file));
        };
        let inode = self.fs.read_inode(ino).await?;
        if inode.mode & 0xf000 == 0x4000 {
            return Ok(Ext2Entry::Directory(self.open_directory(ino, inode)));
        }
        if inode.links_count == 0 {
            return Err(Ext2Error::InvalidMetadata.into());
        };
        Ok(Ext2Entry::File(Ext2File::get_or_open(&self.fs, ino, inode)))
    }

    pub(crate) fn check_live(&self) -> InvocationResult<()> { Self::check_live_parent(&self.inode_data.read()) }

    fn write_record(&self, bytes: &mut [u8], inode: u32, file_type: u8, name: &[u8]) {
        const HEADER_SIZE: usize = size_of::<DiskDirHeader>();
        let header = DiskDirHeader {
            inode,
            record_length: bytes.len() as u16,
            name_length: name.len() as u8,
            file_type: if self.fs.directory_file_types { file_type } else { 0 },
        };
        unsafe { ptr::write(bytes.as_mut_ptr().cast::<DiskDirHeader>(), header) };
        bytes[HEADER_SIZE..HEADER_SIZE + name.len()].copy_from_slice(name);
    }

    /// `offset` is a byte position in the directory, so removing entries between pages doesn't shift it
    async fn list_page_locked(&self, offset: usize, limit: usize) -> Result<Page, Ext2Error> {
        let inode = *self.inode_data.read();
        let buffer = PhysBuffer::new().ok_or(Ext2Error::OutOfMemory)?;
        let mut entries = Vec::new();

        let more = self
            .fs
            .walk_directory::<()>(&inode, &buffer, |record| {
                if record.header.inode == 0 || record.position < offset {
                    return Ok(None);
                };
                let Ok(name) = str::from_utf8(record.name) else { return Ok(None) };
                if matches!(name, "" | "." | "..") {
                    return Ok(None);
                };
                if entries.len() == limit {
                    return Ok(Some(()));
                };
                entries.try_reserve(1).map_err(|_| Ext2Error::OutOfMemory)?;
                let mut owned = String::new();
                owned.try_reserve_exact(name.len()).map_err(|_| Ext2Error::OutOfMemory)?;
                owned.push_str(name);

                let kind = match record.header.file_type {
                    1 => DirEntryType::File,
                    2 => DirEntryType::Directory,
                    7 => DirEntryType::Symlink,
                    _ => DirEntryType::Object,
                };
                entries.push(ListedEntry { name: owned, kind, next: record.position + 1 });
                Ok(None)
            })
            .await?
            .is_some();

        Ok(Page { entries, more })
    }

    async fn publish_child(
        &self, parent: &DiskInode, name: &str, inode_num: u32, mut inode: DiskInode, contents: Option<(u32, &PhysBuffer)>,
    ) -> InvocationResult<()> {
        let file_type = if inode.is_symlink() { 7 } else if contents.is_some() { 2 } else { 1 };
        let result = async {
            if let Some((block, contents)) = contents {
                self.fs.write_metadata_block(block, contents).await?;
            }
            self.fs.write_inode(inode_num, &inode).await?;
            self.add_dir_entry(parent, name, inode_num, file_type).await
        }
        .await;

        if result.is_err() {
            inode.links_count = 0;
            self.fs.queue_orphan(inode_num, inode);
        }
        result
    }

    async fn add_dir_entry(&self, parent: &DiskInode, name: &str, child_inode_num: u32, file_type: u8) -> InvocationResult<()> {
        const HEADER_SIZE: usize = size_of::<DiskDirHeader>();
        let name = name.as_bytes();
        let needed = (HEADER_SIZE + name.len()).next_multiple_of(4);
        let block_size = self.fs.metadata_block_size()? as usize;
        let buffer = PhysBuffer::new().ok_or(InvocationError::OutOfMemory)?;

        let slot = self
            .fs
            .walk_directory(parent, &buffer, |record| {
                let used = if record.header.inode == 0 { 0 } else { (HEADER_SIZE + record.name.len()).next_multiple_of(4) };
                let length = record.header.record_length as usize;
                Ok((length - used >= needed).then_some((record.offset, used, length)))
            })
            .await?;

        let bytes = unsafe { slice::from_raw_parts_mut(buffer.virt() as *mut u8, block_size) };
        if let Some((block, (offset, used, length))) = slot {
            if used != 0 {
                let previous = unsafe { bytes.as_mut_ptr().add(offset).cast::<DiskDirHeader>() };
                unsafe { (*previous).record_length = used as u16 };
            }
            self.write_record(&mut bytes[offset + used..offset + length], child_inode_num, file_type, name);
            if file_type == 2 {
                self.fs
                    .write_inode_with_blocks(self.inode_num, parent, &[block], |_, cached| {
                        cached.copy_from_slice(bytes);
                    })
                    .await?;
                *self.inode_data.write() = *parent;
            } else {
                self.fs.write_metadata_block(block, &buffer).await?;
            }
        } else {
            bytes.fill(0);
            self.write_record(bytes, child_inode_num, file_type, name);
            let next = self.fs.append_directory_block(self.inode_num, parent, &buffer).await?;
            *self.inode_data.write() = next;
        }
        self.changes.advance();
        Ok(())
    }

    async fn remove_dir_entry(&self, name: &str) -> InvocationResult<()> {
        let inode = *self.inode_data.read();
        self.fs.check_directory_writable(&inode)?;
        let buffer = PhysBuffer::new().ok_or(InvocationError::OutOfMemory)?;
        let (block, (offset, previous, length)) = self
            .fs
            .walk_directory(&inode, &buffer, |record| {
                Ok((record.header.inode != 0 && record.name == name.as_bytes()).then_some((
                    record.offset,
                    record.previous_offset,
                    record.header.record_length,
                )))
            })
            .await?
            .ok_or(InvocationError::PathNotFound)?;

        unsafe {
            let base = buffer.virt() as *mut u8;
            if let Some(previous) = previous {
                (*base.add(previous).cast::<DiskDirHeader>()).record_length += length;
            } else {
                (*base.add(offset).cast::<DiskDirHeader>()).inode = 0;
            }
        }
        self.fs.write_metadata_block(block, &buffer).await?;
        Ok(())
    }

    fn stat_value(&self) -> InvocationResult<FileStat> {
        let inode = *self.inode_data.read();
        Self::check_live_parent(&inode)?;
        Ok(FileStat {
            object_type: ObjectType::Directory as u32,
            mode: inode.mode as u32,
            user: inode.uid,
            _group: 0,
            inode: self.inode_num as u64,
            device: STAT_DEVICE_EXT2,
            size: inode.size as u64,
            block_size: self.fs.block_size as u32,
            blocks: inode.blocks as u64,
            nlink: inode.links_count as u32,
            atime_sec: inode.atime as i64,
            atime_nsec: 0,
            mtime_sec: inode.mtime as i64,
            mtime_nsec: 0,
            ctime_sec: inode.ctime as i64,
            ctime_nsec: 0,
        })
    }
}

impl Drop for Ext2Directory {
    fn drop(&mut self) {
        let inode = *self.inode_data.read();
        if inode.links_count == 0 {
            self.fs.queue_orphan(self.inode_num, inode);
        }
    }
}
