use core::arch::x86_64::{
    __cpuid,
    __cpuid_count,
};
use core::sync::atomic::{
    AtomicU8,
    Ordering,
};

use common::bitwise::check_bit;

// TIMER

pub fn has_invariant_tsc() -> bool {
    let highest = __cpuid(0x80000000u32);
    if highest.eax < 0x80000007u32 {
        false
    } else {
        let ret = __cpuid(0x80000007u32);
        (ret.edx & (1 << 8)) != 0
    }
}

pub fn has_tsc_deadline() -> bool {
    let leaf1 = __cpuid(0x01);
    (leaf1.ecx & (1 << 24)) != 0
}

pub fn check_tsc_frequency() -> Option<usize> {
    let fq = __cpuid(0x15);
    if (fq.eax == 0) || (fq.ebx == 0) || (fq.ecx == 0) {
        None
    } else {
        let tsc_fq = (fq.ecx as usize * fq.ebx as usize) / fq.eax as usize;
        Some(tsc_fq)
    }
}

pub fn check_apic_frequency() -> Option<usize> {
    let fq = __cpuid(0x15);
    if fq.ecx == 0 {
        None
    } else {
        let apic_fq = fq.ecx as usize / 16;
        Some(apic_fq)
    }
}

// Entropy
// 0 = unknown, 1 = no, 2 = yes
static RDRAND: AtomicU8 = AtomicU8::new(0);
static RDSEED: AtomicU8 = AtomicU8::new(0);

fn cached(slot: &AtomicU8, probe: impl FnOnce() -> bool) -> bool {
    match slot.load(Ordering::Relaxed) {
        0 => {
            let has = probe();
            slot.store(if has { 2 } else { 1 }, Ordering::Relaxed);
            has
        },
        v => v == 2,
    }
}

pub fn has_rdrand() -> bool { cached(&RDRAND, || check_bit(__cpuid(1).ecx, 30)) }
pub fn has_rdseed() -> bool { cached(&RDSEED, || check_bit(__cpuid_count(7, 0).ebx, 18)) }

// FPU/AVX

/// EAX: Valid bits for XCR0
/// EBX: Required buffer size based on XCR0 enabled bits
/// ECX: Max possible size if everything enabled
pub fn get_xsave_details() -> (usize, usize, usize) {
    let size = __cpuid_count(0xD, 0);
    (size.eax as usize, size.ebx as usize, size.ecx as usize)
}

pub fn check_xsave_support() -> bool {
    let leaf1 = __cpuid(1);
    check_bit(leaf1.ecx, 26)
}

pub fn cpu_brand_bytes() -> Option<[u8; 48]> {
    const FIRST_BRAND_LEAF: u32 = 0x8000_0002;
    const LAST_BRAND_LEAF: u32 = 0x8000_0004;

    if __cpuid(0x8000_0000).eax < LAST_BRAND_LEAF {
        return None;
    }

    let mut brand = [0u8; 48];

    for (chunk, leaf) in brand.chunks_exact_mut(16).zip(FIRST_BRAND_LEAF..=LAST_BRAND_LEAF) {
        let result = __cpuid(leaf);
        chunk[0..4].copy_from_slice(&result.eax.to_le_bytes());
        chunk[4..8].copy_from_slice(&result.ebx.to_le_bytes());
        chunk[8..12].copy_from_slice(&result.ecx.to_le_bytes());
        chunk[12..16].copy_from_slice(&result.edx.to_le_bytes());
    }

    Some(brand)
}
