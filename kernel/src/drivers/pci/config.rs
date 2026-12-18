use hal::io::{
    inl,
    inw,
    outl,
    outw,
};

use crate::sync::IrqTicketLock;

static PCI_CONFIG: IrqTicketLock<()> = IrqTicketLock::new(());
const CONFIG_ADDRESS: u16 = 0xCF8;
const CONFIG_DATA: u16 = 0xCFC;

pub fn pci_build_addr(bus: u8, slot: u8, func: u8, offset: u8) -> u32 {
    (bus as u32) << 16 | (slot as u32) << 11 | (func as u32) << 8 | (offset & 0xFC) as u32 | 0x8000_0000
}

pub fn pci_config_read_16(bus: u8, slot: u8, func: u8, offset: u8) -> u16 {
    let _guard = PCI_CONFIG.lock();
    unsafe {
        outl(CONFIG_ADDRESS, pci_build_addr(bus, slot, func, offset));
        inw(CONFIG_DATA + u16::from(offset & 2))
    }
}

pub fn pci_config_write_16(bus: u8, slot: u8, func: u8, offset: u8, value: u16) {
    let _guard = PCI_CONFIG.lock();
    unsafe {
        outl(CONFIG_ADDRESS, pci_build_addr(bus, slot, func, offset));
        outw(CONFIG_DATA + u16::from(offset & 2), value);
    }
}

pub fn pci_config_read_32(bus: u8, slot: u8, func: u8, offset: u8) -> u32 {
    let _guard = PCI_CONFIG.lock();
    unsafe {
        outl(CONFIG_ADDRESS, pci_build_addr(bus, slot, func, offset));
        inl(CONFIG_DATA)
    }
}

pub fn pci_config_write_32(bus: u8, slot: u8, func: u8, offset: u8, value: u32) {
    let _guard = PCI_CONFIG.lock();
    unsafe {
        outl(CONFIG_ADDRESS, pci_build_addr(bus, slot, func, offset));
        outl(CONFIG_DATA, value);
    }
}

pub fn pci_find_capability(bus: u8, slot: u8, func: u8, id: u8) -> Option<u8> {
    if pci_config_read_16(bus, slot, func, 0x6) & (1 << 4) == 0 {
        return None;
    }
    let mut ptr = (pci_config_read_16(bus, slot, func, 0x34) as u8) & 0xFC;
    for _ in 0..48 {
        if ptr == 0 {
            return None;
        };
        let header = pci_config_read_16(bus, slot, func, ptr);
        if header as u8 == id {
            return Some(ptr);
        };
        ptr = ((header >> 8) as u8) & 0xFC;
    }
    None
}
