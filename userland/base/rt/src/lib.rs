#![no_std]
#![no_main]
mod memory;
pub mod mutex;
pub mod once;
pub mod rwlock;
pub mod sink;
pub mod source;
#[cfg(feature = "standalone")]
mod standalone;
pub mod thread;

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
    ProcOp,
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
use crate::once::OnceCell;

pub const ARENA_SIZE: usize = 1024 * 64; // pre allocate 64kb per init heap

pub struct GlobalUserAlloc {
    inner: OnceCell<SlabAllocator<UserPageProvider>>,
}

unsafe impl GlobalAlloc for GlobalUserAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let Some(heap) = self.inner.get() else { return null_mut() };
        unsafe { heap.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if let Some(heap) = self.inner.get() {
            unsafe { heap.dealloc(ptr, layout) };
        }
    }
}

#[cfg_attr(feature = "standalone", global_allocator)]
pub static ALLOCATOR: GlobalUserAlloc = GlobalUserAlloc { inner: OnceCell::new() };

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
        self_handle: unsafe { (*pkg).self_handle },
        mem_pool_handle: pool,
        arena_start: mapped_addr,
        arena_offset: AtomicUsize::new(0),
        arena_size: ARENA_SIZE,
    };
    ALLOCATOR.inner.get_or_init(|| SlabAllocator::new(provider));
}

static mut INITIAL_PACKAGE: *const ProcessInitPackage = null();

/// SAFETY:
/// call exactly once during process startup, before any other threads are created.
/// the package must remain valid for the lifetime of the process
pub unsafe fn init(pkg: *const ProcessInitPackage) {
    unsafe { INITIAL_PACKAGE = pkg };
    init_heap();
}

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

extern "sysv64" fn start(pkg: *const ProcessInitPackage) -> ! {
    unsafe { init(pkg) };
    #[cfg(feature = "standalone")]
    standalone::start(pkg);
    #[cfg(not(feature = "standalone"))]
    {
        unsafe extern "C" {
            fn __vespertine_std_main(argc: i32, argv: *const *const u8) -> i32;
        }
        let code = unsafe {
            let argc = i32::try_from((*pkg).argc).unwrap_or_else(|_| abort());
            __vespertine_std_main(argc, (*pkg).argv)
        };
        exit(code);
    }
}

pub fn exit(code: i32) -> ! { finish(ProcOp::Exit { code: code as u32 }) }
pub fn abort() -> ! { finish(ProcOp::Abort { code: 1 }) }
fn finish(op: ProcOp) -> ! {
    if let Some(pkg) = unsafe { get_init_pkg().as_ref() } {
        let _ = sys_invoke(pkg.self_handle, &Invocation::Proc(op));
    }
    vsys::sys_terminate(1)
}
