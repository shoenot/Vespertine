use core::ptr::{
    read_volatile,
    write_volatile,
};

use hal::interrupts::compose_msi_message;
use hal::mmu::DIRECT_MAP_OFFSET;

use crate::drivers::pci::PciFunction;
use crate::drivers::pci::config::{
    PciAddress,
    capabilities,
    read_16,
    read_32,
    write_16,
};
use crate::drivers::pci::enumerate::BarKind;
use crate::interrupts::alloc::VectorBlock;
use crate::memory::hal_map_mmio;

const CAP_MSIX: u8 = 0x11;
const COMMAND: u16 = 0x04;
const COMMAND_INTX_DISABLE: u16 = 1 << 10;
const MSIX_ENABLE: u16 = 1 << 15;
const MSIX_FUNCTION_MASK: u16 = 1 << 14;
const ENTRY_LEN: usize = 16;
const ENTRY_MASKED: u32 = 1;

#[derive(Debug)]
pub struct MsixTable {
    addr: PciAddress,
    cap: u16,
    entries: usize,
    table: *mut u32,
}

unsafe impl Send for MsixTable {}
unsafe impl Sync for MsixTable {}

impl MsixTable {
    /// finds the MSI-X capability and maps its table from the function's BAR table
    pub fn locate(function: &PciFunction) -> Option<Self> {
        let addr = function.addr;
        let (_, cap) = capabilities(addr).find(|&(id, _)| id == CAP_MSIX)?;
        let entries = (read_16(addr, cap + 2) & 0x7FF) as usize + 1;
        let table_dw = read_32(addr, cap + 4);

        // BIR 6 and 7 are reserved; get() turns them into None
        let bar = function.bars.get((table_dw & 0x7) as usize).copied().flatten()?;
        let offset = u64::from(table_dw & !0x7);
        let len = (entries * ENTRY_LEN) as u64;
        if bar.kind == BarKind::Io || bar.base == 0 || offset + len > bar.size {
            return None;
        }

        let phys = bar.base + offset;
        hal_map_mmio(phys, len as usize)?;
        Some(Self { addr, cap, entries, table: (phys + *DIRECT_MAP_OFFSET as u64) as *mut u32 })
    }

    pub fn len(&self) -> usize { self.entries }

    /// MSI-X on for the function, INTx off
    pub fn enable(&self) {
        let command = read_16(self.addr, COMMAND);
        write_16(self.addr, COMMAND, command | COMMAND_INTX_DISABLE);
        let control = read_16(self.addr, self.cap + 2);
        write_16(self.addr, self.cap + 2, (control | MSIX_ENABLE) & !MSIX_FUNCTION_MASK);
    }

    pub fn disable(&self) {
        let ctrl = read_16(self.addr, COMMAND);
        write_16(self.addr, self.cap + 2, ctrl & !MSIX_ENABLE);
    }


    /// mask, rewrite, unmask: the device never sees a half-written address/data pair
    pub fn program(&self, entry: usize, block: &VectorBlock) -> Result<(), ()> {
        if entry >= self.entries {
            return Err(());
        }
        let (lo, hi, data) = compose_msi_message(block.core as usize, block.base);
        unsafe {
            let e = self.table.add(entry * 4);
            let control = e.add(3);
            write_volatile(control, read_volatile(control) | ENTRY_MASKED);
            write_volatile(e, lo);
            write_volatile(e.add(1), hi);
            write_volatile(e.add(2), data);
            write_volatile(control, read_volatile(control) & !ENTRY_MASKED);
        }
        Ok(())
    }

    pub fn mask(&self, entry: usize) {
        if entry >= self.entries {
            return;
        }
        unsafe {
            let control = self.table.add(entry * 4 + 3);
            write_volatile(control, read_volatile(control) | ENTRY_MASKED);
            // read back so the mask has reached the device before we return
            let _ = read_volatile(control);
        }
    }
}
