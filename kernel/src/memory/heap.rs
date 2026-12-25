use core::{alloc::Layout, ptr::null_mut};

use vespertine_common::slab::PageProvider;

use crate::memory::{
    ALLOCATOR, DIRECT_MAP_OFFSET, PAGE_SIZE_4K, PageSize,
};

pub struct KernelPageProvider;

impl KernelPageProvider {
    fn order(layout: Layout) -> usize {
        let size = layout.size().max(layout.align());
        let pages = size.div_ceil(PAGE_SIZE_4K);
        pages.next_power_of_two().trailing_zeros() as usize
    }
}

unsafe impl PageProvider for KernelPageProvider {
    fn allocate_pages(&self, layout: Layout) -> *mut u8 {
        let order = Self::order(layout);
        let phys = if order == 0 {
            ALLOCATOR.alloc(PageSize::Size4K)
        } else {
            ALLOCATOR.alloc_order(order)
        };

        let Some(phys) = phys else { return null_mut() };
        let addr = phys + *DIRECT_MAP_OFFSET;

        if !addr.is_multiple_of(layout.align().max(PAGE_SIZE_4K)) {
            if order == 0 {
                ALLOCATOR.free(phys, PageSize::Size4K);
            } else {
                ALLOCATOR.free_order(phys, order);
            }
            return null_mut();
        }

        addr as *mut u8
    }

    unsafe fn free_pages(&self, ptr: *mut u8, layout: Layout) {
        let phys = ptr as usize - *DIRECT_MAP_OFFSET;
        let order = Self::order(layout);

        if order == 0 {
            ALLOCATOR.free(phys, PageSize::Size4K);
        } else {
            ALLOCATOR.free_order(phys, order);
        }
    }
}
