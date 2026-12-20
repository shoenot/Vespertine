use core::slice::from_raw_parts_mut;
use core::sync::atomic::{
    AtomicPtr,
    AtomicU16,
    AtomicUsize,
    Ordering,
};

use hal::boot::{
    BootMemoryKind,
    BootMemoryRegion,
    for_each_memory_region,
};
use hal::mmu::PageSize;

pub use crate::memory::{
    DIRECT_MAP_OFFSET,
    PAGE_SIZE_4K,
};

static ORDER_MAX: usize = 11;

pub const PF_FREE: u16 = 1 << 0;
pub const PF_KERNEL: u16 = 1 << 1;
pub const PF_PAGE_TABLE: u16 = 1 << 2;
pub const PF_VMO: u16 = 1 << 3;
pub const PF_PINNED: u16 = 1 << 4;
pub const PF_BUDDY_HEAD: u16 = 1 << 5;
pub const PF_CACHED: u16 = 1 << 6;

static PFNDB_PTR: AtomicPtr<PageFrame> = AtomicPtr::new(core::ptr::null_mut());
static PFNDB_LEN: AtomicUsize = AtomicUsize::new(0);

static BUDDY_FREE: AtomicUsize = AtomicUsize::new(0);
pub fn buddy_free_load() -> usize { BUDDY_FREE.load(Ordering::Relaxed) }

#[repr(C)]
struct FreeBlock {
    prev: usize,
    next: usize,
}

pub struct PageFrame {
    pub flags: AtomicU16,
    pub buddy_order: AtomicU16,
}

pub struct Allocator {
    freelist: [usize; ORDER_MAX + 1],
    pub managed_frames: usize,
    pub buddy_free_frames: usize,
    pub pfndb: &'static [PageFrame],
    pub pfndb_phys_addr: usize,
}

impl Allocator {
    pub const fn new() -> Self {
        Self { freelist: [0; ORDER_MAX + 1], managed_frames: 0, buddy_free_frames: 0, pfndb: &[], pfndb_phys_addr: 0 }
    }

    pub fn init(&mut self) {
        let mut top: usize = 0;
        let mut largest: Option<(usize, usize)> = None;
        for_each_memory_region(|r| {
            if matches!(r.kind, BootMemoryKind::Usable | BootMemoryKind::BootloaderReclaimable | BootMemoryKind::ExecutableAndModules) {
                top = top.max((r.base + r.length) as usize);
            }
            if r.kind == BootMemoryKind::Usable {
                if let Some((s, e)) = page_span(&r) {
                    if largest.is_none_or(|(ls, le)| e - s > le - ls) {
                        largest = Some((s, e));
                    }
                }
            }
        });

        let total_pages = top.div_ceil(PAGE_SIZE_4K);
        let pfndb_bytes = (total_pages * size_of::<PageFrame>()).next_multiple_of(PAGE_SIZE_4K);
        let (ls, le) = largest.expect("no usable memory");
        assert!(le - ls >= pfndb_bytes, "no region fits the page frame db");
        let pfndb_phys = le - pfndb_bytes;

        let pfndb = unsafe { from_raw_parts_mut((pfndb_phys + *DIRECT_MAP_OFFSET) as *mut PageFrame, total_pages) };
        self.pfndb_phys_addr = pfndb_phys;
        for frame in pfndb.iter_mut() {
            frame.flags = AtomicU16::new(PF_KERNEL);
            frame.buddy_order = AtomicU16::new(0);
        }

        let shared: &'static [PageFrame] = pfndb;
        self.pfndb = shared;
        PFNDB_LEN.store(shared.len(), Ordering::Relaxed);
        PFNDB_PTR.store(shared.as_ptr() as *mut PageFrame, Ordering::Release);
        self.freelist = [0; ORDER_MAX + 1];

        for_each_memory_region(|r| {
            if r.kind != BootMemoryKind::Usable {
                return;
            }
            let Some((s, e)) = page_span(&r) else { return };
            self.free_range(s, if e == le { pfndb_phys } else { e });
        });
        self.managed_frames = self.buddy_free_frames;
    }

