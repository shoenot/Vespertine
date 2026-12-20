#![no_std]
#![no_main]
extern crate alloc;
mod cpu;
mod drivers;
mod executor;
mod init;
mod interrupts;
mod memory;
mod object;
mod panic;
mod process;
mod program;
mod random;
mod sched;
mod security;
mod storage;
mod sync;
mod syscall;
#[cfg(feature = "diagnostics")]
mod tests;
mod time;
mod util;

use alloc::sync::Arc;

use ::core::sync::atomic::Ordering;
use cpu::ap_entry::BSP_CR3;
use drivers::logger::LOGGER;
use hal::interrupts::enable_interrupts;
use hal::mmu::get_cr3;
use hal::platform::PlatformInit;
use memory::{
    BOOTSTRAP_ALLOC,
    PageSize,
};

use crate::cpu::{
    KernelCoreData,
    NUM_CORES,
    current_core_mut,
    hal_boot_alloc,
    init_bootstrap_core,
    init_smp,
};
use crate::drivers::keyboard::init_keyboard_irq;
use crate::drivers::pci;
use crate::drivers::virtio::blk::init_block_device;
use crate::init::BLOCK_DEVICE;
use crate::interrupts::deferred::init_interrupt_worker;
use crate::memory::{
    GLOBAL_PMM,
    PAGER,
    hal_map_mmio,
};
use crate::object::device;
use crate::process::KERNEL_PROCESS;
use crate::sched::dispatch::spawn_kernel_thread;
use crate::sched::priority::ThreadPriority;
use crate::storage::blockdev::AsyncBlockDevice;
use crate::time::callout::init_timer_daemon;

pub const KERNEL_NAME: &str = "Vespertine";
pub const KERNEL_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const KERNEL_COMMIT: Option<&str> = option_env!("VESPERTINE_KERNEL_COMMIT");
#[cfg(target_arch = "x86_64")]
pub const KERNEL_ARCHITECTURE: &str = "x86_64";

#[unsafe(no_mangle)]
pub extern "C" fn kmain() -> ! {
    hal::boot::capture();
    LOGGER.lock().init();

    let boot_mode = if cfg!(feature = "diagnostics") { "diagnostic boot" } else { "normal boot" };
    klogln!(Info, "Boot", "Vespertine {} commit {} ({boot_mode})", KERNEL_VERSION, KERNEL_COMMIT.unwrap_or("--"));
    memory::init();
    let bootstrap_page = GLOBAL_PMM.lock().alloc(PageSize::Size2M).unwrap() as usize;
    BOOTSTRAP_ALLOC.lock().init(bootstrap_page);

    interrupts::init();
    let platform_hooks = PlatformInit { map_mmio: hal_map_mmio };
    hal::platform::init_early(platform_hooks);
    init_bootstrap_core();
    hal::platform::init();

    hal::cpu::init_bsp_state(hal_boot_alloc);

    hal::interrupts::init_platform_interrupts();

    process::init_kernel_process();

    current_core_mut().scheduler.init_threads(0);

    time::init();
    random::init();
    let data_ptr = current_core_mut() as *mut KernelCoreData;
    init_timer_daemon(data_ptr);
    init_interrupt_worker(data_ptr);

    let cr3 = get_cr3();
    BSP_CR3.store(cr3, Ordering::Release);

    init_smp();
    interrupts::alloc::init(*NUM_CORES);

    #[cfg(feature = "diagnostics")]
    tests::run_bsp_shootdown();

    pci::init();

    let blk = init_block_device().expect("No usable VirtIO block device");
    device::init_inventory(&[blk.driver.function.addr]);
    let blk_arc = Arc::new(blk);

    {
        let kernel_root_phys = PAGER.lock().root_phys().0;
        KERNEL_PROCESS.vmm.write().as_mut().expect("kernel address space missing").refresh_kernel_mappings(kernel_root_phys as usize);
    }

    let blk_dyn: Arc<dyn AsyncBlockDevice> = blk_arc.clone();
    BLOCK_DEVICE.get_or_init(|| blk_dyn);

    time::init_realtime();

    init_keyboard_irq();
    enable_interrupts();

    spawn_kernel_thread(init::initializer as *const () as usize, 0, ThreadPriority::MAXIMUM, KERNEL_PROCESS.clone());

    terminate_thread!();
}
