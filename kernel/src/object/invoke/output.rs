use core::mem::{
    offset_of,
    size_of,
};

use vespertine_abi::{
    FileStat,
    FsStats,
    IoCompletion,
    ProcInfo,
};

macro_rules! field {
    ($bytes:ident, $ty:ty, $field:ident, $value:expr) => {{
        let value = ($value).to_le_bytes();
        let start = offset_of!($ty, $field);
        $bytes[start..start + value.len()].copy_from_slice(&value);
    }};
}

pub(crate) fn encode_file_stat(stat: &FileStat) -> [u8; size_of::<FileStat>()] {
    let mut bytes = [0; size_of::<FileStat>()];
    field!(bytes, FileStat, object_type, stat.object_type);
    field!(bytes, FileStat, mode, stat.mode);
    field!(bytes, FileStat, user, stat.user);
    field!(bytes, FileStat, _group, stat._group);
    field!(bytes, FileStat, inode, stat.inode);
    field!(bytes, FileStat, device, stat.device);
    field!(bytes, FileStat, size, stat.size);
    field!(bytes, FileStat, block_size, stat.block_size);
    field!(bytes, FileStat, blocks, stat.blocks);
    field!(bytes, FileStat, nlink, stat.nlink);
    field!(bytes, FileStat, atime_sec, stat.atime_sec);
    field!(bytes, FileStat, atime_nsec, stat.atime_nsec);
    field!(bytes, FileStat, mtime_sec, stat.mtime_sec);
    field!(bytes, FileStat, mtime_nsec, stat.mtime_nsec);
    field!(bytes, FileStat, ctime_sec, stat.ctime_sec);
    field!(bytes, FileStat, ctime_nsec, stat.ctime_nsec);
    bytes
}

pub(crate) fn encode_fs_stat(stat: &FsStats) -> [u8; size_of::<FsStats>()] {
    let mut bytes = [0; size_of::<FsStats>()];
    field!(bytes, FsStats, total_blocks, stat.total_blocks);
    field!(bytes, FsStats, free_blocks, stat.free_blocks);
    field!(bytes, FsStats, available_blocks, stat.available_blocks);
    field!(bytes, FsStats, total_inodes, stat.total_inodes);
    field!(bytes, FsStats, free_inodes, stat.free_inodes);
    field!(bytes, FsStats, filesystem_id, stat.filesystem_id);
    field!(bytes, FsStats, block_size, stat.block_size);
    field!(bytes, FsStats, maximum_name_length, stat.maximum_name_length);
    field!(bytes, FsStats, filesystem_kind, stat.filesystem_kind as u32);
    field!(bytes, FsStats, flags, stat.flags.0 as u32);
    bytes
}

pub(crate) fn encode_proc_info(info: &ProcInfo) -> [u8; size_of::<ProcInfo>()] {
    let mut bytes = [0; size_of::<ProcInfo>()];
    field!(bytes, ProcInfo, pid, info.pid);
    field!(bytes, ProcInfo, user, info.user.0);
    field!(bytes, ProcInfo, name_len, info.name_len);
    field!(bytes, ProcInfo, reserved, info.reserved);
    let name = offset_of!(ProcInfo, name);
    bytes[name..name + info.name.len()].copy_from_slice(&info.name);
    field!(bytes, ProcInfo, state, info.state as u32);
    field!(bytes, ProcInfo, active_threads, info.active_threads);
    field!(bytes, ProcInfo, memory_usage, info.memory_usage);
    field!(bytes, ProcInfo, term_reason, info.term_reason as u32);
    field!(bytes, ProcInfo, term_code, info.term_code);
    field!(bytes, ProcInfo, term_detail, info.term_detail);
    bytes
}

pub(crate) fn encode_io_completion(completion: &IoCompletion) -> [u8; size_of::<IoCompletion>()] {
    let mut bytes = [0; size_of::<IoCompletion>()];
    field!(bytes, IoCompletion, cookie, completion.cookie);
    field!(bytes, IoCompletion, bytes, completion.bytes);
    field!(bytes, IoCompletion, status, completion.status);
    bytes
}
