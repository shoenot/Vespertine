#[cfg(feature = "standalone")]
extern crate alloc;

#[cfg(feature = "standalone")]
use alloc::boxed::Box;

use vespertine_abi::{
    HandleID,
    Invocation,
    ProcOp,
    ThreadOp,
};
use vsys::{
    SysError,
    sys_close,
    sys_invoke,
};

use crate::get_init_pkg;

const DEFAULT_STACK_SIZE: usize = 4096 * 16;

#[cfg(feature = "standalone")]
type ThreadEntry = Box<dyn FnOnce() + Send + 'static>;

#[cfg(feature = "standalone")]
extern "sysv64" fn thread_trampoline(arg: usize) -> ! {
    {
        let entry = unsafe { Box::from_raw(arg as *mut ThreadEntry) };
        (*entry)();
    }
    vsys::sys_terminate(0);
}

pub struct JoinHandle {
    handle: HandleID,
}

impl JoinHandle {
    pub fn join(self) -> Result<u32, SysError> { sys_invoke(self.handle, &Invocation::Thread(ThreadOp::Join)).map(|code| code as u32) }

    pub fn detach(self) { drop(self) }
}

impl Drop for JoinHandle {
    fn drop(&mut self) { let _ = sys_close(self.handle); }
}

#[cfg(feature = "standalone")]
pub fn spawn<F>(f: F) -> Result<JoinHandle, SysError>
where
    F: FnOnce() + Send + 'static,
{
    spawn_with_stack(DEFAULT_STACK_SIZE, f)
}

#[cfg(feature = "standalone")]
pub fn spawn_with_stack<F>(stack_size: usize, f: F) -> Result<JoinHandle, SysError>
where
    F: FnOnce() + Send + 'static,
{
    let entry: ThreadEntry = Box::new(f);
    let arg = Box::into_raw(Box::new(entry));
    match unsafe { spawn_raw(stack_size, thread_trampoline, arg.expose_provenance()) } {
        Ok(handle) => Ok(handle),
        Err(error) => {
            drop(unsafe { Box::from_raw(arg) });
            Err(error)
        },
    }
}

/// SAFETY: entry must own arg on success, terminate the thread, and never unwind
pub unsafe fn spawn_raw(stack_size: usize, entry: extern "sysv64" fn(usize) -> !, arg: usize) -> Result<JoinHandle, SysError> {
    let pkg = unsafe { get_init_pkg().as_ref() }.ok_or(SysError::InvalidHandle)?;
    let op = Invocation::Proc(ProcOp::SpawnThread { entry: entry as *const () as usize, arg, stack_size, priority: 1 });
    let id = sys_invoke(pkg.self_handle, &op)?;
    Ok(JoinHandle { handle: HandleID(id) })
}
