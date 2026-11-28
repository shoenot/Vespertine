extern crate alloc;

use alloc::boxed::Box;
use alloc::sync::Arc;
use core::sync::atomic::{
    AtomicBool,
};

use vespertine_abi::{
    HandleID,
    Invocation,
    ProcOp, ThreadOp,
};

use crate::get_init_pkg;
use crate::syscall::{
    SysError, sys_close, sys_invoke, sys_terminate
};

const DEFAULT_STACK_SIZE: usize = 4096 * 16;
const VM_FLAGS_STACK: usize = 0b101;

type ThreadEntry = Box<dyn FnOnce() + Send + 'static>;

struct ThreadArgs {
    func: Box<dyn FnOnce() + Send + 'static>,
    done: Arc<AtomicBool>,
}

extern "sysv64" fn thread_trampoline(arg: usize) -> ! {
    {
        let entry= unsafe { Box::from_raw(arg as *mut ThreadEntry) };
        (*entry)();
    }
    sys_terminate(0);
}

pub struct JoinHandle {
    handle: HandleID,
}

impl JoinHandle {
    pub fn join(self) -> Result<u32, SysError> {
        sys_invoke(self.handle, &Invocation::Thread(ThreadOp::Join)).map(|code| code as u32)
    }

    pub fn detach(self) {
        drop(self)
    }
}

impl Drop for JoinHandle {
    fn drop(&mut self) {
        let _ = sys_close(self.handle);
    }
}

pub fn spawn<F>(f: F) -> Result<JoinHandle, SysError>
where
    F: FnOnce() + Send + 'static,
{
    spawn_with_stack(DEFAULT_STACK_SIZE, f)
}

pub fn spawn_with_stack<F>(stack_size: usize, f: F) -> Result<JoinHandle, SysError>
where
    F: FnOnce() + Send + 'static,
{
    let pkg = get_init_pkg();
    if pkg.is_null() { return Err(SysError::InvalidHandle) };
    let self_handle = unsafe { (*pkg).self_handle };

    let entry: ThreadEntry = Box::new(f);
    let arg = Box::into_raw(Box::new(entry));

    let op = Invocation::Proc(ProcOp::SpawnThread {
        entry: thread_trampoline as *const () as usize,
        arg: arg as usize,
        stack_size,
        priority: 1,
    });

    match sys_invoke(self_handle, &op) {
        Ok(id) => Ok(JoinHandle { handle: HandleID(id) }),
        Err(error) => {
            drop(unsafe { Box::from_raw(arg) });
            Err(error)
        }
    }
}
