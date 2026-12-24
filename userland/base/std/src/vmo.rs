use core::ptr;
use core::sync::atomic::{
    AtomicU8,
    AtomicU16,
    AtomicU32,
    AtomicU64,
};

use vespertine_abi::{
    HandleID,
    VmFlags,
};
use vsys::{
    sys_allocate_contiguous_vmo,
    sys_allocate_vmo,
    sys_close,
    sys_create_sub_pool,
    sys_map_vmo,
    sys_munmap,
};

use crate::{
    Error,
    StdResult,
    env,
};

/// an atomic that may be referenced in place inside shared memory.
/// it must be a plain atomic integer: same size and alignment as the integer, with no locks or pointers inside.
pub unsafe trait SharedAtomic {}

unsafe impl SharedAtomic for AtomicU8 {}
unsafe impl SharedAtomic for AtomicU16 {}
unsafe impl SharedAtomic for AtomicU32 {}
unsafe impl SharedAtomic for AtomicU64 {}

#[derive(Debug)]
pub struct Vmo {
    handle: HandleID,
    size: usize,
}

#[derive(Debug)]
pub struct MemoryPool {
    handle: HandleID,
}

impl MemoryPool {
    pub fn create(limit: usize) -> StdResult<Self> { Ok(Self { handle: sys_create_sub_pool(env::memory_pool(), limit)? }) }

    pub fn from_handle(handle: HandleID) -> Self { Self { handle } }

    pub fn handle(&self) -> HandleID { self.handle }

    pub fn allocate(&self, size: usize) -> StdResult<Vmo> { Ok(Vmo::from_handle(sys_allocate_vmo(self.handle, size)?, size)) }
}

impl Drop for MemoryPool {
    fn drop(&mut self) { let _ = sys_close(self.handle); }
}

#[derive(Debug)]
pub struct MappedVmo {
    ptr: *mut u8,
    len: usize,
}

/// values copied in and out, never borrowed. atomics are the exception
/// offsets come from caller's own layout, values read are the other party's choice
#[derive(Debug)]
pub struct SharedVmo {
    mapping: MappedVmo,
    vmo: Vmo,
}

impl Vmo {
    pub fn handle(&self) -> HandleID { self.handle }

    pub fn size(&self) -> usize { self.size }

    pub fn allocate(size: usize) -> StdResult<Self> {
        let handle = sys_allocate_vmo(env::memory_pool(), size)?;
        Ok(Self { handle, size })
    }

    pub fn allocate_contiguous(size: usize) -> StdResult<Self> {
        let handle = sys_allocate_contiguous_vmo(env::memory_pool(), size)?;
        Ok(Self { handle, size })
    }

    pub fn from_handle(handle: HandleID, size: usize) -> Self { Self { handle, size } }

    pub fn map(&self, writable: bool) -> StdResult<MappedVmo> {
        let ptr = sys_map_vmo(self.handle, 0, self.size, if writable { VmFlags::WRITE } else { VmFlags::new() })?;
        Ok(MappedVmo { ptr, len: self.size })
    }
}

impl MappedVmo {
    pub fn as_ptr(&self) -> *mut u8 { self.ptr }

    pub fn len(&self) -> usize { self.len }
}

unsafe impl Send for MappedVmo {}
unsafe impl Sync for MappedVmo {}

impl SharedVmo {
    pub fn create(size: usize) -> StdResult<Self> { Self::from_vmo(Vmo::allocate(size)?) }

    pub fn from_vmo(vmo: Vmo) -> StdResult<Self> {
        let mapping = vmo.map(true)?;
        Ok(Self { mapping, vmo })
    }

    pub fn vmo(&self) -> &Vmo { &self.vmo }

    pub fn len(&self) -> usize { self.mapping.len() }

    fn ptr<T>(&self, offset: usize, len: usize) -> *mut T {
        assert!(
            offset % align_of::<T>() == 0 && offset.checked_add(len).is_some_and(|end| end <= self.len()),
            "shared access at {offset:#x} (+{len}) outside a {:#x}-byte region",
            self.len()
        );
        unsafe { self.mapping.as_ptr().add(offset).cast() }
    }

    pub fn copy_in(&self, offset: usize, bytes: &[u8]) {
        unsafe { ptr::copy_nonoverlapping(bytes.as_ptr(), self.ptr::<u8>(offset, bytes.len()), bytes.len()) }
    }

    pub fn copy_out(&self, offset: usize, bytes: &mut [u8]) {
        unsafe { ptr::copy_nonoverlapping(self.ptr::<u8>(offset, bytes.len()), bytes.as_mut_ptr(), bytes.len()) }
    }

    pub fn atomic<A: SharedAtomic>(&self, offset: usize) -> &A { unsafe { &*self.ptr::<A>(offset, size_of::<A>()) } }
}

impl Drop for Vmo {
    fn drop(&mut self) { let _ = sys_close(self.handle); }
}

impl Drop for MappedVmo {
    fn drop(&mut self) { let _ = sys_munmap(env::self_handle(), self.ptr as usize, self.len); }
}
