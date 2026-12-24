#![no_std]
#![no_main]
pub mod memory;
pub mod mutex;
pub mod once;
pub mod rwlock;
pub mod sink;
pub mod source;
pub mod thread;
#[cfg(feature = "standalone")]
mod standalone;

use core::alloc::{
    GlobalAlloc,
    Layout,
};
use core::ptr::{
    null,
    null_mut,
};
use core::sync::atomic::AtomicUsize;

use vespertine_abi::{
    HandleID,
    Invocation,
    MemPoolOp,
    ProcessInitPackage,
    VmFlags,
    VmoOp,
};
use vespertine_common::slab::SlabAllocator;
use vsys::{
    sys_close,
    sys_invoke,
};

use crate::memory::UserPageProvider;
use crate::mutex::Mutex;

pub const ARENA_SIZE: usize = 1024 * 64; // pre allocate 64kb per init heap

pub struct GlobalUserAlloc {
    inner: Mutex<Option<SlabAllocator<UserPageProvider>>>,
}

unsafe impl Send for GlobalUserAlloc {}
unsafe impl Sync for GlobalUserAlloc {}

unsafe impl GlobalAlloc for GlobalUserAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let lock = self.inner.lock();
        if let Some(ref allocator) = *lock { unsafe { allocator.alloc(layout) } } else { null_mut() }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        let lock = self.inner.lock();
        if let Some(ref allocator) = *lock {
            unsafe { allocator.dealloc(ptr, layout) };
        }
    }
}

#[cfg_attr(feature = "standalone", global_allocator)]
pub static ALLOCATOR: GlobalUserAlloc = GlobalUserAlloc { inner: Mutex::new(None) };


fn init_heap() {
    let pkg = get_init_pkg();
    if pkg.is_null() {
        panic!("Missing process init package")
    };
    let pool = unsafe { (*pkg).memory_pool_handle };

    let op = MemPoolOp::AllocateVmo { size: ARENA_SIZE };
    let vmo_id = sys_invoke(pool, &Invocation::MemPool(op)).expect("Failed to allocate initial heap VMO");

    let op = VmoOp::MapIntoProc { vaddr: 0, len: ARENA_SIZE, vm_flags: VmFlags::WRITE };
    let mapped_addr = sys_invoke(HandleID(vmo_id), &Invocation::Vmo(op)).expect("Failed to map initial heap VMO");

    let _ = sys_close(HandleID(vmo_id));

    let provider = UserPageProvider {
        mem_pool_handle: pool,
        arena_start: AtomicUsize::new(mapped_addr),
        arena_offset: AtomicUsize::new(0),
        arena_size: ARENA_SIZE,
    };
    let allocator = SlabAllocator::new(provider);

    let mut lock = ALLOCATOR.inner.lock();
    *lock = Some(allocator);
}

static mut INITIAL_PACKAGE: *const ProcessInitPackage = null();

/// SAFETY:
/// call exactly once during process startup, before any other threads are created.
/// the package must remain valid for the lifetime of the process
pub unsafe fn init(pkg: *const ProcessInitPackage) {
    unsafe { INITIAL_PACKAGE = pkg };
    init_heap();
}

pub fn get_init_pkg() -> *const ProcessInitPackage {
    unsafe { INITIAL_PACKAGE }
}
