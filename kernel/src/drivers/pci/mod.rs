use alloc::vec::Vec;
use core::fmt::{
    self,
    Display,
};

use vespertine_hw::pci::class::pci_class_name;

use crate::klogln;
use crate::sync::KernelOnceCell;

pub mod config;
pub mod enumerate;
pub mod function;
pub mod msi;

pub use config::PciAddress;
pub use enumerate::PciFunction;

static FUNCTIONS: KernelOnceCell<Vec<PciFunction>> = KernelOnceCell::new();

pub fn init() {
    config::init();
    for f in FUNCTIONS.get_or_init(enumerate::enumerate) {
        klogln!(Info, "PCI", "{f}");
    }
}

pub fn functions() -> &'static [PciFunction] { FUNCTIONS.get().expect("PCI not enumerated") }

pub fn find(vendor_id: u16, device_id: u16) -> Option<&'static PciFunction> {
    functions().iter().find(|f| f.vendor_id == vendor_id && f.device_id == device_id)
}

impl Display for PciFunction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let device_class = pci_class_name(self.class, self.subclass, self.prog_if);
        write!(f, "{} {:04x}:{:04x}: {}", self.addr, self.vendor_id, self.device_id, device_class)?;
        match self.parent {
            Some(parent) => write!(f, " under {parent}"),
            None => write!(f, " root"),
        }
    }
}
