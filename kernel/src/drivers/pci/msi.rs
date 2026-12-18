use core::ptr::{
    read_volatile,
    write_volatile,
};

use hal::interrupts::compose_msi_message;
use hal::mmu::DIRECT_MAP_OFFSET;

use crate::drivers::pci::{
    pci_bar_base,
    pci_config_read_16,
    pci_config_read_32,
    pci_config_write_16,
    pci_find_capability,
};
use crate::interrupts::alloc::VectorBlock;
use crate::memory::hal_map_mmio;

const CAP_MSIX: u8 = 0x11;
const MSIX_ENABLE: u16 = 1 << 15;
const MSIX_FUNCTION_MASK: u16 = 1 << 14;
const ENTRY_MASKED: u32 = 1;
const COMMAND_INTX_DISABLE: u16 = 1 << 10;

#[derive(Debug)]
pub struct MsixTable {
    bus: u8,
    slot: u8,
    func: u8,
    cap: u8,
    entries: usize,
    table: *mut u32,
}

unsafe impl Send for MsixTable {}
unsafe impl Sync for MsixTable {}

impl MsixTable {
    pub fn locate(bus: u8, slot: u8, func: u8) -> Option<Self> {
        let cap = pci_find_capability(bus, slot, func, CAP_MSIX)?;
        let entries = (pci_config_read_16(bus, slot, func, cap + 2) & 0x7FF) as usize + 1;
        let table_dw = pci_config_read_32(bus, slot, func, cap + 4);
        let phys = pci_bar_base(bus, slot, func, (table_dw & 0x7) as u8)? + u64::from(table_dw & !0x7);

        let first = phys & !0xFFF;
        let last = (phys + entries as u64 * 16 - 1) & !0xFFF;
        for page in (first..=last).step_by(4096) {
            hal_map_mmio(page, 4096);
        }

        Some(Self { bus, slot, func, cap, entries, table: (phys + *DIRECT_MAP_OFFSET as u64) as *mut u32 })
    }

    pub fn len(&self) -> usize { self.entries }

    /// MSI-X on for the function, INTx off
    pub fn enable(&self) {
        let cmd = pci_config_read_16(self.bus, self.slot, self.func, 0x4);
        pci_config_write_16(self.bus, self.slot, self.func, 0x4, cmd | COMMAND_INTX_DISABLE);
        let ctrl = pci_config_read_16(self.bus, self.slot, self.func, self.cap + 2);
        pci_config_write_16(self.bus, self.slot, self.func, self.cap + 2, (ctrl | MSIX_ENABLE) & !MSIX_FUNCTION_MASK);
    }

    pub fn disable(&self) {
        let ctrl = pci_config_read_16(self.bus, self.slot, self.func, self.cap + 2);
        pci_config_write_16(self.bus, self.slot, self.func, self.cap + 2, ctrl & !MSIX_ENABLE);
    }

    /// mask, rewrite, unmask: the device never sees a half-written address/data pair
    pub fn program(&self, entry: usize, block: &VectorBlock) -> Result<(), ()> {
        if entry >= self.entries {
            return Err(());
        }
        let (lo, hi, data) = compose_msi_message(block.core as usize, block.base);
        unsafe {
            let e = self.table.add(entry * 4);
            let ctrl = e.add(3);
            write_volatile(ctrl, read_volatile(ctrl) | ENTRY_MASKED);
            write_volatile(e, lo);
            write_volatile(e.add(1), hi);
            write_volatile(e.add(2), data);
            write_volatile(ctrl, read_volatile(ctrl) & !ENTRY_MASKED);
        }
        Ok(())
    }

    pub fn mask(&self, entry: usize) {
        if entry >= self.entries {
            return;
        }
        unsafe {
            let ctrl = self.table.add(entry * 4 + 3);
            write_volatile(ctrl, read_volatile(ctrl) | ENTRY_MASKED);
            let _ = read_volatile(ctrl);
        }
    }
}
