#![no_std]
#![no_main]

extern crate alloc;

mod allocator;
pub mod dir;
pub mod launch;
pub mod pipeline;
pub mod random;
pub mod service;
pub mod system;
pub mod terminal;

pub type Status = u32;

pub const VESPERTINE_OK: Status = 0;
pub const VESPERTINE_SYSINFO_ABI: u32 = 1;

unsafe extern "C" {
    fn abort() -> !;
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! { unsafe { abort() } }
