use alloc::format;
use core::marker::PhantomData;
use core::ops::{
    BitAnd,
    BitOr,
    BitXor,
    Not,
};
use core::sync::atomic::{
    Ordering,
    compiler_fence,
};

use vasync::Handle;
use vespertine_abi::DeviceCache;
use vstd::device::Device;
use vstd::time::{
    Time,
    get_monotonic_time,
};
use vstd::vmo::MappedVmo;
use vstd::{
    Error,
    StdResult,
};

pub trait RegValue: Copy + Not<Output = Self> + BitOr<Output = Self> + BitAnd<Output = Self> + BitXor<Output = Self> {}

impl RegValue for u8 {}
impl RegValue for u16 {}
impl RegValue for u32 {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reg<T: RegValue> {
    offset: usize,
    _width: PhantomData<T>,
}

impl<T: RegValue> Reg<T> {
    pub const fn new(offset: usize) -> Self { Self { offset, _width: PhantomData } }

    pub const fn offset(self) -> usize { self.offset }

    /// stride is the number of bytes between indexed elements
    pub const fn at(self, index: usize, stride: usize) -> Self {
        Self::new(self.offset.checked_add(index.checked_mul(stride).expect("integer overflow")).expect("integer overflow"))
    }
}

pub struct Mmio {
    region: MappedVmo,
}

impl Mmio {
    pub fn new(device: &Device, bar: u32, cache: DeviceCache) -> StdResult<Self> { Ok(Self { region: device.map_resource(bar, cache)? }) }

    pub fn len(&self) -> usize { self.region.len() }

    fn ptr<T: RegValue>(&self, reg: Reg<T>) -> *mut T {
        let size = size_of::<T>();
        assert!(
            reg.offset % size == 0 && reg.offset + size <= self.region.len(),
            "register {:#x} ({size} bytes) outside a {:#x}-byte BAR",
            reg.offset,
            self.region.len()
        );
        unsafe { self.region.as_ptr().add(reg.offset).cast() }
    }

    pub fn read<T: RegValue>(&self, reg: Reg<T>) -> T {
        let value = unsafe { self.ptr(reg).read_volatile() };
        compiler_fence(Ordering::SeqCst);
        value
    }

    pub fn write<T: RegValue>(&self, reg: Reg<T>, value: T) {
        compiler_fence(Ordering::SeqCst);
        unsafe { self.ptr(reg).write_volatile(value) }
    }

    pub fn modify<T: RegValue>(&self, reg: Reg<T>, f: impl FnOnce(T) -> T) { self.write(reg, f(self.read(reg))) }

    /// re-reads 'reg' until 'done' accepts it, sleeping 'interval_ns' between reads
    pub async fn poll<T: RegValue>(
        &self,
        handle: &Handle,
        reg: Reg<T>,
        interval_ns: usize,
        timeout_ns: usize,
        done: impl Fn(T) -> bool,
    ) -> StdResult<T> {
        let deadline = get_monotonic_time()?.saturating_add(timeout_ns);
        loop {
            let value = self.read(reg);
            if done(value) {
                return Ok(value);
            };
            if get_monotonic_time()? >= deadline {
                return Err(Error::io(format!("register {:#x} timed out", reg.offset)));
            }
            handle.sleep(interval_ns as u64).await?;
        }
    }

    pub fn set_bits<T: RegValue>(&self, reg: Reg<T>, set: T) { self.modify(reg, |old| old | set); }

    pub fn clear_bits<T: RegValue>(&self, reg: Reg<T>, clear: T) { self.modify(reg, |old| old & !clear); }
}
