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
    sys_create_sub_pool,
    sys_map_vmo,
    sys_munmap,
};

use crate::{
    Error,
    Handle,
};

/// an atomic that may be referenced in place inside shared memory.
/// it must be a plain atomic integer: same size and alignment as the integer, with no locks or pointers inside.
pub unsafe trait SharedAtomic {}

unsafe impl SharedAtomic for AtomicU8 {}
unsafe impl SharedAtomic for AtomicU16 {}
unsafe impl SharedAtomic for AtomicU32 {}
unsafe impl SharedAtomic for AtomicU64 {}

#[derive(Debug)]
pub struct MemoryPool(Handle);

#[derive(Debug)]
pub struct Vmo {
    handle: Handle,
    size: usize,
}

/// unmapped on drop
#[derive(Debug)]
pub struct MappedVmo {
    /// the calling process, which unmapping needs
    process: HandleID,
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

impl MemoryPool {
    /// a sub-pool of `parent`, holding at most `limit` bytes
    pub fn create(parent: HandleID, limit: usize) -> Result<Self, Error> { Ok(Self::from_handle(sys_create_sub_pool(parent, limit)?)) }

    /// takes ownership, the caller must not close `handle` afterwards
    pub fn from_handle(handle: HandleID) -> Self { Self(Handle::from_id(handle)) }

    pub fn handle(&self) -> HandleID { self.0.id() }

    pub fn allocate(&self, size: usize) -> Result<Vmo, Error> { Vmo::allocate(self.handle(), size) }
}

impl Vmo {
    pub fn allocate(pool: HandleID, size: usize) -> Result<Self, Error> { Ok(Self::from_handle(sys_allocate_vmo(pool, size)?, size)) }

    pub fn allocate_contiguous(pool: HandleID, size: usize) -> Result<Self, Error> {
        Ok(Self::from_handle(sys_allocate_contiguous_vmo(pool, size)?, size))
    }

    /// takes ownership, the caller must not close `handle` afterwards
    pub fn from_handle(handle: HandleID, size: usize) -> Self { Self { handle: Handle::from_id(handle), size } }

    pub fn handle(&self) -> HandleID { self.handle.id() }

    pub fn size(&self) -> usize { self.size }

    /// `process` is the caller's own handle, and has to outlive the mapping
    pub fn map(&self, process: HandleID, writable: bool) -> Result<MappedVmo, Error> {
        let ptr = sys_map_vmo(self.handle(), 0, self.size, if writable { VmFlags::WRITE } else { VmFlags::new() })?;
        Ok(MappedVmo { process, ptr, len: self.size })
    }
}

impl MappedVmo {
    pub fn as_ptr(&self) -> *mut u8 { self.ptr }

    pub fn len(&self) -> usize { self.len }
}

unsafe impl Send for MappedVmo {}
unsafe impl Sync for MappedVmo {}

impl Drop for MappedVmo {
    fn drop(&mut self) { let _ = sys_munmap(self.process, self.ptr as usize, self.len); }
}

impl SharedVmo {
    /// maps all of `vmo` writable. `process` is the caller's own handle
    pub fn from_vmo(vmo: Vmo, process: HandleID) -> Result<Self, Error> { Ok(Self { mapping: vmo.map(process, true)?, vmo }) }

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
