use core::ptr::null_mut;

use vespertine_common::slab::{
    PageProvider,
    SlabAllocator,
};

use crate::memory::{
    ALLOCATOR,
    DIRECT_MAP_OFFSET,
    PageSize,
};

pub struct KernelPageProvider;

impl PageProvider for KernelPageProvider {
    fn allocate_pages(&self, size: usize) -> *mut u8 {
        // slab page reqs are normalized to 4kb
        if size <= 4096 {
            let Some(phys) = ALLOCATOR.alloc(PageSize::Size4K) else { return null_mut() };
            return (phys + *DIRECT_MAP_OFFSET) as *mut u8;
        } else {
            // large allocations go directly to the buddy
            let pages = (size + 4095) / 4096;
            let order = pages.next_power_of_two().trailing_zeros() as usize;
            if order > 11 {
                crate::klogln!(Error, "Heap", "kernel heap request of {size} bytes (order {order})");
            }
            if let Some(phys) = ALLOCATOR.alloc_order(order) {
                return (phys + *DIRECT_MAP_OFFSET) as *mut u8;
            }
        }
        null_mut()
    }

    fn free_pages(&self, ptr: *mut u8, size: usize) {
        if ptr.is_null() {
            return;
        }
        let phys = ptr as usize - *DIRECT_MAP_OFFSET;
        if size <= 4096 {
            ALLOCATOR.free(phys, PageSize::Size4K);
        } else {
            let pages = (size + 4095) / 4096;
            let order = pages.next_power_of_two().trailing_zeros() as usize;
            ALLOCATOR.free_order(phys, order);
        }
    }
}

pub type KernelAllocator = SlabAllocator<KernelPageProvider>;
