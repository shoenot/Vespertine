use core::alloc::{
    GlobalAlloc,
    Layout,
};
use core::ptr::null_mut;

use crate::lock::{Lock, RawLock, RawTicketLock};

/// SAFETY: Successful allocations must:
/// - provide at least layout.size() writable bytes 
/// - satisfy layout.align() and be page-aligned
/// - remain valid until freed thru free_pages()
/// - be disjoint from all other live allocs
///
/// alloc failure must return a null pointer
pub unsafe trait PageProvider {
    fn allocate_pages(&self, layout: Layout) -> *mut u8;
    /// ptr must be a live alloc returned by this provider with the same layout
    unsafe fn free_pages(&self, ptr: *mut u8, layout: Layout);
}

const CACHE_SIZES: [usize; 10] = [8, 16, 32, 64, 128, 256, 512, 1024, 2048, 4096];

pub const PAGE_SIZE_4K: usize = 4096;

#[repr(C)]
struct FreeBlock {
    next: *mut FreeBlock,
}

pub struct SlabAllocator<P: PageProvider, R: RawLock = RawTicketLock> {
    caches: [Lock<R, MemCache>; CACHE_SIZES.len()],
    provider: P,
}

fn cache_index(layout: Layout) -> Option<usize> {
    let size = layout.size().max(layout.align());
    if size > PAGE_SIZE_4K { return None };
    Some(size.next_power_of_two().ilog2().saturating_sub(3) as usize)
}

unsafe impl<P: PageProvider + Send, R: RawLock + Send> Send for SlabAllocator<P, R> {}
unsafe impl<P: PageProvider + Sync, R: RawLock + Sync> Sync for SlabAllocator<P, R> {}

impl<P: PageProvider, R: RawLock> SlabAllocator<P, R> {
    pub const fn new(provider: P) -> Self {
        Self { caches: [const { Lock::new(MemCache { freelist_head: None }) }; CACHE_SIZES.len()], provider }
    }
}

unsafe impl<P: PageProvider, R: RawLock> GlobalAlloc for SlabAllocator<P, R> {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        match cache_index(layout) {
            Some(idx) => {
                let mut cache = self.caches[idx].lock();
                unsafe { cache.allocate(&self.provider, CACHE_SIZES[idx]) }
            },
            None => self.provider.allocate_pages(layout),
        }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        match cache_index(layout) {
            Some(idx) => {
                let mut cache = self.caches[idx].lock();
                unsafe { cache.deallocate(ptr) };
            }
            None => unsafe {
                self.provider.free_pages(ptr, layout);
            },
        }
    }
}

pub struct MemCache {
    freelist_head: Option<*mut FreeBlock>,
}

impl MemCache {
    unsafe fn allocate<P: PageProvider>(&mut self, provider: &P, object_size: usize) -> *mut u8 {
        if let Some(block) = self.freelist_head {
            if !block.is_null() {
                self.freelist_head = unsafe {
                    let next = (*block).next;
                    if next.is_null() { None } else { Some(next) }
                };
                return block as *mut u8;
            }
        }

        unsafe { self.refill(provider, object_size) }
    }

    unsafe fn refill<P: PageProvider>(&mut self, provider: &P, object_size: usize) -> *mut u8 {
        let page = provider.allocate_pages(Layout::from_size_align(PAGE_SIZE_4K, PAGE_SIZE_4K).unwrap());
        if page.is_null() {
            return null_mut();
        };

        let virt_page_start = page as usize;
        let num_objects = PAGE_SIZE_4K / object_size;

        for i in 1..num_objects {
            let current_ptr = (virt_page_start + (object_size * i)) as *mut FreeBlock;
            let next_ptr =
                if i == num_objects - 1 { null_mut() } else { (virt_page_start + ((i + 1) * object_size)) as *mut FreeBlock };

            unsafe {
                (*current_ptr).next = next_ptr;
            }
        }

        if num_objects > 1 {
            self.freelist_head = Some((virt_page_start + object_size) as *mut FreeBlock);
        } else {
            self.freelist_head = None;
        }

        virt_page_start as *mut u8
    }

    unsafe fn deallocate(&mut self, ptr: *mut u8) {
        unsafe {
            let new_node = ptr as *mut FreeBlock;
            (*new_node).next = self.freelist_head.unwrap_or(null_mut());
            self.freelist_head = Some(new_node);
        }
    }
}
