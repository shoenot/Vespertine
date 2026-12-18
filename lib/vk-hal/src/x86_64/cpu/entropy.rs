use core::arch::asm;
use core::hint::spin_loop;

use crate::x86_64::cpu::cpuid::{
    has_rdrand,
    has_rdseed,
};

const RDRAND_ATTEMPTS: usize = 10;
const RDSEED_ATTEMPTS: usize = 100;

#[inline]
fn valid_random(value: u64) -> bool { !matches!(value, 0x0000_0000_0000_0000 | 0xFFFF_FFFF_FFFF_FFFF) }

pub fn rdrand() -> Option<u64> {
    if !has_rdrand() {
        return None;
    };
    for _ in 0..RDRAND_ATTEMPTS {
        let value: u64;
        let success: u8;
        unsafe {
            asm!(
                "rdrand {value}",
                "setc {success}",
                value = out(reg) value,
                success = out(reg_byte) success,
                options(nomem, nostack),
            );
        }
        if success != 0 && valid_random(value) {
            return Some(value);
        }
        spin_loop();
    }
    None
}

pub fn rdseed() -> Option<u64> {
    if !has_rdseed() {
        return None;
    };
    for _ in 0..RDSEED_ATTEMPTS {
        let value: u64;
        let success: u8;
        unsafe {
            asm!(
                "rdseed {value}",
                "setc {success}",
                value = out(reg) value,
                success = out(reg_byte) success,
                options(nomem, nostack),
            );
        }
        if success != 0 && valid_random(value) {
            return Some(value);
        }
        spin_loop();
    }
    None
}
