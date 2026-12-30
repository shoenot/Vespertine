use alloc::boxed::Box;
use core::sync::atomic::Ordering;

use hal::cpu::halt_loop;
use hal::interrupts::{
    TrapFrame,
    disable_interrupts,
    enable_interrupts,
    page_fault_address,
};
use hal::io;
use hal::usercopy::fixup_nofault_user_access;
use vespertine_abi::{
    PROC_FAULT_GENERAL_PROTECTION,
    PROC_FAULT_INVALID_OPCODE,
    PROC_FAULT_GUARD_PAGE,
    PROC_FAULT_PAGE,
};

use crate::cpu::{
    current_core_id,
    current_core_mut,
};
use crate::drivers::keyboard;
use crate::interrupts::IrqGuard;
use crate::interrupts::extable::{
    fixup_exception,
    is_usercopy_fault,
};
use crate::memory::{FaultError, handle_page_fault};
use crate::memory::shootdown::service_pending_shootdown;
use crate::process::{
    ProcTermination, current_process, current_thread,
};
use crate::sched::dispatch::{
    run_user_kernel_entry,
    wake_thread,
};
use crate::sched::scheduler::ScheduleReason;
use crate::sync::{
    IrqTicketLock,
    KernelOnceCell,
};
use crate::time::get_time;
use crate::{
    klogln,
    random,
};

type Slot = Option<(extern "C" fn(usize), usize)>;

pub(super) static HANDLERS: KernelOnceCell<Box<[IrqTicketLock<[Slot; 256]>]>> = KernelOnceCell::new();

pub fn register(core: u32, vector: u8, handler: extern "C" fn(usize), arg: usize) {
    HANDLERS.get().expect("interrupt tables not initialized")[core as usize].lock()[vector as usize] = Some((handler, arg))
}

pub fn unregister(core: u32, vector: u8) {
    if let Some(tables) = HANDLERS.get() {
        tables[core as usize].lock()[vector as usize] = None;
    }
}

pub extern "C" fn dispatch(frame: &mut TrapFrame) {
    if frame.is_irq() {
        random::add_interrupt_entropy(frame);
    }
    match frame.vector() {
        6 => invalid_opcode_handler(frame),
        8 => panic!("DOUBLE FAULT: {:#?}", frame),
        13 => gpf_handler(frame),
        14 => page_fault_handler(frame),
        15 => unexpected_interrupt_handler(frame),
        33 => keyboard_irq_handler(),
        hal::interrupts::TIMER_VECTOR => timer_interrupt_handler(),
        hal::interrupts::RESCHEDULE_IPI_VECTOR => ipi_handler(),
        hal::interrupts::TLB_SHOOTDOWN_IPI_VECTOR => shootdown_handler(),
        _ => dispatch_dynamic_irq(frame),
    }
}

fn dispatch_dynamic_irq(frame: &mut TrapFrame) {
    if !frame.is_irq() {
        klogln!("UNHANDLED EXCEPTION: {}", frame.vector());
        return;
    }
    let Some(tables) = HANDLERS.get() else {
        klogln!("INTERRUPT {} BEFORE TABLE INIT", frame.vector());
        return;
    };
    let table = tables[current_core_id()].lock();
    match table[frame.vector() as usize] {
        Some((handler, arg)) => handler(arg),
        None => klogln!("UNHANDLED INTERRUPT: {} on core {}", frame.vector(), current_core_id()),
    }
}

fn terminate_user_fault(frame: &TrapFrame, code: u32, detail: usize) -> ! {
    if let Some(proc) = current_process() {
        let thread = unsafe { &*current_thread() };
        klogln!("faulted: {} (pid {}), thread '{}' (tid {})", *proc.proc_name.lock(), proc.proc_id, thread.name.as_str(), thread.thread_id);
        proc.request_terminate(ProcTermination::faulted(code, detail));
    } else {
        panic!("user fault without current process: {:#?}", frame);
    }
    let _irq = IrqGuard::new();
    current_core_mut().scheduler.terminate_current_thread(code)
}

pub fn page_fault_handler(frame: &mut TrapFrame) {
    if frame.user_mode() {
        run_user_kernel_entry(|| resolve_page_fault(frame));
    } else {
        resolve_page_fault(frame);
    }
}

