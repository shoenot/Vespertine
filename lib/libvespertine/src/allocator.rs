use core::alloc::{
    GlobalAlloc,
    Layout,
};
use core::ffi::c_void;
use core::mem::{
    align_of,
    size_of,
};
use core::ptr::null_mut;

// adapting malloc/free provided by mlibc to rust
unsafe extern "C" {
    fn malloc(size: usize) -> *mut c_void;
    fn free(pointer: *mut c_void);
}

struct MlibcAllocator;

#[global_allocator]
static ALLOCATOR: MlibcAllocator = MlibcAllocator;

unsafe impl GlobalAlloc for MlibcAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let header = size_of::<*mut u8>();
        let alignment = layout.align().max(align_of::<*mut u8>());
        let overhead = header + alignment - 1;
        let Some(size) = layout.size().checked_add(overhead) else {
            return null_mut();
        };
        if size > isize::MAX as usize {
            return null_mut();
        };

        let base = unsafe { malloc(size) }.cast::<u8>();
        if base.is_null() {
            return null_mut();
        }

        // reserve room for the original malloc pointer
        let start = unsafe { base.add(header) };
        let padding = (start as usize).wrapping_neg() & (alignment - 1);
        let aligned = unsafe { start.add(padding) };

        unsafe { aligned.sub(header).cast::<*mut u8>().write(base) };
        aligned
    }

    unsafe fn dealloc(&self, pointer: *mut u8, _layout: Layout) {
        let header = size_of::<*mut u8>();
        let base = unsafe { pointer.sub(header).cast::<*mut u8>().read() };
        unsafe { free(base.cast()) };
    }
}
