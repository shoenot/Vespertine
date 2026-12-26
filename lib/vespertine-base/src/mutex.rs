use core::cell::UnsafeCell;
use core::marker::PhantomData;
use core::ops::{
    Deref,
    DerefMut,
};
use core::sync::atomic::{
    AtomicU32,
    Ordering,
};

use vespertine_common::lock::RawLock;
use vsys::{
    sys_futex_wait,
    sys_futex_wake,
};

// 0 - unlocked
// 1 - locked (no waiters)
// 2 - locked (with waiters)
pub struct RawMutex(AtomicU32);

pub struct Mutex<T> {
    raw: RawMutex,
    data: UnsafeCell<T>,
}

impl RawMutex {
    fn try_lock(&self) -> bool { self.0.compare_exchange(0, 1, Ordering::Acquire, Ordering::Relaxed).is_ok() }
}

impl RawLock for RawMutex {
    const INIT: Self = Self(AtomicU32::new(0));

    fn lock(&self) {
        if self.try_lock() {
            return;
        }
        while self.0.swap(2, Ordering::Acquire) != 0 {
            sys_futex_wait(self.0.as_ptr() as usize, 2, vsys::NO_DEADLINE).expect("futex wait failed");
        }
    }

    fn unlock(&self) {
        if self.0.swap(0, Ordering::Release) == 2 {
            sys_futex_wake(self.0.as_ptr() as usize, 1).expect("futex wake failed");
        }
    }

    unsafe fn force_unlock(&self) { self.unlock() }
}

unsafe impl<T: Send> Send for Mutex<T> {}
unsafe impl<T: Send> Sync for Mutex<T> {}

pub struct MutexGuard<'a, T> {
    lock: &'a Mutex<T>,
    _not_send: PhantomData<*mut ()>,
}

unsafe impl<T: Sync> Sync for MutexGuard<'_, T> {}

impl<T> Mutex<T> {
    pub const fn new(val: T) -> Self { Self { raw: RawMutex::INIT, data: UnsafeCell::new(val) } }

    pub fn lock(&self) -> MutexGuard<'_, T> {
        self.raw.lock();
        MutexGuard { lock: self, _not_send: PhantomData }
    }

    pub fn try_lock(&self) -> Option<MutexGuard<'_, T>> {
        self.raw.try_lock().then(|| MutexGuard { lock: self, _not_send: PhantomData })
    }
}

impl<T> Deref for MutexGuard<'_, T> {
    type Target = T;
    fn deref(&self) -> &T { unsafe { &*self.lock.data.get() } }
}

impl<T> DerefMut for MutexGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T { unsafe { &mut *self.lock.data.get() } }
}

impl<T> Drop for MutexGuard<'_, T> {
    fn drop(&mut self) { self.lock.raw.unlock(); }
}
