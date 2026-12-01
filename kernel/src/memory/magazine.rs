use core::sync::atomic::Ordering;

use crate::memory::pmm::{
    PF_CACHED,
    PF_FREE,
    PF_KERNEL,
};
use crate::memory::{
    GLOBAL_PMM,
    PageSize,
    frame_meta,
};

pub const MAG_CAPACITY: usize = 256;

#[inline(always)]
fn cache_page(addr: usize) {
    if cfg!(feature = "diagnostics") {
        debug_assert!(addr % 4096 == 0);
        let flags = &frame_meta(addr).flags;
        let prev = flags.load(Ordering::Relaxed);
        if prev & (PF_CACHED | PF_FREE) != 0 {
            panic!("DOUBLE FREE of {:#X} (flags before: {:#b})", addr, prev);
        }
        flags.store(PF_KERNEL | PF_CACHED, Ordering::Relaxed);
    }
}

#[inline(always)]
fn uncache_page(addr: usize) {
    if cfg!(feature = "diagnostics") {
        frame_meta(addr).flags.store(PF_KERNEL, Ordering::Relaxed);
    }
}

pub struct Magazine {
    pages: [usize; MAG_CAPACITY], // memory addrs
    count: usize,
}

impl Magazine {
    pub const fn init() -> Self { Self { pages: [0; MAG_CAPACITY], count: 0 } }

    pub fn len(&self) -> usize { self.count }

    pub fn alloc(&mut self) -> Option<usize> {
        if self.count != 0 {
            self.count -= 1;
            let page = core::mem::replace(&mut self.pages[self.count], 0);
            uncache_page(page);
            return Some(page);
        }

        let mut pmm = GLOBAL_PMM.lock();
        let requested = pmm.alloc(PageSize::Size4K)?;

        for _ in 0..(MAG_CAPACITY / 2 - 1) {
            let Some(page) = pmm.alloc(PageSize::Size4K) else { break };
            cache_page(page);
            self.pages[self.count] = page;
            self.count += 1;
        }

        Some(requested)
    }

    pub fn free(&mut self, addr: usize) {
        cache_page(addr);

        if self.count == MAG_CAPACITY {
            let mut pmm = GLOBAL_PMM.lock();
            for _ in 0..(MAG_CAPACITY / 2) {
                self.count -= 1;
                let page = self.pages[self.count];
                uncache_page(page);
                pmm.free(page, PageSize::Size4K);
            }
        }
        self.pages[self.count] = addr;
        self.count += 1;
    }
}
