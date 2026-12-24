use alloc::vec::Vec;
use core::fmt::Display;
use core::ops::RangeInclusive;

use hal::io::{
    inb,
    inl,
    inw,
    outb,
    outl,
    outw,
};
use hal::mmu::DIRECT_MAP_OFFSET;
use hal::platform;
use vespertine_common::once::KernelOnceCell;
use vespertine_hw::pci::regs::{
    ExtendedCapabilityHeader,
    ExtendedPciCapability,
    HeaderType,
    PciCapability,
    Status,
    header,
};

use crate::klogln;
use crate::memory::hal_map_mmio;
use crate::sync::IrqTicketLock;

static SEGMENTS: KernelOnceCell<Vec<Segment>> = KernelOnceCell::new();
static LEGACY: IrqTicketLock<()> = IrqTicketLock::new(());

const CONFIG_ADDRESS: u16 = 0xCF8;
const CONFIG_DATA: u16 = 0xCFC;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub struct PciAddress {
    pub segment: u16,
    pub bus: u8,
    pub device: u8,
    pub function: u8,
}

impl PciAddress {
    fn ecam_offset(self, offset: u16) -> usize {
        (self.bus as usize) << 20 | (self.device as usize) << 15 | (self.function as usize) << 12 | offset as usize
    }
}

impl Display for PciAddress {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{:04x}:{:02x}:{:02x}.{}", self.segment, self.bus, self.device, self.function)
    }
}

pub struct Segment {
    pub id: u16,
    pub buses: RangeInclusive<u8>,
    ecam: Option<usize>,
}

pub fn init() {
    SEGMENTS.get_or_init(|| {
        let mut segments = Vec::new();
        for r in platform::ecam_regions() {
            let start = r.base + (u64::from(r.start_bus) << 20);
            let len = (usize::from(r.end_bus) - usize::from(r.start_bus) + 1) << 20;
            let Some(_) = hal_map_mmio(start, len) else {
                klogln!(Warn, "PCI", "Cannot map ECAM for segment {:04x}", r.segment);
                continue;
            };
            segments.push(Segment { id: r.segment, buses: r.start_bus..=r.end_bus, ecam: Some(r.base as usize + *DIRECT_MAP_OFFSET) });
        }
        if !segments.iter().any(|s| s.id == 0) {
            segments.push(Segment { id: 0, buses: 0..=255, ecam: None });
        }
        segments
    });
}

pub fn segments() -> &'static [Segment] { SEGMENTS.get().expect("PCI config access not initialized") }

enum Route {
    Ecam(usize),
    Legacy,
    Absent,
}

fn route(addr: PciAddress, offset: u16) -> Route {
    let segment = segments().iter().find(|s| s.id == addr.segment && s.buses.contains(&addr.bus));
    match segment.and_then(|s| s.ecam) {
        Some(base) => Route::Ecam(base + addr.ecam_offset(offset)),
        None if addr.segment == 0 && offset < 0x100 => Route::Legacy,
        None => Route::Absent,
    }
}

pub fn config_len(addr: PciAddress) -> u16 { if matches!(route(addr, 0x100), Route::Ecam(_)) { 0x1000 } else { 0x100 } }

pub fn read_32(addr: PciAddress, offset: u16) -> u32 {
    debug_assert!(offset < 0x1000 && offset % 4 == 0);
    match route(addr, offset) {
        Route::Ecam(p) => unsafe { hal::io::ecam_read_32(p as *const u32) },
        Route::Legacy => legacy_read_32(addr, offset as u8),
        Route::Absent => u32::MAX,
    }
}

pub fn read_16(addr: PciAddress, offset: u16) -> u16 {
    debug_assert!(offset < 0x1000 && offset % 2 == 0);
    match route(addr, offset) {
        Route::Ecam(p) => unsafe { hal::io::ecam_read_16(p as *const u16) },
        Route::Legacy => legacy_read_16(addr, offset as u8),
        Route::Absent => u16::MAX,
    }
}

pub fn read_8(addr: PciAddress, offset: u16) -> u8 {
    debug_assert!(offset < 0x1000);
    match route(addr, offset) {
        Route::Ecam(p) => unsafe { hal::io::ecam_read_8(p as *const u8) },
        Route::Legacy => legacy_read_8(addr, offset as u8),
        Route::Absent => u8::MAX,
    }
}

