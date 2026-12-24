use core::panic::PanicInfo;

use vsys::sys_terminate;
use vespertine_abi::ProcessInitPackage;

use crate::println;


#[unsafe(naked)]
#[unsafe(no_mangle)]
pub unsafe extern "sysv64" fn _start() -> ! {
    core::arch::naked_asm!(
        "xor ebp, ebp",
        "and rsp, -16",
        "call {start}",
        "ud2",
        start = sym start,
    )
}

extern "sysv64" fn start(initpkg_ptr: *const ProcessInitPackage) -> ! {
    unsafe { crate::init(initpkg_ptr) };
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