    pub fn alloc(&mut self, size: PageSize) -> Option<usize> {
        let order = match size {
            PageSize::Size2M => 9,
            PageSize::Size4K => 0,
            PageSize::Size1G => unimplemented!(),
        };
        self.alloc_order(order)
    }

    pub fn alloc_order(&mut self, mut order: usize) -> Option<usize> {
        if order > ORDER_MAX {
            return None;
        }
        let target_order = order;
        let block_addr = {
            loop {
                let list_addr = self.freelist[order];

                if list_addr == 0 {
                    order += 1;
                    if order > ORDER_MAX { return None } else { continue }
                }

                let list_ptr = (list_addr + *DIRECT_MAP_OFFSET) as *mut FreeBlock;
                let block = unsafe { &mut *list_ptr };

                if block.next != 0 {
                    let next_block = unsafe {
                        let blk = (block.next + *DIRECT_MAP_OFFSET) as *mut FreeBlock;
                        &mut *blk
                    };
                    next_block.prev = 0;
                }

                self.freelist[order] = block.next;

                break list_addr;
            }
        };

        let block_pfn = block_addr / PAGE_SIZE_4K;
        let flags = self.pfndb[block_pfn].flags.load(Ordering::Acquire);
        let new_flags = flags & !(PF_FREE | PF_BUDDY_HEAD);
        self.pfndb[block_pfn].flags.store(new_flags, Ordering::Release);

        self.split_block(block_addr, order, target_order);

        self.pfndb[block_pfn].flags.store(PF_KERNEL, Ordering::Relaxed);

        self.buddy_free_frames -= 1 << target_order;

        BUDDY_FREE.store(self.buddy_free_frames, Ordering::Relaxed);
        Some(block_addr)
    }

    pub fn alloc_split(&mut self, order: usize) -> Option<usize> {
        let block = self.alloc_order(order)?;
        let first = block / PAGE_SIZE_4K;
        for pfn in first..first + (1 << order) {
            self.pfndb[pfn].flags.store(PF_KERNEL, Ordering::Relaxed);
        }
        Some(block)
    }

    fn split_block(&mut self, addr: usize, mut order: usize, target_order: usize) {
        while order > target_order {
            order -= 1;

            let buddy_addr = addr + (PAGE_SIZE_4K << order);
            let buddy_ptr = (buddy_addr + *DIRECT_MAP_OFFSET) as *mut FreeBlock;

            let order_head_addr = self.freelist[order];
            if order_head_addr != 0 {
                let order_head_ptr = unsafe {
                    let blk = (self.freelist[order] + *DIRECT_MAP_OFFSET) as *mut FreeBlock;
                    &mut *blk
                };
                order_head_ptr.prev = buddy_addr;
            }

            self.freelist[order] = buddy_addr;

            unsafe {
                *buddy_ptr = FreeBlock { prev: 0, next: order_head_addr };
            }

            // pfndb shit
            let buddy_pfn = buddy_addr / PAGE_SIZE_4K;
            self.pfndb[buddy_pfn].flags.store(PF_FREE | PF_BUDDY_HEAD, Ordering::Relaxed);
            self.pfndb[buddy_pfn].buddy_order.store(order as u16, Ordering::Relaxed);
        }
    }

    pub fn free(&mut self, block_addr: usize, size: PageSize) {
        let order = match size {
            PageSize::Size2M => 9,
            PageSize::Size4K => 0,
            PageSize::Size1G => unimplemented!(),
        };
        self.free_order(block_addr, order);
    }

