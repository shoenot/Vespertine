pub mod futex;

use hal::context::SyscallFrame;
use hal::usercopy::{
    copy_from_user,
    valid_user_range,
};
use vespertine_abi::{
    INVOCATION_WIRE_LEN,
    Invocation,
    SysError,
    decode_invocation,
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
            InvocationError::WouldBlock => SysError::WouldBlock,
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
            InvocationError::CrossDeviceLink => SysError::CrossDeviceLink,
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
                let process = current_process().unwrap();
                let tcb = current_core_mut().scheduler.get_current_thread();
                let thread = &*tcb;

                match block_on(interruptible_wait(thread.termination_token(), process.futexes.wait(addr, expected))) {
                    Ok(res) => res.map(|()| 0),
                    Err(term) => Err(term.into()),
                }
            },
            5 => {
                let addr = (*frame).rdi;
                let count = (*frame).rsi;
                let process = current_process().unwrap();

                process.futexes.wake(addr, count).map(|()| 0)
            },
            _ => {
                (*frame).rax = SysError::UnknownSyscall as usize;
                return;
            },
        };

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
