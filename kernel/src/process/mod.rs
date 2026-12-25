pub mod notifications;
mod pcb;
mod process;
pub mod procman;
pub mod task_group;
pub mod thread_object;

use alloc::sync::Arc;
use core::sync::atomic::Ordering;

use hal::mmu::get_cr3;
pub use process::*;
use vespertine_abi::{
    AccessRights,
    HandleID,
};
use vespertine_common::once::KernelOnceCell;

use crate::sched::Thread;
use crate::{interrupts::IrqGuard, object::handle::HandleTable};
use crate::object::namespace::resolver::adapter::ProcessNamespace;
pub use crate::process::pcb::{
    Process,
    ProcessControlBlock,
};
use crate::security::credentials::Credentials;

pub static KERNEL_PROCESS: KernelOnceCell<Process> = KernelOnceCell::new();
pub static INIT_PID: KernelOnceCell<usize> = KernelOnceCell::new();

pub fn current_thread() -> *mut Thread {
    let _irq = IrqGuard::new();
    crate::cpu::current_core_mut().scheduler.get_current_thread()
}

pub fn current_process<'a>() -> Option<&'a Process> {
    let thread = current_thread();
    if thread.is_null() { KERNEL_PROCESS.get() } else { unsafe { Some(&(*thread).process) } }
}

pub fn init_kernel_process() {
    KERNEL_PROCESS.get_or_init(|| {
        let mut proc = ProcessControlBlock::new(HandleTable::new(), "Vespertine".into(), Credentials::system());
        if let Some(p) = Arc::get_mut(&mut proc) {
            p.root_addr.store(get_cr3() as usize & 0x000F_FFFF_FFFF_F000, Ordering::Release);
        }
        let (namespace, cwd) = ProcessNamespace::bootstrap().expect("empty bootstrap namespace");
        proc.handles.write().insert_entry_at(HandleID(0), namespace);
        proc.handles.write().insert_entry_at(HandleID(5), cwd);
        proc.handles.write().insert_at(HandleID(1), proc.clone(), AccessRights::all());
        proc
    });
}
