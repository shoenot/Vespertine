use alloc::vec::Vec;

use super::*;
use crate::storage::fs::{backing::RenameOptions, ext2::reclaim::PointerEdit};

const MAX_LINKS: u16 = 32000;

pub(super) struct DirectoryEntry {
    pub(super) block: u32,
    pub(super) offset: usize,
    pub(super) inode: u32,
}

enum RenameInode {
    File(Arc<Ext2File>),
    Directory(Arc<Ext2Directory>),
}

impl RenameInode {
    fn file(&self) -> Option<&Ext2File> {
        match self {
            Self::File(file) => Some(file),
            Self::Directory(_) => None,
        }
    }

    fn inode(&self) -> DiskInode {
        match self {
            Self::File(file) => *file.inode_data.read(),
            Self::Directory(dir) => *dir.inode_data.read(),
        }
    }
}

impl Ext2Directory {
    pub(super) fn check_live_parent(inode: &DiskInode) -> Result<(), InvocationError> {
        if inode.links_count == 0 {
            return Err(InvocationError::PathNotFound);
        }
        Ok(())
    }

    pub(super) async fn read_entry(&self, inode: &DiskInode, name: &str) -> Result<Option<(DirectoryEntry, PhysBuffer)>, Ext2Error> {
        let buffer = PhysBuffer::new().ok_or(Ext2Error::OutOfMemory)?;
        let entry = self
            .fs
            .walk_directory(inode, &buffer, |record| {
                Ok((record.header.inode != 0 && record.name == name.as_bytes()).then_some((record.offset, record.header.inode)))
            })
            .await?;
        Ok(entry.map(|(block, (offset, inode))| (DirectoryEntry { block, offset, inode }, buffer)))
    }

