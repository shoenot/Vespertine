use core::sync::atomic::{
    AtomicBool,
    Ordering,
};

use hal::mmu::{
    DIRECT_MAP_OFFSET,
    PageSize,
};

use crate::memory::GLOBAL_PMM;
use crate::memory::vmo::reclaim_page_cache;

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
        let (phys, free) = {
            let mut pmm = GLOBAL_PMM.lock();
            (pmm.alloc(PageSize::Size4K), pmm.buddy_free_frames)
        };
        if let Some(phys) = phys {
            if free < LOW_WATERMARK {
                reclaim(false);
            }
            return Some(Self { phys });
        }

        // out of frames: give back page cache and try once more
        reclaim(true);
        let phys = GLOBAL_PMM.lock().alloc(PageSize::Size4K)?;
        Some(Self { phys })
    }

    pub fn allocate_zeroed() -> Option<Self> {
        let frame = Self::allocate()?;

        unsafe {
            core::ptr::write_bytes(frame.virt() as *mut u8, 0, PageSize::Size4K.bytes());
        }
        Some(frame)
    }

    pub fn phys(&self) -> usize { self.phys }

    pub fn virt(&self) -> usize { self.phys + *DIRECT_MAP_OFFSET }
}

impl Drop for Frame4K {
    fn drop(&mut self) {
        GLOBAL_PMM.lock().free(self.phys, PageSize::Size4K);
        // only write when set, so frees don't all contend on this line
        if RECLAIM_EXHAUSTED.load(Ordering::Relaxed) {
            RECLAIM_EXHAUSTED.store(false, Ordering::Relaxed);
        }
    }
}
