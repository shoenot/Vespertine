use std::ptr;
use std::sync::atomic::{
    Ordering,
    compiler_fence,
};

use vespertine_abi::DmaDirection;
use vstd::device::{
    Device,
    DmaMapping,
};
use vstd::vmo::{
    MappedVmo,
    Vmo,
};
use vstd::{
    Error,
    StdResult,
    env,
};

const PAGE: usize = 4096;

pub unsafe trait DmaValue: Copy {}

unsafe impl DmaValue for u8 {}
unsafe impl DmaValue for u16 {}
unsafe impl DmaValue for u32 {}
unsafe impl DmaValue for u64 {}

pub struct DmaRegion {
    mapping: DmaMapping,
    cpu: MappedVmo,
    len: usize,
}

impl DmaRegion {
    pub fn contiguous(device: &Device, size: usize, direction: DmaDirection) -> StdResult<Self> {
        Self::create(device, size, true, direction)
    }

    pub fn scattered(device: &Device, size: usize, direction: DmaDirection) -> StdResult<Self> {
        Self::create(device, size, false, direction)
    }

    fn create(device: &Device, size: usize, contiguous: bool, direction: DmaDirection) -> StdResult<Self> {
        let len = size
            .checked_next_multiple_of(PAGE)
            .filter(|&len| len != 0)
            .ok_or_else(|| Error::invalid_argument(format!("bad DMA region size {size}")))?;

        let pool = env::memory_pool();
        let vmo = if contiguous { Vmo::allocate_contiguous(pool, len)? } else { Vmo::allocate(pool, len)? };
        let cpu = vmo.map(env::self_handle(), true)?;
        let mapping = device.map_dma(&vmo, 0, len, direction)?;
        if contiguous && mapping.segments().len() != 1 {
            return Err(Error::io(format!("contiguous VMO came back in {} segments", mapping.segments().len())));
        }
        Ok(Self { mapping, cpu, len })
    }

    pub fn len(&self) -> usize { self.len }

    pub fn as_ptr(&self) -> *mut u8 { self.cpu.as_ptr() }

    pub fn device_addr(&self, offset: usize, len: usize) -> Option<u64> {
        let end = offset.checked_add(len).filter(|&end| len != 0 && end <= self.len)?;
        let mut base = 0;
        for segment in self.mapping.segments() {
            let segment_end = base + segment.len as usize;
            if offset < segment_end {
                return (end <= segment_end).then(|| segment.address + (offset - base) as u64);
            }
            base = segment_end;
        }
        None
    }

    fn ptr<T>(&self, offset: usize, len: usize) -> *mut T {
        assert!(
            offset % align_of::<T>() == 0 && offset.checked_add(len).is_some_and(|end| end <= self.len),
            "DMA access at {offset:#x} (+{len}) outside a {:#x}-byte region",
            self.len
        );
        unsafe { self.cpu.as_ptr().add(offset).cast() }
    }

    pub fn read<T: DmaValue>(&self, offset: usize) -> T {
        let value = unsafe { self.ptr::<T>(offset, size_of::<T>()).read_volatile() };
        compiler_fence(Ordering::SeqCst);
        value
    }

    pub fn write<T: DmaValue>(&self, offset: usize, value: T) { unsafe { self.ptr::<T>(offset, size_of::<T>()).write_volatile(value) } }

    pub fn copy_in(&self, offset: usize, bytes: &[u8]) {
        unsafe { ptr::copy_nonoverlapping(bytes.as_ptr(), self.ptr::<u8>(offset, bytes.len()), bytes.len()) }
    }

    pub fn copy_out(&self, offset: usize, bytes: &mut [u8]) {
        unsafe { ptr::copy_nonoverlapping(self.ptr::<u8>(offset, bytes.len()), bytes.as_mut_ptr(), bytes.len()) }
    }
}
