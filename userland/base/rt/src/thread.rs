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

pub struct JoinHandle {
    handle: HandleID,
}

impl JoinHandle {
    pub fn join(self) -> Result<u32, SysError> { sys_invoke(self.handle, &Invocation::Thread(ThreadOp::Join)).map(|code| code as u32) }
}

/// dropping the handle detaches the thread
impl Drop for JoinHandle {
    fn drop(&mut self) { let _ = sys_close(self.handle); }
}

/// SAFETY: entry must own arg on success, terminate the thread, and never unwind
pub unsafe fn spawn_raw(stack_size: usize, entry: extern "sysv64" fn(usize) -> !, arg: usize) -> Result<JoinHandle, SysError> {
    let pkg = unsafe { get_init_pkg().as_ref() }.ok_or(SysError::InvalidHandle)?;
    let op = Invocation::Proc(ProcOp::SpawnThread { entry: entry as *const () as usize, arg, stack_size, priority: 8 });
    let id = sys_invoke(pkg.self_handle, &op)?;
    Ok(JoinHandle { handle: HandleID(id) })
}
