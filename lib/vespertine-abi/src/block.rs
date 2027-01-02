use vespertine_abi_derive::Wire;
use vespertine_common::bitflags;

use crate::{
    DeviceNodeId, DmaSegment, SysError, WireField,
};

bitflags! {
    #[repr(C)]
    pub struct BlockFlags: u32 {
        const READ_ONLY = 1 << 0;
        const FLUSH     = 1 << 1;
    }
}

impl WireField for BlockFlags {
    fn decode(bytes: &[u8], at: usize) -> Result<Self, SysError> {
        let bits = u32::decode(bytes, at)?;
        if bits & !Self::all().0 != 0 {
            return Err(SysError::InvalidArgument);
        }
        Ok(Self(bits))
    }
}

/// sectors are always 512 bytes, whatever the logical block size
#[repr(C)]
#[derive(Debug, Clone, Copy, Wire)]
pub struct BlockQueueConfig {
    pub sectors: u64,
    pub logical_block_size: u32,
    pub max_segments: u32,
    pub depth: u32,
    pub flags: BlockFlags,
    /// which disk this is on a device that has several
    pub unit: u32,
    pub reserved: u32,
}
const _: () = assert!(size_of::<BlockQueueConfig>() == 32);

#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Wire)]
pub enum BlockRequestKind {
    Read = 0,
    Write = 1,
    Flush = 2,
}

pub const BLOCK_SEGMENTS: usize = 30;

/// only the first segment_count segments are written by the kernel
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct BlockRequest {
    pub id: u64,
    pub sector: u64,
    pub kind: BlockRequestKind,
    pub segment_count: u32,
    pub reserved: u64,
    pub segments: [DmaSegment; BLOCK_SEGMENTS],
}
const _: () = assert!(size_of::<BlockRequest>() == 512);

#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Wire)]
pub enum BlockStatus {
    Ok = 0,
    Io = 1,
    Unsupported = 2,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Wire)]
pub struct BlockReply {
    pub id: u64,
    pub status: BlockStatus,
    pub reserved: u32,
}
const _: () = assert!(size_of::<BlockReply>() == 16);

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct DiskInfo {
    /// the device this disk is on
    pub node: DeviceNodeId,
    pub sectors: u64,
    pub logical_block_size: u32,
    pub flags: BlockFlags,
    pub unit: u32,
    pub reserved: u32,
}
const _: () = assert!(size_of::<DiskInfo>() == 32);
