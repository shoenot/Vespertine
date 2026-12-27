use core::{alloc::Layout, ptr::null_mut};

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

use vespertine_base::Mutex;

const CHUNK_SIZE: usize = 1024 * 1024;
const RUN_CLASSES: usize = 5; // 4, 8, 16, 32 and 64 KiB
const MAX_RUN: usize = PAGE_SIZE_4K << (RUN_CLASSES - 1);

struct FreeRun {
    next: *mut FreeRun,
}

struct Runs {
    free: [*mut FreeRun; RUN_CLASSES],
    // the unused tail of the current chunk
    next: usize,
    end: usize,
}

unsafe impl Send for Runs {}

pub(crate) struct UserPageProvider {
    self_handle: HandleID,
    mem_pool_handle: HandleID,
    runs: Mutex<Runs>,
}


impl UserPageProvider {
    pub(crate) const fn new(self_handle: HandleID, mem_pool_handle: HandleID) -> Self {
        let runs = Runs { free: [null_mut(); RUN_CLASSES], next: 0, end: 0 };
        Self { self_handle, mem_pool_handle, runs: Mutex::new(runs) }
    }

    fn backing_size(layout: Layout) -> Option<usize> {
        let size = if layout.align() > PAGE_SIZE_4K {
            layout.size().checked_add(layout.align())?
        } else {
            layout.size()
        };
        let size = size.checked_next_multiple_of(PAGE_SIZE_4K)?;
        (size <= isize::MAX as usize).then_some(size)
    }

    fn run_class(layout: Layout) -> Option<usize> {
        if layout.align() > PAGE_SIZE_4K || layout.size() > MAX_RUN {
            return None;
        }
        Some(layout.size().div_ceil(PAGE_SIZE_4K).next_power_of_two().ilog2() as usize)
    }

    fn allocate_run(&self, class: usize) -> *mut u8 {
        let size = PAGE_SIZE_4K << class;
        let mut runs = self.runs.lock();

        let head = runs.free[class];
        if !head.is_null() {
            runs.free[class] = unsafe { (*head).next };
            return head.cast();
        }

        if runs.end - runs.next < size {
            let chunk = self.map_pages(CHUNK_SIZE);
            if chunk.is_null() {
                return null_mut();
            }
            runs.next = chunk as usize;
            runs.end = runs.next + CHUNK_SIZE;
        }

        let run = runs.next;
        runs.next += size;
        run as *mut u8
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
        if let Some(class) = Self::run_class(layout) {
            return self.allocate_run(class);
        }
        let Some(size) = Self::backing_size(layout) else { return null_mut() };
        let base = self.map_pages(size);
        if base.is_null() || layout.align() <= PAGE_SIZE_4K {
            return base;
        }
        let offset = layout.align() - (base.addr() % layout.align());
        unsafe {
            let aligned = base.add(offset);
            aligned.cast::<*mut u8>().sub(1).write(base);
            aligned
        }
    }

    unsafe fn free_pages(&self, ptr: *mut u8, layout: Layout) {
        if let Some(class) = Self::run_class(layout) {
            let run = ptr.cast::<FreeRun>();
            let mut runs = self.runs.lock();
            unsafe { (*run).next = runs.free[class] };
            runs.free[class] = run;
            return;
        }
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
