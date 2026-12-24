extern crate alloc;
use alloc::vec::Vec;
use core::ptr;

use crate::x86_64::platform::EcamRegion;
use crate::x86_64::platform::acpi::sdt::{
    ACPISDTHeader,
    SDTArray,
};

#[repr(C, packed)]
#[derive(Copy, Clone, Debug)]
struct McfgEntry {
    base: u64,
    segment: u16,
    start_bus: u8,
    end_bus: u8,
    _reserved: u32,
}

pub fn parse_mcfg(sdt: &SDTArray) -> Vec<EcamRegion> {
    let Some(table) = sdt.find_table(b"MCFG") else { return Vec::new() };
    let header = unsafe { ptr::read_unaligned(table as *const ACPISDTHeader) };
    let end = table + header.length as usize;
    let mut at = table + size_of::<ACPISDTHeader>() + 8;
    let mut regions = Vec::new();
    while at + size_of::<McfgEntry>() <= end {
        let e = unsafe { ptr::read_unaligned(at as *const McfgEntry) };
        if e.base != 0 && e.start_bus <= e.end_bus {
            regions.push(EcamRegion { base: e.base, segment: e.segment, start_bus: e.start_bus, end_bus: e.end_bus });
        }
        at += size_of::<McfgEntry>();
    }
    regions
}