fn resolve_page_fault(frame: &mut TrapFrame) {
    let cr2 = page_fault_address();
    if fixup_nofault_user_access(frame) {
        return;
    };

    let int_state = (frame.cpu_flags & (1 << 9)) != 0;
    if int_state {
        enable_interrupts();
    }

    let can_sleep = frame.user_mode() || is_usercopy_fault(frame);
    match handle_page_fault(cr2 as usize, frame.error_code as usize, can_sleep) {
        Ok(_) => {
            if int_state {
                disable_interrupts();
            }
        },
        Err(e) => {
            if fixup_exception(frame) {
                if int_state {
                    disable_interrupts();
                }
                return;
            }

            if frame.user_mode() {
                klogln!(
                    "terminating process after user page fault: 
                    rip: {:#018X}, addr: {:#018X}, error: {:#018X}, fault: {:?}",
                    frame.instruction_pointer,
                    cr2,
                    frame.error_code,
                    e
                );
                klogln!(
                    "user fault registers: rbx={:#018X} rsp={:#018X} rbp={:#018X} rax={:#018X}",
                    frame.rbx,
                    frame.stack_pointer,
                    frame.rbp,
                    frame.rax
                );
                let code = if e == FaultError::GuardPage { PROC_FAULT_GUARD_PAGE } else { PROC_FAULT_PAGE };
                terminate_user_fault(frame, code, cr2 as usize);
            }

            klogln!("");
            klogln!("!------------- PAGE FAULT DIAGNOSTICS -------------!");
            klogln!("Faulting Address (CR2): {:#018X}", cr2);
            klogln!("Instruction Pointer (RIP): {:#018X}", frame.instruction_pointer);
            klogln!("Error Code: {:#018X}", frame.error_code);
            klogln!("Stack Frame Dump:");
            klogln!("  RAX: {:#018X} | RBX: {:#018X}", frame.rax, frame.rbx);
            klogln!("  RCX: {:#018X} | RDX: {:#018X}", frame.rcx, frame.rdx);
            klogln!("  RSI: {:#018X} | RDI: {:#018X}", frame.rsi, frame.rdi);
            klogln!("  RBP: {:#018X} | RSP: {:#018X}", frame.rbp, frame.stack_pointer);
            klogln!("  R8 : {:#018X} | R9 : {:#018X}", frame.r8, frame.r9);
            klogln!("  R10: {:#018X} | R11: {:#018X}", frame.r10, frame.r11);
            klogln!("  R12: {:#018X} | R13: {:#018X}", frame.r12, frame.r13);
            klogln!("  R14: {:#018X} | R15: {:#018X}", frame.r14, frame.r15);
            klogln!("  CS : {:#06X} | SS : {:#06X} | RFLAGS: {:#018X}", frame.code_segment, frame.stack_segment, frame.cpu_flags);
            klogln!("!--------------------------------------------------!");

            panic!("Fatal unhandled page fault: {:?}", e);
        },
    }
}

pub fn gpf_handler(frame: &mut TrapFrame) {
    if frame.user_mode() {
        klogln!(
            "terminating process after user general protection fault: rip: {:#018X} error: {:#018X}",
            frame.instruction_pointer,
            frame.error_code
        );

        terminate_user_fault(frame, PROC_FAULT_GENERAL_PROTECTION, frame.instruction_pointer as usize);
    }
    klogln!("General Protection Fault.\nError Code: {:#X}\nStack Frame:\n{:#?}", frame.error_code, frame);
    halt_loop();
}

pub fn invalid_opcode_handler(frame: &mut TrapFrame) {
    if frame.user_mode() {
        klogln!("terminating process after user invalid opcode: rip: {:#018X}", frame.instruction_pointer);

        terminate_user_fault(frame, PROC_FAULT_INVALID_OPCODE, frame.instruction_pointer as usize);
    }

    panic!("INVALID OPCODE (#UD): {:#?}", frame);
}

pub fn unexpected_interrupt_handler(frame: &mut TrapFrame) {
    klogln!("Unexpected Interrupt.\nStack Frame:\n{:#?}", frame);
}

pub fn timer_interrupt_handler() {
    let core_data = current_core_mut();

    if core_data.scheduler.idle_thread.is_null() {
        hal::timer::arm_relative_ticks(100_000);
        return;
    }
    let td_tcb_ptr = core_data.timer_daemon_tcb;
    if !td_tcb_ptr.is_null() {
        core_data.timer_daemon_awoken.store(true, Ordering::Release);
        wake_thread(td_tcb_ptr);
    }

    let now = get_time();
    let current = core_data.scheduler.current_thread;

    let reason = if !current.is_null() && unsafe { (*current).quantum_expiry <= now } {
        ScheduleReason::QuantumExpired
    } else {
        ScheduleReason::TimerEvent
    };

    core_data.scheduler.schedule(reason);
}

pub fn ipi_handler() { current_core_mut().scheduler.schedule(ScheduleReason::RescheduleIpi); }

pub fn keyboard_irq_handler() {
    for _ in 0..256 {
        if unsafe { (io::inb(0x64) & 0x1) == 0 } {
            break;
        }
        keyboard::push_scancode(unsafe { io::inb(0x60) });
    }
}

pub fn shootdown_handler() { service_pending_shootdown(); }
