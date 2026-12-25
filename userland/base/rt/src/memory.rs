use core::{alloc::Layout, ptr::null_mut};
use core::sync::atomic::{AtomicUsize, Ordering};

use vespertine_abi::{
    HandleID,
    Invocation,
    MemPoolOp,
    ProcOp,
    VmFlags,
    VmoOp,
};
use vespertine_common::slab::{PAGE_SIZE_4K, PageProvider};
use vsys::{
    SysError,
    sys_close,
    sys_invoke,
};

pub(crate) struct UserPageProvider {
    pub(crate) self_handle: HandleID,
    pub(crate) mem_pool_handle: HandleID,
    pub(crate) arena_start: usize,
    pub(crate) arena_offset: AtomicUsize,
    pub(crate) arena_size: usize,
}


impl UserPageProvider {
    fn backing_size(layout: Layout) -> Option<usize> {
        let size = if layout.align() > PAGE_SIZE_4K {
            layout.size().checked_add(layout.align())?
        } else {
            layout.size()
        };
        let size = size.checked_next_multiple_of(PAGE_SIZE_4K)?;
        (size <= isize::MAX as usize).then_some(size)
    }

    fn allocate_arena(&self, size: usize) -> Option<*mut u8> {
        let offset = self.arena_offset.try_update(
            Ordering::Relaxed,
            Ordering::Relaxed,
            |offset| {
                offset.checked_add(size)
                    .filter(|end| *end <= self.arena_size)
            },
        ).ok()?;

        Some((self.arena_start + offset) as *mut u8)
    }

    fn map_pages(&self, size: usize) -> *mut u8 {
        loop {
            let op = Invocation::MemPool(MemPoolOp::AllocateVmo { size });
            match sys_invoke(self.mem_pool_handle, &op) {
                Ok(id) => {
                    let handle = HandleID(id);
                    let op = Invocation::Vmo(VmoOp::MapIntoProc {
                        vaddr: 0,
                        len: size,
                        vm_flags: VmFlags::WRITE,
                    });
                    let result = sys_invoke(handle, &op);
                    let _ = sys_close(handle);
                    return result.unwrap_or(0) as *mut u8;
                },
                Err(SysError::PoolExhausted) => {
                    let op = Invocation::MemPool(MemPoolOp::RequestExpansion { additional_bytes: size });
                    if sys_invoke(self.mem_pool_handle, &op).is_err() { return null_mut() };
                },
                Err(_) => return null_mut(),
            }
        }
    }
}

unsafe impl PageProvider for UserPageProvider {
    fn allocate_pages(&self, layout: Layout) -> *mut u8 {
        let Some(size) = Self::backing_size(layout) else { return null_mut() };
        if layout.align() <= PAGE_SIZE_4K {
            if let Some(ptr) = self.allocate_arena(size) { return ptr };
            return self.map_pages(size);
        }
        let base = self.map_pages(size);
        if base.is_null() { return null_mut() };
        let offset = layout.align() - (base.addr() % layout.align());
        unsafe {
            let aligned = base.add(offset);
            aligned.cast::<*mut u8>().sub(1).write(base);
            aligned
        }
    }

    unsafe fn free_pages(&self, ptr: *mut u8, layout: Layout) {
        if ptr.addr().wrapping_sub(self.arena_start) < self.arena_size { return };
        let Some(size) = Self::backing_size(layout) else { return };
        let base = if layout.align() > PAGE_SIZE_4K {
            unsafe { ptr.cast::<*mut u8>().sub(1).read() }
        } else {
            ptr
        };
        let op = Invocation::Proc(ProcOp::Unmap { vaddr: base as usize, len: size });
        if sys_invoke(self.self_handle, &op).is_err() {
            let abort = Invocation::Proc(ProcOp::Abort { code: 1 });
            let _ = sys_invoke(self.self_handle, &abort);
            vsys::sys_terminate(1);
        }
    }
}
