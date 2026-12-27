pub mod futex;

use hal::context::SyscallFrame;
use hal::usercopy::{
    copy_from_user,
    valid_user_range,
};
use vespertine_abi::{
    AccessRights, DUPLICATE_SAME, INVOCATION_WIRE_LEN, Invocation, SysError, decode_invocation,
};

use crate::cpu::current_core_mut;
use crate::executor::syscall_bridge::{
    block_on,
    handle_sys_invoke,
};
use crate::executor::waiter::interruptible_wait;
use crate::object::handle::HandleID;
use crate::object::invoke::InvocationError;
use crate::object::vfs::kernel_close;
use crate::process::current_process;
use crate::sched::dispatch::run_user_kernel_entry;
use crate::sched::scheduler::ScheduleReason;
use crate::terminate_thread;

impl From<InvocationError> for SysError {
    fn from(err: InvocationError) -> Self {
        match err {
            InvocationError::AccessDenied => SysError::AccessDenied,
            InvocationError::InvalidHandle => SysError::InvalidHandle,
            InvocationError::InvalidArgument => SysError::InvalidArgument,
            InvocationError::InvalidPointer => SysError::InvalidPointer,
            InvocationError::UnsupportedOperation => SysError::UnsupportedOperation,
            InvocationError::BufferFull => SysError::BufferFull,
            InvocationError::OutOfMemory => SysError::OutOfMemory,
            InvocationError::WouldBlock | InvocationError::StalePrecondition => SysError::WouldBlock,
            InvocationError::PoolExhausted => SysError::PoolExhausted,
            InvocationError::NameTooLong => SysError::NameTooLong,
            InvocationError::InvalidEncoding => SysError::InvalidEncoding,
            InvocationError::NotMapped => SysError::NotMapped,
            InvocationError::ThreadSpawnFail => SysError::ThreadSpawnFail,
            InvocationError::PathNotFound | InvocationError::NotFound => SysError::NotFound,
            InvocationError::Io => SysError::Io,
            InvocationError::NoSpace => SysError::NoSpace,
            InvocationError::BrokenPipe => SysError::BrokenPipe,
            InvocationError::IsDirectory => SysError::IsDirectory,
            InvocationError::DirectoryNotEmpty => SysError::DirectoryNotEmpty,
            InvocationError::NotDirectory => SysError::NotDirectory,
            InvocationError::SymlinkLoop => SysError::SymlinkLoop,
            InvocationError::CrossDeviceLink => SysError::CrossDeviceLink,
            InvocationError::TypeMismatch => SysError::TypeMismatch,
            InvocationError::TextBusy => SysError::TextBusy,
            InvocationError::NotExecutable => SysError::NotExecutable,
            InvocationError::ResourceBusy => SysError::ResourceBusy,
            InvocationError::TimedOut => SysError::TimedOut,
            InvocationError::AlreadyExists => SysError::AlreadyExists,
            InvocationError::Terminating => unreachable!("thread termination consumed by syscall bridge"),
        }
    }
}

fn read_invocation(addr: usize) -> Result<Invocation, SysError> {
    let mut packet = [0u8; INVOCATION_WIRE_LEN];
    if !valid_user_range(addr, packet.len()) {
        return Err(SysError::InvalidPointer);
    };
    if !copy_from_user(packet.as_mut_ptr(), addr as *const u8, packet.len()) {
        return Err(SysError::BadAddress);
    };
    decode_invocation(&packet)
}

fn duplicate_handle(handle: HandleID, rights: usize, descendant_rights: usize) -> Result<usize, InvocationError> {
    let process = current_process().ok_or(InvocationError::InvalidHandle)?;
    if rights == DUPLICATE_SAME {
        return Ok(process.handles.write().duplicate_same(handle)?.0);
    }

    let rights = AccessRights(u8::try_from(rights).map_err(|_| InvocationError::InvalidArgument)?);
    let descendant_rights = AccessRights(u8::try_from(descendant_rights).map_err(|_| InvocationError::InvalidArgument)?);
    let duplicate = process.handles.write().duplicate_with_descendants(handle, rights, descendant_rights)?;
    Ok(duplicate.0)
}

unsafe fn dispatch_syscall(frame: *mut SyscallFrame) {
    unsafe {
        let syscall_number = (*frame).rax;
        let handle_id = (*frame).rdi;

        // klogln_serial!("[INFO] *SYSCALL*: number: {:?}, handle_id: {:?}, uspace_inv_ptr: {:?}", syscall_number, handle_id, uspace_inv_ptr);
        let ret = match syscall_number {
            0 => match read_invocation((*frame).rsi) {
                Ok(inv) => handle_sys_invoke(HandleID(handle_id), inv),
                Err(e) => {
                    (*frame).rax = e as usize;
                    return;
                },
            },
            1 => match kernel_close(HandleID(handle_id)) {
                Ok(_) => Ok(0),
                Err(e) => Err(e),
            },
            2 => {
                terminate_thread!((*frame).rdi as u32);
            },
            3 => {
                current_core_mut().scheduler.schedule(ScheduleReason::Yield);
                Ok(0)
            },
            4 => {
                let addr = (*frame).rdi;
                let expected = (*frame).rsi as u32;
                let deadline_ns = (*frame).rdx as u64;

                let process = current_process().unwrap();
                let tcb = current_core_mut().scheduler.get_current_thread();
                let thread = &*tcb;

                let wait = process.futexes.wait(addr, expected, deadline_ns);
                match block_on(interruptible_wait(thread.termination_token(), wait)) {
                    Ok(res) => res.map(|()| 0),
                    Err(term) => Err(term.into()),
                }
            },
            5 => {
                let addr = (*frame).rdi;
                let count = (*frame).rsi;
                let process = current_process().unwrap();

                process.futexes.wake(addr, count)
            },
            6 => duplicate_handle(HandleID(handle_id), (*frame).rsi, (*frame).rdx),
            _ => {
                (*frame).rax = SysError::UnknownSyscall as usize;
                return;
            },
        };

        let thread = current_core_mut().scheduler.get_current_thread();
        if let Some(entry) = (*thread).exec_entry.take() {
            core::ptr::write_bytes(frame, 0, 1);
            (*frame).rcx = entry.ip; // sysret RIP
            (*frame).r11 = 0x202; // sysret RFLAGS: IF set
            (*frame).user_rsp = entry.sp;
            (*frame).rdi = entry.arg;
            return;
        }

        match ret {
            Ok(payload) => {
                (*frame).rax = SysError::Success as usize;
                (*frame).rdx = payload;
            },
            Err(InvocationError::Terminating) => return,
            Err(e) => (*frame).rax = SysError::from(e) as usize,
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn syscall_dispatch(frame: *mut SyscallFrame) { run_user_kernel_entry(|| unsafe { dispatch_syscall(frame) }); }
