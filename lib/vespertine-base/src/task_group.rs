use vespertine_abi::{
    HandleID,
    ProcSignal,
};
use vsys::{
    sys_create_task_group,
    sys_task_group_signal,
};

use crate::{
    Error,
    Handle,
};

#[derive(Debug)]
pub struct TaskGroup(Handle);

impl TaskGroup {
    pub fn create() -> Result<Self, Error> { Ok(Self::from_handle(sys_create_task_group()?)) }

    /// takes ownership, the caller must not close `handle` afterwards
    pub fn from_handle(handle: HandleID) -> Self { Self(Handle::from_id(handle)) }

    pub fn handle(&self) -> HandleID { self.0.id() }

    pub fn signal(&self, signal: ProcSignal) -> Result<(), Error> {
        sys_task_group_signal(self.handle(), signal)?;
        Ok(())
    }

    pub fn interrupt(&self) -> Result<(), Error> { self.signal(ProcSignal::Interrupt) }

    pub fn kill(&self) -> Result<(), Error> { self.signal(ProcSignal::Kill) }
}
