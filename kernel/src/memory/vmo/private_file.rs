use alloc::collections::BTreeMap;
use alloc::sync::Arc;

use super::{
    FileVmo,
    MappingPage,
    PageLookup,
    PagedBackingStore,
};
use crate::memory::pool::PoolReservation;
use crate::memory::{
    Frame4K,
    PAGE_SIZE_4K,
};
use crate::storage::fs::VfsNode;
use crate::sync::IrqTicketLock;

#[derive(Debug)]
pub struct PrivateFileVmo {
    _node: Arc<dyn VfsNode>,
    cache: Arc<FileVmo>,
    file_offset: usize, // file offset of first byte, page aligned
    file_bytes: usize,
    size: usize,
    private: IrqTicketLock<BTreeMap<usize, Arc<Frame4K>>>,
    _reservation: Option<PoolReservation>,
    executable: bool,
}

impl PrivateFileVmo {
    pub fn new(
        cache: Arc<FileVmo>, file_offset: usize, file_bytes: usize, size: usize, reservation: Option<PoolReservation>,
    ) -> Option<Arc<Self>> {
        Self::create(cache, file_offset, file_bytes, size, reservation, false)
    }

    pub fn new_executable(cache: Arc<FileVmo>, file_offset: usize, file_bytes: usize, size: usize) -> Option<Arc<Self>> {
        Self::create(cache, file_offset, file_bytes, size, None, true)
    }

    fn create(
        cache: Arc<FileVmo>, file_offset: usize, file_bytes: usize, size: usize, reservation: Option<PoolReservation>, executable: bool,
    ) -> Option<Arc<Self>> {
        debug_assert_eq!(file_offset % PAGE_SIZE_4K, 0);
        let node = cache.node()?;
        if executable {
            cache.begin_executing();
        }
        Some(Arc::new(Self {
            _node: node,
            cache,
            file_offset,
            file_bytes: file_bytes.min(size),
            size,
            private: IrqTicketLock::new(BTreeMap::new()),
            _reservation: reservation,
            executable,
        }))
    }

    fn privatize(&self, page: usize, frame: Frame4K) -> MappingPage {
        MappingPage::Owned(Arc::clone(self.private.lock().entry(page).or_insert_with(|| Arc::new(frame))))
    }
}

impl PagedBackingStore for PrivateFileVmo {
    fn request_page(&self, _offset: usize) -> Result<usize, ()> { Err(()) }

    fn page_for_mapping(&self, offset: usize) -> Result<MappingPage, ()> {
        match self.page_for_fault(offset, false)? {
            PageLookup::Ready(page) => Ok(page),
            PageLookup::Fill(_) => Err(()),
        }
    }

    fn page_for_fault(&self, offset: usize, write: bool) -> Result<PageLookup, ()> {
        if offset >= self.size {
            return Err(());
        };
        let page = offset - offset % PAGE_SIZE_4K;

        if let Some(frame) = self.private.lock().get(&page) {
            return Ok(PageLookup::Ready(MappingPage::Owned(Arc::clone(frame))));
        }

        let file_page = self.file_offset + page;
        let data = self.file_bytes.saturating_sub(page).min(PAGE_SIZE_4K);
        // the node is pinned, so a missing size is a bug, not EOF
        let past_eof = file_page >= self.cache.file_size().ok_or(())?;
        if data == 0 || past_eof {
            return Ok(PageLookup::Ready(self.privatize(page, Frame4K::allocate_zeroed().ok_or(())?)));
        }

        let Some(cached) = self.cache.cached_frame(file_page) else {
            let fill = self.cache.start_or_join_fill_locked(file_page).map_err(|_| ())?;
            return Ok(PageLookup::Fill(fill));
        };

        if !write && data == PAGE_SIZE_4K {
            return Ok(PageLookup::Ready(MappingPage::Shared(cached)));
        }

        let frame = Frame4K::allocate_zeroed().ok_or(())?;
        unsafe { core::ptr::copy_nonoverlapping(cached.virt() as *const u8, frame.virt() as *mut u8, data) };
        Ok(PageLookup::Ready(self.privatize(page, frame)))
    }
}

impl Drop for PrivateFileVmo {
    fn drop(&mut self) {
        if self.executable {
            self.cache.end_executing();
        }
    }
}
