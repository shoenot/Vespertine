pub mod alloc;
pub mod extable;
pub mod trap;

use hal::interrupts::{disable_interrupts, enable_interrupts, interrupts_enabled};

use crate::interrupts::alloc::{
    ArchMsiFns,
    init_arch,
};
use crate::klogln;

fn arch_program_msi(vector: u8, _target_apic_id: u32, _data: u32) {
    klogln!(Warn, "Interrupts", "arch_program_msi() not implemented - vector {}", vector);
}

fn arch_free_vector(vector: u8) {
    klogln!(Warn, "Interrupts", "arch_free_vector() not implemented - vector {}", vector);
}

pub fn init() {
    hal::interrupts::init(trap::dispatch);
    init_arch(ArchMsiFns { program_msi: arch_program_msi, free_vector: arch_free_vector, register_irq_entry: trap::register_irq_entry });
}

pub struct IrqGuard(bool);

impl IrqGuard {
    pub fn new() -> Self {
        let on = interrupts_enabled();
        if on {
            disable_interrupts();
        }
        Self(on)
    }
}

impl Drop for IrqGuard {
    fn drop(&mut self) {
        if self.0 { enable_interrupts() };
    }
}
