use std::sync::Arc;
use std::thread;
use std::time::Duration;
use std::rc::Rc;
use std::time::Instant;
use vsystem::service::*;

use vasync::{
    Handle,
    race,
};
use vespertine_abi::{
    LogLevel,
    ProcState,
    Signal,
};
use vstd::exec::Namespace;
use vstd::log::SystemLog;
use vstd::{
    Error,
    StdResult,
    ready,
};
use vsys::sys_set_event;

use crate::boot::{
    self,
    BootCaps,
    READY_TIMEOUT_NS,
    Running,
};
use crate::handle::Owned;
use crate::write_both;
use crate::service::Service;
use crate::boot::Provider;

const SECOND_NS: u64 = 1_000_000_000;
const FIRST_DELAY_NS: u64 = SECOND_NS / 10;
const MAX_DELAY_NS: u64 = 10 * SECOND_NS;
const STABLE: Duration = Duration::from_secs(60);
const MAX_FAILURES: u32 = 5;

struct Pending(Option<Running>);

impl Pending {
    fn commit(mut self) -> Running { self.0.take().unwrap() }
}

impl Drop for Pending {
    fn drop(&mut self) {
        if let Some(child) = self.0.take()
            && let Err(error) = child.process.terminate()
        {
            eprintln!("dawn: terminating {}: {error:?}", child.name);
        }
    }
}

fn restart_delay(failures: u32) -> u64 { FIRST_DELAY_NS.saturating_mul(1 << (failures - 1).min(16)).min(MAX_DELAY_NS) }

#[derive(Clone)]
pub struct Manager {
    pub handle: Handle,
    pub caps: BootCaps,
    pub view: Arc<Namespace>,
    pub log: Arc<SystemLog>,
}

impl Manager {
    pub fn supervise(&self, service: Rc<Service>) {
        let manager = self.clone();
        self.handle.spawn(async move { manager.keep_running(&service).await });
    }

    pub fn start(&self, service: &Service) -> StdResult<()> {
        service.set_activatable(true)?;
        service.submit(Operation::Start);
        Ok(())
    }

    async fn keep_running(&self, service: &Service) {
        let Provider { name, retry_forever, .. } = *service.provider;
        let mut failures = 0;
        let mut command = Some(service.commands.take().await);

        loop {
            while command == Some(Operation::Stop) {
                self.refuse_clients(service);
                service.enter(ServiceState::Stopped);
                service.finish(Outcome::Completed, "");
                command = Some(service.commands.take().await);
            }
            if command.is_some() {
                failures = 0;
            }

            let started = Instant::now();
            let error = match self.run(service).await {
                Ok(operation) => {
                    command = Some(operation);
                    continue;
                },
                Err(error) => error,
            };

            failures = if started.elapsed() >= STABLE { 1 } else { failures + 1 };
            let gave_up = failures >= MAX_FAILURES && !retry_forever;
            service.enter(if gave_up { ServiceState::Failed } else { ServiceState::Backoff });
            service.finish(Outcome::Failed, &format!("{error:?}"));
            write_both(&self.log, LogLevel::Warn, &format!("{name}: {error:?}"));

            command = if gave_up {
                self.refuse_clients(service);
                write_both(&self.log, LogLevel::Error, &format!("{name} failed {failures} times, giving up"));
                Some(service.commands.take().await)
            } else {
                service.unless_commanded(self.handle.sleep(restart_delay(failures))).await.err()
            };
        }
    }

    async fn run(&self, service: &Service) -> StdResult<Operation> {
        service.enter(ServiceState::Starting);
        service.set_activatable(true)?;
        let (process, event) = boot::begin(&self.caps, &self.view, service)?;
        let child = Running { name: service.provider.name.into(), process };
        service.set_pid(child.process.info().ok().map(|info| info.pid));

        let ended = service.unless_commanded(self.serve(service, &child, event)).await;
        if ended.is_err() {
            service.enter(ServiceState::Stopping);
        }
        self.terminate(&child).await?;
        service.set_pid(None);

        match service.commands.try_take() {
            Some(newer) => Ok(newer),
            None => match ended {
                Ok(error) => Err(error),
                Err(operation) => Ok(operation),
            },
        }
    }

    async fn serve(&self, service: &Service, child: &Running, event: Owned) -> Error {
        if let Err(error) = self.ready(child, event).await {
            return error;
        }
        service.enter(ServiceState::Running);
        service.finish(Outcome::Completed, "");
        write_both(&self.log, LogLevel::Info, &format!("{} ready", child.name));
        match self.watch(child).await {
            Ok(status) => Error::application(format!("terminated {status}")),
            Err(error) => error,
        }
    }

    fn refuse_clients(&self, service: &Service) {
        if let Err(error) = service.set_activatable(false) {
            write_both(&self.log, LogLevel::Error, &format!("{}: {error:?}", service.provider.name));
        }
    }

    async fn terminate(&self, child: &Running) -> StdResult<()> {
        let id = child.process.handle();
        if child.process.info()?.state != ProcState::Terminated {
            child.process.terminate()?;
            self.handle.ready(id, Signal::TERMINATED).await?;
        }
        Ok(())
    }

    pub async fn await_ready(&self, child: Running, event: Owned) -> StdResult<Running> {
        if let Err(error) = self.ready(&child, event).await {
            self.terminate(&child).await?;
            return Err(error);
        }
        Ok(child)
    }

    async fn ready(&self, child: &Running, event: Owned) -> StdResult<()> {
        let id = child.process.handle();
        let exited = async {
            self.handle.ready(id, Signal::TERMINATED).await?;
            Err(Error::application("exited before ready".into()))
        };
        let timeout = async {
            self.handle.sleep(READY_TIMEOUT_NS).await?;
            Err(Error::application("readiness timed out".into()))
        };
        let ready = self.handle.ready(event.id(), ready::SIGNAL);
        race(exited, race(ready, timeout)).await?;

        if child.process.info()?.state != ProcState::Running {
            return Err(Error::application("stopped at readiness".into()));
        }
        Ok(())
    }

    async fn watch(&self, child: &Running) -> StdResult<String> {
        self.handle.ready(child.process.handle(), Signal::TERMINATED).await?;
        let info = child.process.info()?;
        Ok(format!("{} (status {})", info.short_status(), info.status_code()))
    }

    pub fn watch_in_background(&self, child: Running) {
        let manager = self.clone();
        self.handle.spawn(async move {
            let (level, message) = match manager.watch(&child).await {
                Ok(status) => (LogLevel::Info, format!("'{}' terminated {status}", child.name)),
                Err(error) => (LogLevel::Error, format!("cannot watch '{}': {error:?}", child.name)),
            };
            write_both(&manager.log, level, &message);
        });
    }
}

pub async fn on_thread<T: Send + 'static>(
    handle: &Handle, stack: usize, work: impl FnOnce() -> StdResult<T> + Send + 'static,
) -> StdResult<T> {
    let (event, done) = boot::readiness()?;
    let worker = thread::Builder::new().stack_size(stack).spawn(move || {
        let result = work();
        sys_set_event(done.id(), ready::SIGNAL).expect("signalling a finished worker");
        result
    })?;
    handle.ready(event.id(), ready::SIGNAL).await?;
    worker.join().expect("Dawn worker panicked")
}
