pub mod alloc;
pub mod extable;
pub mod trap;
pub mod deferred;

use hal::interrupts::{disable_interrupts, enable_interrupts, interrupts_enabled};

pub fn init() {
    hal::interrupts::init(trap::dispatch);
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
