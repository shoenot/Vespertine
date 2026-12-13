use vespertine_abi::{
    HandleID,
    ProcSignal,
};
use vsys::{
    sys_close,
    sys_create_task_group,
    sys_task_group_signal,
};

use crate::Error;

pub struct TaskGroup {
    handle: HandleID,
}

impl TaskGroup {
    pub fn create() -> Result<Self, Error> { Ok(Self { handle: sys_create_task_group()? }) }

    pub fn from_handle(handle: HandleID) -> Self { Self { handle } }

    pub fn handle(&self) -> HandleID { self.handle }

    pub fn signal(&self, signal: ProcSignal) -> Result<(), Error> {
        sys_task_group_signal(self.handle, signal)?;
        Ok(())
    }

    pub fn interrupt(&self) -> Result<(), Error> { self.signal(ProcSignal::Interrupt) }

    pub fn kill(&self) -> Result<(), Error> { self.signal(ProcSignal::Kill) }
}

impl Drop for TaskGroup {
    fn drop(&mut self) { let _ = sys_close(self.handle); }
}
