#![no_std]
#![no_main]
pub mod memory;
pub mod mutex;
pub mod once;
pub mod rwlock;
pub mod sink;
pub mod source;
pub mod thread;

use core::alloc::{
    GlobalAlloc,
    Layout,
};
use core::panic::PanicInfo;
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
    sys_terminate,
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

#[global_allocator]
pub static ALLOCATOR: GlobalUserAlloc = GlobalUserAlloc { inner: Mutex::new(None) };

pub static mut MAIN_MEM_POOL: HandleID = HandleID(0);

pub fn init_heap() {
    let pkg = get_init_pkg();
    if pkg.is_null() {
        panic!("Missing process init package")
    };
    let pool = unsafe { (*pkg).memory_pool_handle };

    unsafe {
        MAIN_MEM_POOL = pool;
    }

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

pub fn get_init_pkg() -> *const ProcessInitPackage { unsafe { INITIAL_PACKAGE } }

#[unsafe(naked)]
#[unsafe(no_mangle)]
pub unsafe extern "sysv64" fn _start() -> ! {
    core::arch::naked_asm!(
        "xor ebp, ebp",
        "and rsp, -16",
        "call {start}",
        "ud2",
        start = sym start,
    )
}

extern "sysv64" fn start(initpkg_ptr: *const ProcessInitPackage) -> ! {
    unsafe { INITIAL_PACKAGE = initpkg_ptr };
    init_heap();
    unsafe { main(initpkg_ptr) };
    sys_terminate(0);
}

unsafe extern "sysv64" {
    pub fn main(pkg: *const ProcessInitPackage);
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    println!("\n[PANIC] Userland panic: {}", info);
    loop {}
}