pub fn write_32(addr: PciAddress, offset: u16, value: u32) {
    match route(addr, offset) {
        Route::Ecam(p) => unsafe { hal::io::ecam_write_32(p as *mut u32, value) },
        Route::Legacy => legacy_write_32(addr, offset as u8, value),
        Route::Absent => {},
    }
}

pub fn write_16(addr: PciAddress, offset: u16, value: u16) {
    match route(addr, offset) {
        Route::Ecam(p) => unsafe { hal::io::ecam_write_16(p as *mut u16, value) },
        Route::Legacy => legacy_write_16(addr, offset as u8, value),
        Route::Absent => {},
    }
}

pub fn write_8(addr: PciAddress, offset: u16, value: u8) {
    debug_assert!(offset < 0x1000);
    match route(addr, offset) {
        Route::Ecam(p) => unsafe { hal::io::ecam_write_8(p as *mut u8, value) },
        Route::Legacy => legacy_write_8(addr, offset as u8, value),
        Route::Absent => {},
    }
}

/// select a legacy config address
unsafe fn legacy_select(addr: PciAddress, offset: u8) {
    let value =
        0x8000_0000 | u32::from(addr.bus) << 16 | u32::from(addr.device) << 11 | u32::from(addr.function) << 8 | u32::from(offset & 0xFC);
    unsafe { outl(CONFIG_ADDRESS, value) }
}

fn legacy_read_32(addr: PciAddress, offset: u8) -> u32 {
    let _guard = LEGACY.lock();
    unsafe {
        legacy_select(addr, offset);
        inl(CONFIG_DATA)
    }
}

fn legacy_write_32(addr: PciAddress, offset: u8, value: u32) {
    let _guard = LEGACY.lock();
    unsafe {
        legacy_select(addr, offset);
        outl(CONFIG_DATA, value);
    }
}

fn legacy_read_16(addr: PciAddress, offset: u8) -> u16 {
    let _guard = LEGACY.lock();
    unsafe {
        legacy_select(addr, offset);
        inw(CONFIG_DATA + u16::from(offset & 2))
    }
}

fn legacy_write_16(addr: PciAddress, offset: u8, value: u16) {
    let _guard = LEGACY.lock();
    unsafe {
        legacy_select(addr, offset);
        outw(CONFIG_DATA + u16::from(offset & 2), value);
    }
}

fn legacy_read_8(addr: PciAddress, offset: u8) -> u8 {
    let _guard = LEGACY.lock();
    unsafe {
        legacy_select(addr, offset);
        inb(CONFIG_DATA + u16::from(offset & 3))
    }
}

fn legacy_write_8(addr: PciAddress, offset: u8, value: u8) {
    let _guard = LEGACY.lock();
    unsafe {
        legacy_select(addr, offset);
        outb(CONFIG_DATA + u16::from(offset & 3), value);
    }
}

pub fn capabilities(addr: PciAddress) -> impl Iterator<Item = (PciCapability, u16)> {
    let listed = Status(read_16(addr, header::STATUS)).contains(Status::CAPABILITIES);
    let pointer = HeaderType(read_8(addr, header::HEADER_TYPE)).capabilities_pointer();
    let mut next = match (listed, pointer) {
        (true, Some(pointer)) => u16::from(read_8(addr, pointer) & 0xFC),
        _ => 0,
    };
    let mut budget = 48;
    core::iter::from_fn(move || {
        if next == 0 || budget == 0 {
            return None;
        }
        budget -= 1;
        let at = next;
        let header = read_16(addr, at);
        next = (header >> 8) & 0xFC;
        Some((PciCapability::from(header as u8), at))
    })
}

pub fn extended_capabilities(addr: PciAddress) -> impl Iterator<Item = (ExtendedPciCapability, u16)> {
    let mut next: u16 = if config_len(addr) == 0x1000 { 0x100 } else { 0 };
    let mut budget = (0x1000 - 0x100) / 4;
    core::iter::from_fn(move || {
        if next < header::END || budget == 0 {
            return None;
        }
        budget -= 1;
        let at = next;
        let header = ExtendedCapabilityHeader(read_32(addr, at));
        if header.0 == 0 || header.0 == u32::MAX {
            return None;
        }
        next = header.next();
        Some((header.id(), at))
    })
}

pub fn find_capability(addr: PciAddress, wanted: PciCapability) -> Option<u16> {
    capabilities(addr).find(|&(id, _)| id == wanted).map(|(_, at)| at)
}