    pub fn free_order(&mut self, mut block_addr: usize, mut order: usize) {
        let freed_frames = 1usize << order;
        let buddy_pfn = block_addr / PAGE_SIZE_4K;
        let flags = self.pfndb[buddy_pfn].flags.load(Ordering::Acquire);
        if flags & (PF_FREE | PF_CACHED) != 0 {
            panic!("PMM DOUBLE-FREE DETECTED AT ADDR: {:#X}", block_addr);
        }
        while order < ORDER_MAX {
            let block_size = PAGE_SIZE_4K << order;
            let buddy_addr = block_addr ^ block_size;
            let buddy_pfn = buddy_addr / PAGE_SIZE_4K;
            if buddy_pfn >= self.pfndb.len() {
                break;
            };
            let flags = self.pfndb[buddy_pfn].flags.load(Ordering::Acquire);
            let buddy_order = self.pfndb[buddy_pfn].buddy_order.load(Ordering::Relaxed);
            let is_free_and_head = (flags & (PF_FREE | PF_BUDDY_HEAD)) == (PF_FREE | PF_BUDDY_HEAD);
            let order_match = order as u16 == buddy_order;
            if is_free_and_head && order_match {
                self.pfndb[buddy_pfn].flags.fetch_and(!PF_BUDDY_HEAD, Ordering::Release);
                block_addr = self.merge_block(block_addr, buddy_addr, order);
                order += 1;
            } else {
                break;
            }
        }

        let final_pfn = block_addr / PAGE_SIZE_4K;
        self.pfndb[final_pfn].flags.store(PF_FREE | PF_BUDDY_HEAD, Ordering::Relaxed);
        self.pfndb[final_pfn].buddy_order.store(order as u16, Ordering::Relaxed);

        let new_block_ptr = (block_addr + *DIRECT_MAP_OFFSET) as *mut FreeBlock;
        unsafe {
            let old_head = self.freelist[order];
            *new_block_ptr = FreeBlock { prev: 0, next: self.freelist[order] };

            if old_head != 0 {
                let old_head_ptr = (old_head + *DIRECT_MAP_OFFSET) as *mut FreeBlock;
                (*old_head_ptr).prev = block_addr;
            }
        }
        self.freelist[order] = block_addr;
        self.buddy_free_frames += freed_frames;
        BUDDY_FREE.store(self.buddy_free_frames, Ordering::Relaxed);
    }

    pub fn free_range(&mut self, start: usize, end: usize) {
        let (mut pfn, end) = (start / PAGE_SIZE_4K, end / PAGE_SIZE_4K);
        while pfn < end {
            let mut order = (pfn.trailing_zeros() as usize).min(ORDER_MAX);
            while (1 << order) > end - pfn {
                order -= 1
            }
            self.free_order(pfn * PAGE_SIZE_4K, order);
            pfn += 1 << order;
        }
    }

    fn merge_block(&mut self, block_addr: usize, buddy_addr: usize, order: usize) -> usize {
        let buddy_ptr = (buddy_addr + *DIRECT_MAP_OFFSET) as *mut FreeBlock;
        unsafe {
            let prev = (*buddy_ptr).prev;
            let next = (*buddy_ptr).next;

            if prev != 0 {
                let prev_ptr = (prev + *DIRECT_MAP_OFFSET) as *mut FreeBlock;
                (*prev_ptr).next = next;
            } else {
                self.freelist[order] = next;
            }

            if next != 0 {
                let next_ptr = (next + *DIRECT_MAP_OFFSET) as *mut FreeBlock;
                (*next_ptr).prev = prev;
            }

            (*buddy_ptr).prev = 0;
            (*buddy_ptr).next = 0;
        }

        // return left addr
        if block_addr < buddy_addr { block_addr } else { buddy_addr }
    }
}

pub fn frame_meta(addr: usize) -> &'static PageFrame {
    let pfn = addr / PAGE_SIZE_4K;
    let base = PFNDB_PTR.load(Ordering::Acquire);
    let len = PFNDB_LEN.load(Ordering::Relaxed);
    assert!(!base.is_null() && pfn < len, "frame_meta: bad address {:#X}", addr);
    unsafe { &*base.add(pfn) }
}

const LOW_MEMORY_END: usize = 0x10_0000;

/// the whole pages of a region ignoring the first mb
pub fn page_span(region: &BootMemoryRegion) -> Option<(usize, usize)> {
    let start = (region.base as usize).max(LOW_MEMORY_END).next_multiple_of(PAGE_SIZE_4K);
    let end = (region.base + region.length) as usize & !(PAGE_SIZE_4K - 1);
    (start < end).then_some((start, end))
}
