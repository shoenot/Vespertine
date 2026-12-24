use core::ptr::{
    read_volatile,
    write_volatile,
};

use hal::interrupts::compose_msi_message;
use hal::mmu::DIRECT_MAP_OFFSET;
use vespertine_hw::pci::regs::{
    MsiControl,
    MsiLayout,
    MsixControl,
    MsixLocation,
    PciCapability,
    msix_entry,
};

use crate::drivers::pci::PciFunction;
use crate::drivers::pci::config::{
    PciAddress,
    find_capability,
    read_16,
    read_32,
    write_16,
    write_32,
};
use crate::drivers::pci::enumerate::BarKind;
use crate::interrupts::alloc::VectorBlock;
use crate::memory::hal_map_mmio;

#[derive(Debug)]
pub struct MsixTable {
    addr: PciAddress,
    cap: u16,
    entries: usize,
    table: *mut u8,
}

unsafe impl Send for MsixTable {}
unsafe impl Sync for MsixTable {}

impl MsixTable {
    pub fn locate(function: &PciFunction) -> Option<Self> {
        let addr = function.addr;
        let cap = find_capability(addr, PciCapability::Msix)?;
        let entries = MsixControl(read_16(addr, cap + MsixControl::OFFSET)).table_size();
        let location = MsixLocation(read_32(addr, cap + MsixLocation::TABLE));

        let bar = function.bars.get(location.bar()).copied().flatten()?;
        let offset = location.offset() as u64;
        let len = (entries * msix_entry::LEN) as u64;
        if bar.kind == BarKind::Io || bar.base == 0 || offset + len > bar.size {
            return None;
        }

        let phys = bar.base + offset;
        hal_map_mmio(phys, len as usize)?;
        Some(Self { addr, cap, entries, table: (phys + *DIRECT_MAP_OFFSET as u64) as *mut u8 })
    }

    pub fn len(&self) -> usize { self.entries }

    /// MSI-X on for the function, INTx off
    pub fn enable(&self) {
        let control = MsixControl(read_16(self.addr, self.cap + MsixControl::OFFSET));
        write_16(self.addr, self.cap + MsixControl::OFFSET, control.enabling());
    }

    pub fn disable(&self) {
        let control = MsixControl(read_16(self.addr, self.cap + MsixControl::OFFSET));
        write_16(self.addr, self.cap + MsixControl::OFFSET, control.disabling());
    }

    fn register(&self, entry: usize, field: usize) -> *mut u32 { unsafe { self.table.add(entry * msix_entry::LEN + field).cast() } }

    pub fn program(&self, entry: usize, core: u32, vector: u8) -> Result<(), ()> {
        if entry >= self.entries {
            return Err(());
        };
        let (lo, hi, data) = compose_msi_message(core as usize, vector);
        let control = self.register(entry, msix_entry::VECTOR_CONTROL);
        unsafe {
            write_volatile(control, read_volatile(control) | msix_entry::MASKED);
            write_volatile(self.register(entry, msix_entry::ADDRESS_LOW), lo);
            write_volatile(self.register(entry, msix_entry::ADDRESS_HIGH), hi);
            write_volatile(self.register(entry, msix_entry::DATA), data);
            write_volatile(control, read_volatile(control) & !msix_entry::MASKED);
        }
        Ok(())
    }

    pub fn mask(&self, entry: usize) {
        if entry >= self.entries {
            return;
        }
        let control = self.register(entry, msix_entry::VECTOR_CONTROL);
        unsafe {
            write_volatile(control, read_volatile(control) | msix_entry::MASKED);
            let _ = read_volatile(control);
        }
    }
}

#[derive(Debug)]
pub struct MsiCapability {
    addr: PciAddress,
    cap: u16,
    layout: MsiLayout,
    capable: u32,
}

impl MsiCapability {
    pub fn locate(function: &PciFunction) -> Option<Self> {
        let addr = function.addr;
        let cap = find_capability(addr, PciCapability::Msi)?;
        let control = MsiControl(read_16(addr, cap + MsiControl::OFFSET));
        Some(Self { addr, cap, layout: control.layout(), capable: control.capable_vectors() })
    }

    pub fn capable_vectors(&self) -> u32 { self.capable }

    /// writes the block's address and data and turns MSI on, with every vector masked where the device can mask
    pub fn enable(&self, block: &VectorBlock) -> Result<(), ()> {
        let (low, high, data) = compose_msi_message(block.core as usize, block.base);
        match self.layout.address_high {
            Some(at) => write_32(self.addr, self.cap + at, high),
            None if high != 0 => return Err(()),
            None => {},
        }
        write_32(self.addr, self.cap + self.layout.address_low, low);
        write_16(self.addr, self.cap + self.layout.data, data as u16);
        if let Some(at) = self.layout.mask {
            write_32(self.addr, self.cap + at, u32::MAX);
        }

        let control = MsiControl(read_16(self.addr, self.cap + MsiControl::OFFSET));
        let log2 = block.count.trailing_zeros() as u16;
        write_16(self.addr, self.cap + MsiControl::OFFSET, control.with_enabled_vectors(log2) | MsiControl::ENABLE);
        Ok(())
    }

    pub fn disable(&self) {
        let control = read_16(self.addr, self.cap + MsiControl::OFFSET);
        write_16(self.addr, self.cap + MsiControl::OFFSET, control & !MsiControl::ENABLE);
    }

    pub fn mask(&self, index: usize) { self.set_masked(index, true) }

    pub fn unmask(&self, index: usize) { self.set_masked(index, false) }

    fn set_masked(&self, index: usize, masked: bool) {
        let Some(at) = self.layout.mask else { return };
        let bits = read_32(self.addr, self.cap + at);
        let bit = 1u32 << index;
        write_32(self.addr, self.cap + at, if masked { bits | bit } else { bits & !bit });
    }
}
