use vespertine_abi::{
    HandleID,
    Invocation,
    ProcInfo,
    ProcOp,
    ProcSignal,
    Signal,
};
use vsys::{
    sys_describe,
    sys_invoke,
    sys_kill,
    sys_send_signal,
    sys_wait,
};

use crate::{
    Error,
    Handle,
};

pub struct Process {
    handle: Handle,
}

impl Process {
    pub fn from_handle(handle: HandleID) -> Self { Self { handle: Handle::from_id(handle) } }

    pub fn handle(&self) -> HandleID { self.handle.id() }

    pub fn terminate(&self) -> Result<(), Error> { sys_kill(self.handle.id(), 0).map_err(Error::from) }

    pub fn info(&self) -> Result<ProcInfo, Error> { Self::info_from_handle(self.handle.id()) }

    pub fn info_from_handle(handle: HandleID) -> Result<ProcInfo, Error> { sys_describe::<ProcInfo>(handle).map_err(Error::from) }

    pub fn wait(&self) -> Result<ProcInfo, Error> {
        sys_wait(self.handle.id(), Signal::TERMINATED)?;
        self.info()
    }

    pub fn resume(&self) -> Result<(), Error> {
        sys_invoke(self.handle.id(), &Invocation::Proc(ProcOp::Resume)).map(|_| ()).map_err(Error::from)
    }

    /// Register this process as the ChildExited recipient before the child can run.
    pub fn resume_as_child(&self) -> Result<(), Error> {
        sys_invoke(self.handle.id(), &Invocation::Proc(ProcOp::ResumeAsChild)).map(|_| ()).map_err(Error::from)
    }

    pub fn send_signal(&self, signal: ProcSignal) -> Result<(), Error> { sys_send_signal(self.handle.id(), signal).map_err(Error::from) }

    pub fn send_kill(&self) -> Result<(), Error> { self.send_signal(ProcSignal::Kill) }

    pub fn send_interrupt(&self) -> Result<(), Error> { self.send_signal(ProcSignal::Interrupt) }

    pub fn send_terminate(&self) -> Result<(), Error> { self.send_signal(ProcSignal::Terminate) }
}

#[must_use = "dropping a suspended process requests its termination"]
pub struct SuspendedProcess {
    process: Option<Process>,
}

impl SuspendedProcess {
    pub(crate) fn new(process: Process) -> Self { Self { process: Some(process) } }

    pub fn info(&self) -> Result<ProcInfo, Error> { self.process.as_ref().unwrap().info() }

    fn start(mut self, resume: fn(&Process) -> Result<(), Error>) -> Result<Process, Error> {
        resume(self.process.as_ref().unwrap())?;
        Ok(self.process.take().unwrap())
    }

    pub fn resume(self) -> Result<Process, Error> { self.start(Process::resume) }

    pub fn resume_as_child(self) -> Result<Process, Error> { self.start(Process::resume_as_child) }

    pub fn terminate(mut self) -> Result<(), Error> {
        self.process.as_ref().unwrap().terminate()?;
        drop(self.process.take());
        Ok(())
    }
}

impl Drop for SuspendedProcess {
    fn drop(&mut self) {
        if let Some(process) = &self.process {
            let _ = process.terminate();
        }
    }
}
