use core::panic::PanicInfo;

use vespertine_abi::ProcessInitPackage;
use vsys::sys_terminate;

use crate::println;

pub(super) extern "sysv64" fn start(initpkg_ptr: *const ProcessInitPackage) -> ! {
    unsafe { main(initpkg_ptr) };
    sys_terminate(0);
}

unsafe extern "sysv64" {
    pub fn main(pkg: *const ProcessInitPackage);
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    println!("\n[PANIC] Userland panic: {}", info);
    loop {}
}
