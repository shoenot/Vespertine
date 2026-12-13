use core::panic::PanicInfo;

use hal::cpu::halt_loop;

use crate::drivers::logger::LOGGER;
use crate::drivers::serial::force_unlock_serial;
use crate::klogln;

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    unsafe {
        LOGGER.force_unlock();
        force_unlock_serial();
    }
    klogln!("!------------- KERNEL PANIC -------------!");
    klogln!("{}\n", info);
    halt_loop();
}
