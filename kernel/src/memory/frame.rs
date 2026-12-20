use core::sync::atomic::{
    AtomicBool,
    Ordering,
};

use alloc::vec::Vec;
use hal::mmu::{
    DIRECT_MAP_OFFSET,
    PageSize,
};

use crate::memory::pmm::buddy_free_load;
use crate::memory::vmo::reclaim_page_cache;
use crate::memory::ALLOCATOR;

/// free frames kept in reserve. below this, frame allocations give back page cache first
/// so that the kernel heap can still finds pages.
const LOW_WATERMARK: usize = 1024; // 4 MiB

/// pages one reclaim pass tries to free
const RECLAIM_BATCH: usize = 256; // 1 MiB

static RECLAIM_EXHAUSTED: AtomicBool = AtomicBool::new(false);

fn reclaim(force: bool) {
    if !force && RECLAIM_EXHAUSTED.load(Ordering::Relaxed) {
        return;
    }
    if reclaim_page_cache(RECLAIM_BATCH) == 0 {
        RECLAIM_EXHAUSTED.store(true, Ordering::Relaxed);
    }
}

#[derive(Debug)]
pub struct Frame4K {
    phys: usize,
}

impl Frame4K {
    pub fn allocate() -> Option<Self> {
        if let Some(phys) = ALLOCATOR.alloc(PageSize::Size4K) {
            if buddy_free_load() < LOW_WATERMARK {
                reclaim(false)
            };
            return Some(Self { phys });
        }
        // out of frames: give back page cache and try once more
        reclaim(true);
        ALLOCATOR.alloc(PageSize::Size4K).map(|phys| Self { phys })
    }

    pub fn allocate_zeroed() -> Option<Self> {
        let frame = Self::allocate()?;

        unsafe {
            core::ptr::write_bytes(frame.virt() as *mut u8, 0, PageSize::Size4K.bytes());
        }
        Some(frame)
    }

    pub fn allocate_contiguous(pages: usize) -> Option<Vec<Self>> {
        let order = pages.next_power_of_two().trailing_zeros() as usize;
        let base = ALLOCATOR.alloc_split(order).or_else(|| {
            reclaim(true);
            ALLOCATOR.alloc_split(order)
        })?;
        let page = PageSize::Size4K.bytes();
        let mut frames: Vec<Self> = (0..1usize << order).map(|i| Self { phys: base + i * page }).collect();
        frames.truncate(pages);
        for frame in &frames {
            unsafe { core::ptr::write_bytes(frame.virt() as *mut u8, 0, page) };
        }
        Some(frames)
    }

    pub fn phys(&self) -> usize { self.phys }

    pub fn virt(&self) -> usize { self.phys + *DIRECT_MAP_OFFSET }
}

impl Drop for Frame4K {
    fn drop(&mut self) {
        ALLOCATOR.free(self.phys, PageSize::Size4K);
        if RECLAIM_EXHAUSTED.load(Ordering::Relaxed) {
            RECLAIM_EXHAUSTED.store(false, Ordering::Relaxed);
        }
    }
}
