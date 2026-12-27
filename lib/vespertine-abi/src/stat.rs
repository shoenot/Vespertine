use vespertine_common::bitflags;

use crate::Wire;

#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Wire)]
pub enum ObjectType {
    File = 1,
    Directory = 2,
    Other = 3,
    Device = 4,
    Symlink = 5,
}

pub const STAT_DEVICE_INITRD: u64 = 0;
pub const STAT_DEVICE_EXT2: u64 = 1;
pub const STAT_DEVICE_KERNEL: u64 = 2;

/// ObjectType bits, for opens that accept more than one kind
pub const ACCEPT_FILE: u8 = 1 << 0;
pub const ACCEPT_DIRECTORY: u8 = 1 << 1;
pub const ACCEPT_OTHER: u8 = 1 << 2;
pub const ACCEPT_DEVICE: u8 = 1 << 3;
pub const ACCEPT_SYMLINK: u8 = 1 << 4;
pub const ACCEPT_ANY: u8 = ACCEPT_FILE | ACCEPT_DIRECTORY | ACCEPT_OTHER | ACCEPT_DEVICE | ACCEPT_SYMLINK;

pub const fn accept_bit(kind: ObjectType) -> u8 { 1 << (kind as u8 - 1) }

/// At least one known ACCEPT_* bit and no unknown ones.
pub const fn valid_accept(bits: &u8) -> bool { *bits != 0 && *bits & !ACCEPT_ANY == 0 }

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct FileStat {
    pub object_type: u32,
    pub mode: u32,
    pub user: u16,
    pub _group: u32,
    pub inode: u64,
    pub device: u64,
    pub size: u64,
    pub block_size: u32,
    pub blocks: u64,
    pub nlink: u32,
    pub atime_sec: i64,
    pub atime_nsec: i64,
    pub mtime_sec: i64,
    pub mtime_nsec: i64,
    pub ctime_sec: i64,
    pub ctime_nsec: i64,
}

impl FileStat {
    pub const fn zeroed() -> FileStat {
        FileStat {
            object_type: 0,
            mode: 0,
            user: 0,
            _group: 0,
            inode: 0,
            device: 0,
            size: 0,
            block_size: 0,
            blocks: 0,
            nlink: 0,
            atime_sec: 0,
            atime_nsec: 0,
            mtime_sec: 0,
            mtime_nsec: 0,
            ctime_sec: 0,
            ctime_nsec: 0,
        }
    }
}

#[repr(C)]
pub enum DirEntryType {
    Unknown = 0,
    Directory = 1,
    File = 2,
    Object = 3,
    Symlink = 4,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct FsStats {
    pub total_blocks: u64,
    pub free_blocks: u64,
    pub available_blocks: u64,
    pub total_inodes: u64,
    pub free_inodes: u64,
    pub filesystem_id: u64,
    pub block_size: u32,
    pub maximum_name_length: u32,
    pub filesystem_kind: FilesystemKind,
    pub flags: FilesystemFlags,
}

impl FsStats {
    pub const fn zeroed() -> Self {
        Self {
            total_blocks: 0,
            free_blocks: 0,
            available_blocks: 0,
            total_inodes: 0,
            free_inodes: 0,
            filesystem_id: 0,
            block_size: 0,
            maximum_name_length: 0,
            filesystem_kind: FilesystemKind::Unknown,
            flags: FilesystemFlags::new(),
        }
    }
}

#[repr(u32)]
#[derive(Debug, Clone, Copy)]
pub enum FilesystemKind {
    Unknown = 0,

    // virtual or memory backed
    Tmpfs = 1,
    Ramfs = 2,

    // ext filesystems
    Ext2 = 3,
    Ext3 = 4,
    Ext4 = 5,

    // cross platform + windows
    Fat = 6,
    ExFat = 7,
    Iso9660 = 8,
    Udf = 9,
    Ntfs = 10,

    // other linux/unix
    Ufs = 11,
    Zfs = 12,
    Btrfs = 13,
    Xfs = 14,

    // apple
    Apfs = 15,
    HfsPlus = 16,

    // userspace/virtio
    Fuse = 17,
    VirtioFs = 18,
}

bitflags! {
    #[repr(C)]
    pub struct FilesystemFlags: u32 {
        const READ_ONLY           = 1 << 0;
        const RECORDS_ATIME       = 1 << 1;
    }
}
