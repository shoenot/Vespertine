use alloc::boxed::Box;
use core::fmt::Debug;
use alloc::sync::Arc;

use async_trait::async_trait;
pub use ext2::init::Ext2Backend;

use crate::{memory::Frame4K, object::invoke::InvocationError};

pub(crate) mod backing;
pub(crate) mod ext2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VfsNodeType {
    File,
    Directory,
    Symlink,
    Special,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VfsReadError {
    InvalidArgument,
    OutOfMemory,
    Io,
}

impl From<VfsReadError> for InvocationError {
    fn from(error: VfsReadError) -> Self {
        match error {
            VfsReadError::InvalidArgument => Self::InvalidArgument,
            VfsReadError::OutOfMemory => Self::OutOfMemory,
            VfsReadError::Io => Self::Io,
        }
    }
}

#[async_trait]
pub trait VfsNode: Send + Sync + Debug {
    /// Read from a page-aligned file offset into consecutive frames
    /// The last frame may be filled up to the last disk block covered by the read
    async fn read_pages(&self, offset: usize, frames: &[Arc<Frame4K>], len: usize) -> Result<usize, VfsReadError>;

    fn size(&self) -> usize;

    fn node_type(&self) -> VfsNodeType;
}

#[derive(Debug)]
pub struct DiskUsage {
    pub total_bytes: u64,
    pub used_bytes: u64,
}
