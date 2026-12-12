use alloc::sync::Arc;
use core::fmt::Debug;

use hal::mmu::{
    PageFlags,
    PhysAddr,
};

use crate::memory::Frame4K;
use crate::memory::pool::PoolState;
use crate::object::invoke::InvocationError;

mod anonymous;
pub use anonymous::AnonymousVmo;

mod file;
pub use file::{
    FilePageWriteback,
    FileVmo,
    PageFill,
    reclaim_page_cache,
};

mod device;
pub use device::DeviceVmo;

mod private_file;
pub use private_file::PrivateFileVmo;

pub enum MappingPage {
    Owned(Arc<Frame4K>),
    Shared(Arc<Frame4K>),
    Device { phys: PhysAddr, cache: PageFlags },
}

pub enum PageLookup {
    Ready(MappingPage),
    Fill(Arc<PageFill>),
}

pub trait PagedBackingStore: Send + Sync + Debug {
    fn request_page(&self, offset: usize) -> Result<usize, ()>;

    fn clone_range(&self, _offset: usize, _len: usize, _pool: &Arc<PoolState>) -> Result<Arc<dyn PagedBackingStore>, InvocationError> {
        Err(InvocationError::UnsupportedOperation)
    }

    fn page_for_mapping(&self, offset: usize) -> Result<MappingPage, ()>;

    fn device_mapping_len(&self) -> Option<usize> { None }

    fn as_anonymous(&self) -> Option<&AnonymousVmo> { None }

    fn page_for_fault(&self, offset: usize, _write: bool) -> Result<PageLookup, ()> { self.page_for_mapping(offset).map(PageLookup::Ready) }
}
