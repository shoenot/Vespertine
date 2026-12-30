use std::rc::Rc;
use std::time::Instant;

use vasync::Handle;
use vconfig::programs::bundle_path;
use vconfig::services::RestartPolicy;
use vespertine_abi::tag::{
    CAP_READY,
    CAP_SERVICE_SERVE,
};
use vespertine_abi::{
    AccessRights as R,
    Signal,
};
use vstd::event::Event;
use vstd::exec::{
    Exec,
    Program,
    Resume,
};
use vstd::log::SystemLog;
use vstd::task_group::TaskGroup;
use vstd::{
    Error,
    Process,
    StdResult,
};
use vsystem::service::*;
use vsystem::supervise::{
    Backoff,
    await_exit,
    await_ready,
};

use crate::service::Service;

struct Child {
    process: Process,
    group: TaskGroup,
    ready: Event,
}

impl Child {
    fn launch(service: &Service) -> StdResult<Self> {
        let bundle = bundle_path(&service.definition.name);
        let (group, ready) = (TaskGroup::create()?, Event::create()?);
        let mut exec = Exec::new(Program::System(&bundle)).inherit_sink().inherit_report().task_group(&group).offer(
            CAP_READY,
            &ready,
            R::MUTATE,
        );
        if let Some(portal) = &service.portal {
            exec = exec.offer(CAP_SERVICE_SERVE, portal, R::MUTATE);
        }
        let process = exec.launch(Resume::Normal)?;
        Ok(Self { process, group, ready })
    }

    async fn terminate(&self, handle: &Handle) -> StdResult<()> {
        self.group.kill()?;
        handle.ready(self.group.handle(), Signal::TERMINATED).await?;
        handle.ready(self.process.handle(), Signal::TERMINATED).await
    }
}

#[derive(Clone)]
pub struct Manager {
    pub handle: Handle,
    pub log: Rc<SystemLog>,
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
        let name = &service.definition.name;
        let retry_forever = service.definition.restart == RestartPolicy::Always;
        let mut backoff = Backoff::default();
        let mut command = Some(service.commands.take().await);

        loop {
            while command == Some(Operation::Stop) {
                self.refuse_clients(service);
                service.enter(ServiceState::Stopped);
                service.finish(Outcome::Completed, "");
                command = Some(service.commands.take().await);
            }
            if command.is_some() {
                backoff.reset();
            }

            let started = Instant::now();
            let error = match self.run(service).await {
                Ok(operation) => {
                    command = Some(operation);
                    continue;
                },
                Err(error) => error,
            };

            backoff.failed_after(started.elapsed());
            let gave_up = backoff.exhausted() && !retry_forever;
            service.enter(if gave_up { ServiceState::Failed } else { ServiceState::Backoff });
            service.finish(Outcome::Failed, &format!("{error:?}"));
            let _ = self.log.warn(&format!("{name}: {error:?}"));

            command = if gave_up {
                self.refuse_clients(service);
                let _ = self.log.error(&format!("{name} keeps failing, giving up"));
                Some(service.commands.take().await)
            } else {
                service.unless_commanded(self.handle.sleep(backoff.delay_ns())).await.err()
            };
        }
    }

    async fn run(&self, service: &Service) -> StdResult<Operation> {
        service.enter(ServiceState::Starting);
        service.set_activatable(true)?;
        let child = Child::launch(service).map_err(|error| error.context("launching"))?;
        service.set_pid(child.process.info().ok().map(|info| info.pid));

        let ended = service.unless_commanded(self.serve(service, &child)).await;
        if ended.is_err() {
            service.enter(ServiceState::Stopping);
        }
        child.terminate(&self.handle).await?;
        service.set_pid(None);

        match service.commands.try_take() {
            Some(newer) => Ok(newer),
            None => match ended {
                Ok(error) => Err(error),
                Err(operation) => Ok(operation),
            },
        }
    }

    async fn serve(&self, service: &Service, child: &Child) -> Error {
        if let Err(error) = await_ready(&self.handle, &child.process, child.ready.handle()).await {
            return error;
        }
        service.enter(ServiceState::Running);
        service.finish(Outcome::Completed, "");
        let _ = self.log.info(&format!("{} ready", service.definition.name));
        match await_exit(&self.handle, &child.process).await {
            Ok(status) => Error::application(format!("terminated {status}")),
            Err(error) => error,
        }
    }

    fn refuse_clients(&self, service: &Service) {
        if let Err(error) = service.set_activatable(false) {
            let _ = self.log.error(&format!("{}: {error:?}", service.definition.name));
        }
    }
}
