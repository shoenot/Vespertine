use std::time::Duration;

use vasync::{
    Handle,
    race,
};
use vespertine_abi::{
    HandleID,
    ProcState,
    Signal,
};
use vstd::{
    Error,
    Process,
    StdResult,
    ready,
};

const SECOND_NS: u64 = 1_000_000_000;
const READY_TIMEOUT_NS: u64 = 10 * SECOND_NS;
const FIRST_DELAY_NS: u64 = SECOND_NS / 10;
const MAX_DELAY_NS: u64 = 10 * SECOND_NS;
const STABLE: Duration = Duration::from_secs(60);
const MAX_FAILURES: u32 = 5;

#[derive(Debug, Default)]
pub struct Backoff {
    failures: u32,
}

impl Backoff {
    pub fn reset(&mut self) { self.failures = 0; }

    pub fn failed_after(&mut self, ran: Duration) { self.failures = if ran >= STABLE { 1 } else { self.failures + 1 }; }

    pub fn exhausted(&self) -> bool { self.failures >= MAX_FAILURES }

    pub fn delay_ns(&self) -> u64 { FIRST_DELAY_NS.saturating_mul(1 << self.failures.saturating_sub(1).min(16)).min(MAX_DELAY_NS) }
}

pub async fn await_ready(handle: &Handle, process: &Process, event: HandleID) -> StdResult<()> {
    let exited = async {
        handle.ready(process.handle(), Signal::TERMINATED).await?;
        Err(Error::application("exited before ready".into()))
    };
    let timeout = async {
        handle.sleep(READY_TIMEOUT_NS).await?;
        Err(Error::application("readiness timed out".into()))
    };
    race(exited, race(handle.ready(event, ready::SIGNAL), timeout)).await?;

    if process.info()?.state != ProcState::Running {
        return Err(Error::application("stopped at readiness".into()));
    }
    Ok(())
}

pub async fn await_exit(handle: &Handle, process: &Process) -> StdResult<String> {
    handle.ready(process.handle(), Signal::TERMINATED).await?;
    let info = process.info()?;
    Ok(format!("{} (status {})", info.short_status(), info.status_code()))
}

pub async fn terminate(handle: &Handle, process: &Process) -> StdResult<()> {
    if process.info()?.state != ProcState::Terminated {
        process.terminate()?;
        handle.ready(process.handle(), Signal::TERMINATED).await?;
    }
    Ok(())
}
