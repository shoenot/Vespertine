#![no_std]

mod chacha20;
pub use chacha20::ChaCha20;

mod blake2s;
use core::ptr;
use core::sync::atomic::{
    Ordering,
    compiler_fence,
};

pub use blake2s::*;

#[inline(never)]
pub fn secure_zero<T: Copy + Default>(data: &mut [T]) {
    for item in data {
        unsafe { ptr::write_volatile(item, T::default()) };
    }
    compiler_fence(Ordering::SeqCst);
}

// get a random number below the bound
pub fn below(bound: u64, mut next: impl FnMut() -> u64) -> u64 {
    assert!(bound != 0);
    let mut m = (next() as u128) * (bound as u128);
    if (m as u64) < bound {
        let threshold = bound.wrapping_neg() % bound;
        while (m as u64) < threshold {
            m = (next() as u128) * (bound as u128);
        }
    }
    (m >> 64) as u64
}