    pub(super) fn block_bytes_mut<'a>(&self, buffer: &'a mut PhysBuffer) -> Result<&'a mut [u8], Ext2Error> {
        let block_size = self.fs.metadata_block_size()? as usize;
        Ok(unsafe { slice::from_raw_parts_mut(buffer.virt() as *mut u8, block_size) })
    }

    fn record_at(bytes: &[u8], offset: usize) -> Result<DiskDirHeader, Ext2Error> {
        let tail = bytes.get(offset..).ok_or(Ext2Error::InvalidMetadata)?;
        let header_size = size_of::<DiskDirHeader>();
        if tail.len() < header_size {
            return Err(Ext2Error::InvalidMetadata);
        }

        let header = unsafe { ptr::read_unaligned(tail.as_ptr().cast::<DiskDirHeader>()) };
        let length = header.record_length as usize;
        if length % 4 != 0 || length > tail.len() || length < header_size + header.name_length as usize {
            return Err(Ext2Error::InvalidMetadata);
        }
        Ok(header)
    }

    pub(super) fn remove_record(bytes: &mut [u8], offset: usize) -> Result<(), Ext2Error> {
        let mut current = 0;
        let mut previous = None;
        while current < offset {
            let header = Self::record_at(bytes, current)?;
            let length = header.record_length as usize;
            previous = Some((current, header));
            current += length;
        }
        if current != offset {
            return Err(Ext2Error::InvalidMetadata);
        }

        let mut header = Self::record_at(bytes, offset)?;
        if let Some((previous_offset, mut previous_header)) = previous {
            previous_header.record_length += header.record_length;
            unsafe { ptr::write_unaligned(bytes.as_mut_ptr().add(previous_offset).cast(), previous_header) };
        } else {
            header.inode = 0;
            unsafe { ptr::write_unaligned(bytes.as_mut_ptr().add(offset).cast(), header) };
        }
        Ok(())
    }

    fn replace_record(bytes: &mut [u8], offset: usize, inode: u32, file_type: u8) -> Result<(), Ext2Error> {
        let mut header = Self::record_at(bytes, offset)?;
        header.inode = inode;
        header.file_type = file_type;
        unsafe { ptr::write_unaligned(bytes.as_mut_ptr().add(offset).cast(), header) };
        Ok(())
    }

    fn insert_record(&self, bytes: &mut [u8], inode: u32, file_type: u8, name: &[u8]) -> Result<bool, Ext2Error> {
        let header_size = size_of::<DiskDirHeader>();
        let needed = (header_size + name.len()).next_multiple_of(4);
        let mut offset = 0;
        while offset < bytes.len() {
            let mut header = Self::record_at(bytes, offset)?;
            let length = header.record_length as usize;
            let used = if header.inode == 0 { 0 } else { (header_size + header.name_length as usize).next_multiple_of(4) };
            if length - used >= needed {
                if used != 0 {
                    header.record_length = used as u16;
                    unsafe { ptr::write_unaligned(bytes.as_mut_ptr().add(offset).cast(), header) };
                }
                self.write_record(&mut bytes[offset + used..offset + length], inode, file_type, name);
                return Ok(true);
            }
            offset += length;
        }
        Ok(false)
    }

    pub(super) async fn commit_directory_edit(
        &self, directories: &[(u32, &[u8])], inodes: &[(u32, DiskInode)], pointer: Option<(u32, usize, u32)>,
    ) -> Result<(), Ext2Error> {
        let mut keys = [0; 8];
        let mut count = 0;
        let mut insert = |block: u32| -> Result<(), Ext2Error> {
            if block >= self.fs.blocks_count {
                return Err(Ext2Error::InvalidMetadata);
            }
            let block = block as usize;
            if !keys[..count].contains(&block) {
                *keys.get_mut(count).ok_or(Ext2Error::InvalidMetadata)? = block;
                count += 1;
            }
            Ok(())
        };

        for &(block, _) in directories {
            insert(block)?;
        }

        let mut locations = Vec::new();
        locations.try_reserve_exact(inodes.len()).map_err(|_| Ext2Error::OutOfMemory)?;
        for &(inode_num, _) in inodes {
            let (block, offset) = self.fs.inode_location(inode_num)?;
            if directories.iter().any(|&(directory_block, _)| directory_block == block) {
                return Err(Ext2Error::InvalidMetadata);
            }
            insert(block)?;
            locations.push((block, offset));
        }

        if let Some((block, index, _)) = pointer {
            if index >= self.fs.metadata_block_size()? as usize / size_of::<u32>() ||
                directories.iter().any(|&(directory_block, _)| directory_block == block) ||
                locations.iter().any(|&(inode_block, _)| inode_block == block)
            {
                return Err(Ext2Error::InvalidMetadata);
            }
            insert(block)?;
        }

        self.fs
            .cache
            .update_blocks(&keys[..count], |block, bytes| {
                for &(directory_block, image) in directories {
                    if block == directory_block as usize {
                        bytes.copy_from_slice(image);
                    }
                }
                for (&(inode_block, offset), &(_, inode)) in locations.iter().zip(inodes) {
                    if block == inode_block as usize {
                        unsafe { ptr::write_unaligned(bytes.as_mut_ptr().add(offset).cast::<DiskInode>(), inode) };
                    }
                }
                if let Some((table, index, value)) = pointer {
                    if block == table as usize {
                        PointerEdit::Set { block: table, index, value }.apply(bytes);
                    }
                }
            })
            .await
            .map_err(|_| Ext2Error::BlockWrite)
    }

    pub(super) fn publish_unlinked_file(&self, file: &Arc<Ext2File>, inode: DiskInode) {
        *file.inode_data.write() = inode;
        let mut dirty = self.fs.dirty_files.lock();
        if inode.links_count == 0 {
            dirty.remove(&file.inode_num);
        } else {
            dirty.insert(file.inode_num, Arc::clone(file));
        }
    }

    pub(super) fn open_directory(&self, inode_num: u32, inode: DiskInode) -> Arc<Ext2Directory> {
        let mut dirs = self.fs.active_dirs.lock();
        if let Some(dir) = dirs.get(&inode_num).and_then(|dir| dir.upgrade()) {
            return dir;
        }
        let dir = Arc::new(Ext2Directory::new(Arc::clone(&self.fs), inode_num, inode));
        dirs.insert(inode_num, Arc::downgrade(&dir));
        dir
    }

    pub(super) async fn open_directory_entry(&self, inode_num: u32) -> Result<Arc<Ext2Directory>, InvocationError> {
        if inode_num == 2 {
            return Err(InvocationError::UnsupportedOperation);
        }
        let inode = self.fs.read_inode(inode_num).await?;
        if inode.mode & 0xf000 != 0x4000 {
            return Err(InvocationError::NotDirectory);
        }
        if inode.links_count == 0 {
            return Err(Ext2Error::InvalidMetadata.into());
        }

        let dir = self.open_directory(inode_num, inode);
        Ok(dir)
    }

    pub(super) async fn check_empty_directory(&self, inode: &DiskInode) -> Result<(), InvocationError> {
        if inode.file_acl != 0 {
            return Err(InvocationError::UnsupportedOperation);
        }
        if !self.fs.directory_is_empty(inode).await? {
            return Err(InvocationError::DirectoryNotEmpty);
        }
        if inode.links_count != 2 {
            return Err(Ext2Error::InvalidMetadata.into());
        }
        Ok(())
    }

    async fn open_rename_inode(&self, inode_num: u32) -> Result<RenameInode, InvocationError> {
        if let Some(file) = Ext2File::active(&self.fs, inode_num) {
            return Ok(RenameInode::File(file));
        }
        let inode = self.fs.read_inode(inode_num).await?;
        if inode.links_count == 0 {
            return Err(Ext2Error::InvalidMetadata.into());
        }
        match inode.mode & 0xf000 {
            0x8000 | 0xa000 => Ok(RenameInode::File(Ext2File::get_or_open(&self.fs, inode_num, inode))),
            0x4000 => self.open_directory_entry(inode_num).await.map(RenameInode::Directory),
            _ => Err(InvocationError::UnsupportedOperation),
        }
    }

    async fn check_move_ancestry(&self, source: u32, mut current: u32) -> Result<(), InvocationError> {
        for _ in 0..self.fs.inodes_count {
            if current == source {
                return Err(InvocationError::InvalidArgument);
            }
            if current == 2 {
                return Ok(());
            }
            let inode = self.fs.read_inode(current).await?;
            current = self.fs.lookup_in_dir(&inode, "..").await?.ok_or(Ext2Error::InvalidMetadata)?;
        }
        Err(Ext2Error::InvalidMetadata.into())
    }

    pub(super) async fn rename_ext2_child_locked(
        &self, name: &str, destination: &Self, destination_name: &str, destination_rights: AccessRights, options: RenameOptions,
    ) -> Result<(), InvocationError> {
        Name::new(name)?;
        Name::new(destination_name)?;
        if !Arc::ptr_eq(&self.fs, &destination.fs) {
            return Err(InvocationError::CrossDeviceLink);
        }

        let same_parent = self.inode_num == destination.inode_num;
        let mut source_parent = *self.inode_data.read();
        let mut destination_parent = *destination.inode_data.read();
        Self::check_live_parent(&source_parent)?;
        Self::check_live_parent(&destination_parent)?;
        self.fs.check_directory_writable(&source_parent)?;
        self.fs.check_directory_writable(&destination_parent)?;

        let (source_entry, mut source_buffer) = self.read_entry(&source_parent, name).await?.ok_or(InvocationError::PathNotFound)?;
        let source = self.open_rename_inode(source_entry.inode).await?;
        if options.directory_required && !matches!(&source, RenameInode::Directory(_)) {
            return Err(InvocationError::NotDirectory);
        }
        let destination_entry = self.read_entry(&destination_parent, destination_name).await?;

        if destination_entry.is_some() && !options.replace {
            return Err(InvocationError::AlreadyExists);
        }
        if destination_entry.as_ref().is_some_and(|(entry, _)| entry.inode == source_entry.inode) {
            return Ok(());
        }
        if destination_entry.is_some() {
            destination_rights.err_if_no(AccessRights::REMOVE)?;
        }
        let parents = [self.inode_num, destination.inode_num];
        if parents.contains(&source_entry.inode) || destination_entry.as_ref().is_some_and(|(entry, _)| parents.contains(&entry.inode)) {
            return Err(InvocationError::InvalidArgument);
        }

        let replaced = match &destination_entry {
            Some((entry, _)) => Some(self.open_rename_inode(entry.inode).await?),
            None => None,
        };

        // Namespace mutations are serialized. Other file operations take only one I/O lock.
        let _source_io = match source.file() {
            Some(file) => Some(file.file_vmo.io_lock.lock().await),
            None => None,
        };
        let _replaced_io = match replaced.as_ref().and_then(RenameInode::file) {
            Some(file) => Some(file.file_vmo.io_lock.lock().await),
            None => None,
        };

        let source_is_dir = matches!(source, RenameInode::Directory(_));
        let mut source_inode = source.inode();
        let file_type = if !self.fs.directory_file_types {
            0
        } else if source_inode.is_symlink() {
            7
        } else if source_is_dir {
            2
        } else {
            1
        };

        let now = get_realtime().0 as u32;
        source_inode.ctime = now;
        source_parent.ctime = now;
        source_parent.mtime = now;
        destination_parent.ctime = now;
        destination_parent.mtime = now;

        let replaced_inode = match &replaced {
            Some(RenameInode::Directory(dir)) if source_is_dir => {
                let mut inode = *dir.inode_data.read();
                self.check_empty_directory(&inode).await?;
                inode.links_count = 0;
                inode.ctime = now;
                destination_parent.links_count = destination_parent.links_count.checked_sub(1).ok_or(Ext2Error::InvalidMetadata)?;
                Some(inode)
            },
            Some(RenameInode::File(file)) if !source_is_dir => {
                let mut inode = *file.inode_data.read();
                if inode.links_count == 1 && inode.file_acl != 0 {
                    return Err(InvocationError::UnsupportedOperation);
                }
                inode.links_count = inode.links_count.checked_sub(1).ok_or(Ext2Error::InvalidMetadata)?;
                inode.ctime = now;
                Some(inode)
            },
            Some(RenameInode::Directory(_)) => return Err(InvocationError::IsDirectory),
            Some(RenameInode::File(_)) => return Err(InvocationError::NotDirectory),
            None => None,
        };

        let dotdot = if source_is_dir && !same_parent {
            self.fs.check_directory_writable(&source_inode)?;
            self.check_move_ancestry(source_entry.inode, destination.inode_num).await?;
            let (entry, mut buffer) = self.read_entry(&source_inode, "..").await?.ok_or(Ext2Error::InvalidMetadata)?;

            if entry.inode != self.inode_num || entry.block == source_entry.block {
                return Err(Ext2Error::InvalidMetadata.into());
            }
            Self::replace_record(self.block_bytes_mut(&mut buffer)?, entry.offset, destination.inode_num, file_type)?;

            source_parent.links_count = source_parent.links_count.checked_sub(1).ok_or(Ext2Error::InvalidMetadata)?;
            destination_parent.links_count = destination_parent.links_count.checked_add(1).ok_or(Ext2Error::NoSpace)?;
            Some((entry.block, buffer))
        } else {
            None
        };

        let source_bytes = self.block_bytes_mut(&mut source_buffer)?;
        let mut destination_buffer = None;
        let mut replace_inode_num = None;
        let mut growth_buffer = None;

        match destination_entry {
            Some((entry, mut buffer)) => {
                replace_inode_num = Some(entry.inode);
                if entry.block == source_entry.block {
                    Self::replace_record(source_bytes, entry.offset, source_entry.inode, file_type)?;
                } else {
                    Self::replace_record(self.block_bytes_mut(&mut buffer)?, entry.offset, source_entry.inode, file_type)?;
                    destination_buffer = Some((entry.block, buffer));
                }
                Self::remove_record(source_bytes, source_entry.offset)?;
            },
            None => {
                Self::remove_record(source_bytes, source_entry.offset)?;
                let inserted =
                    same_parent && self.insert_record(source_bytes, source_entry.inode, file_type, destination_name.as_bytes())?;

                if !inserted {
                    let mut buffer = PhysBuffer::new().ok_or(InvocationError::OutOfMemory)?;
                    let blocks = self.fs.directory_block_count(&destination_parent)?;
                    for index in 0..blocks {
                        let block = self.fs.resolve_file_block(&destination_parent, index).await?;
                        if block == source_entry.block {
                            if !same_parent {
                                return Err(Ext2Error::InvalidMetadata.into());
                            }
                            continue;
                        }
                        if block == 0 {
                            return Err(Ext2Error::InvalidMetadata.into());
                        }

                        self.fs.read_metadata_block(block, &buffer).await?;
                        if self.insert_record(
                            self.block_bytes_mut(&mut buffer)?,
                            source_entry.inode,
                            file_type,
                            destination_name.as_bytes(),
                        )? {
                            destination_buffer = Some((block, buffer));
                            break;
                        }
                    }

                    if destination_buffer.is_none() {
                        let mut buffer = PhysBuffer::new().ok_or(InvocationError::OutOfMemory)?;
                        let bytes = self.block_bytes_mut(&mut buffer)?;
                        bytes.fill(0);
                        self.write_record(bytes, source_entry.inode, file_type, destination_name.as_bytes());
                        growth_buffer = Some(buffer);
                    }
                }
            },
        }

        let mut directories = Vec::new();
        directories.try_reserve_exact(3).map_err(|_| InvocationError::OutOfMemory)?;
        directories.push((source_entry.block, &*source_bytes));
        for edit in [destination_buffer.as_ref(), dotdot.as_ref()].into_iter().flatten() {
            if directories.iter().any(|&(block, _)| block == edit.0) {
                return Err(Ext2Error::InvalidMetadata.into());
            }
            let bytes = unsafe { slice::from_raw_parts(edit.1.virt() as *const u8, source_bytes.len()) };
            directories.push((edit.0, bytes));
        }

        let mut inodes = Vec::new();
        inodes.try_reserve_exact(4).map_err(|_| InvocationError::OutOfMemory)?;
        inodes.push((source_entry.inode, source_inode));
        if let (Some(num), Some(inode)) = (replace_inode_num, replaced_inode) {
            inodes.push((num, inode));
        }
        if !same_parent {
            inodes.push((self.inode_num, source_parent));
        }

        let mut staged = None;
        if let Some(buffer) = &growth_buffer {
            let index = self.fs.directory_block_count(&destination_parent)?;
            let size = destination_parent.size.checked_add(self.fs.block_size).ok_or(Ext2Error::NoSpace)?;
            let allocation = self.fs.stage_file_block(&mut destination_parent, index, Some(buffer), Allocation::Unreserved).await?;
            if allocation.count == 0 {
                return Err(Ext2Error::InvalidMetadata.into());
            }
            destination_parent.size = size;
            staged = Some(allocation);
        }
        inodes.push((destination.inode_num, destination_parent));

        let result = self.commit_directory_edit(&directories, &inodes, staged.as_ref().and_then(|allocation| allocation.link)).await;

        if let Err(error) = result {
            if let Some(allocation) = &staged {
                self.fs.release_staged_blocks(allocation).await;
            }
            return Err(error.into());
        }

        if !same_parent {
            *self.inode_data.write() = source_parent;
        }
        *destination.inode_data.write() = destination_parent;

        match &source {
            RenameInode::File(file) => *file.inode_data.write() = source_inode,
            RenameInode::Directory(dir) => {
                *dir.inode_data.write() = source_inode;
            },
        }
        match (&replaced, replaced_inode) {
            (Some(RenameInode::File(file)), Some(inode)) => self.publish_unlinked_file(file, inode),
            (Some(RenameInode::Directory(dir)), Some(inode)) => {
                *dir.inode_data.write() = inode;
                dir.changes.advance();
            },
            _ => {},
        }
        self.changes.advance();
        if !same_parent {
            destination.changes.advance();
        }
        Ok(())
    }

    pub(super) async fn link_file_locked(&self, name: &str, destination: &Self, destination_name: &str) -> Result<(), InvocationError> {
        Name::new(name)?;
        Name::new(destination_name)?;
        let source_parent = *self.inode_data.read();
        let parent = *destination.inode_data.read();
        Self::check_live_parent(&source_parent)?;
        Self::check_live_parent(&parent)?;
        self.fs.check_directory_writable(&parent)?;

        let inode_num = self.fs.lookup_in_dir(&source_parent, name).await?.ok_or(InvocationError::PathNotFound)?;
        let RenameInode::File(file) = self.open_rename_inode(inode_num).await? else { return Err(InvocationError::IsDirectory) };
        if file.inode_data.read().is_symlink() {
            return Err(InvocationError::UnsupportedOperation);
        }
        if self.fs.lookup_in_dir(&parent, destination_name).await?.is_some() {
            return Err(InvocationError::AlreadyExists);
        }

        let _io = file.file_vmo.io_lock.lock().await;
        let mut inode = *file.inode_data.read();
        if inode.links_count >= MAX_LINKS {
            return Err(InvocationError::NoSpace);
        }
        inode.links_count += 1;
        inode.ctime = get_realtime().0 as u32;

        // count first: a crash in between leaks the file's space, where the other order could free a file that still has a name
        self.fs.write_inode(inode_num, &inode).await?;
        *file.inode_data.write() = inode;

        let added = destination.add_dir_entry(&parent, destination_name, inode_num, 1).await;
        if added.is_err() {
            inode.links_count -= 1;
            if self.fs.write_inode(inode_num, &inode).await.is_ok() {
                *file.inode_data.write() = inode;
            }
        }
        added
    }
}
