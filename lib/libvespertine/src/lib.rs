#![no_std]
#![no_main]

extern crate alloc;

mod allocator;
pub mod dir;
pub mod launch;
pub mod pipeline;
pub mod service;
pub mod system;
pub mod terminal;
pub mod random;

unsafe extern "C" {
    fn abort() -> !;
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! { unsafe { abort() } }
