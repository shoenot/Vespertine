use vespertine_abi::{HandleID, VmFlags};
use vsys::{sys_allocate_contiguous_vmo, sys_allocate_vmo, sys_close, sys_map_vmo, sys_munmap};

use crate::{Error, StdResult, env};


#[derive(Debug)]
pub struct Vmo {
    handle: HandleID,
    size: usize,
}

#[derive(Debug)]
pub struct MappedVmo {
    ptr: *mut u8,
    len: usize,
}

impl Vmo {
    pub fn handle(&self) -> HandleID { self.handle }

    pub fn allocate(size: usize) -> StdResult<Self> {
        let handle = sys_allocate_vmo(env::memory_pool(), size)?;
        Ok(Self { handle, size })
    }

    pub fn allocate_contiguous(size: usize) -> StdResult<Self> {
        let handle = sys_allocate_contiguous_vmo(env::memory_pool(), size)?;
        Ok(Self { handle, size })
    }

    pub fn map(&self, writable: bool) -> StdResult<MappedVmo> {
        let ptr = sys_map_vmo(self.handle, 0, self.size, if writable { VmFlags::WRITE } else { VmFlags::new() })?;
        Ok(MappedVmo { ptr, len: self.size })
    }

    pub(crate) fn from_handle(handle: HandleID, size: usize) -> Self { Self { handle, size } }
}

impl MappedVmo {
    pub fn as_ptr(&self) -> *mut u8 { self.ptr }

    pub fn len(&self) -> usize { self.len }

    pub fn new(vmo_handle: HandleID, len: usize, writable: bool) -> StdResult<Self> {
        Vmo { handle: vmo_handle, size: len }.map(writable)
    }
}

unsafe impl Send for MappedVmo {}
unsafe impl Sync for MappedVmo {}

impl Drop for Vmo {
    fn drop(&mut self) {
        let _ = sys_close(self.handle);
    }
}

impl Drop for MappedVmo {
    fn drop(&mut self) {
        let _ = sys_munmap(env::self_handle(), self.ptr as usize, self.len);
    }
}
