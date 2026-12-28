use futures_util::stream::{
    FuturesUnordered,
    StreamExt,
};

use vasync::{
    Handle,
    race,
};

use vespertine_abi::{
    LogLevel, ProcState, Signal,
};

use vstd::{
    Error, StdResult, exec::Namespace, log::SystemLog, ready,
};

use crate::{boot::{
    self, BootCaps, READY_TIMEOUT_NS, Running, Service,
}, write_both};

pub struct Pending(Option<Running>);

impl Pending {
    pub fn commit(mut self) -> Running {
        self.0.take().unwrap()
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        if let Some(child) = self.0.take() {
            if let Err(error) = child.process.terminate() {
                eprintln!("dawn: terminating {}: {error:?}", child.name);
            }
        }
    }
}

pub async fn start(handle: &Handle, caps: &BootCaps, view: &Namespace, service: &Service) -> StdResult<Pending> {
    let provider = service.provider;
    let (process, event) = boot::begin(caps, view, service)?;
    let id = process.handle();
    let pending = Pending(Some(Running { name: provider.name.into(), process }));
    
    let exited = async {
        handle.ready(id, Signal::TERMINATED).await?;
        Err(Error::application(format!("{} exited before ready", provider.name)))
    };

    let timeout = async {
        handle.sleep(READY_TIMEOUT_NS as u64).await?;
        Err(Error::application(format!("{} readiness timed out", provider.name)))
    };

    let ready = handle.ready(event.id(), ready::SIGNAL);
    race(exited, race(ready, timeout)).await?;

    let info = pending.0.as_ref().unwrap().process.info()?;
    if info.state != ProcState::Running {
        return Err(Error::application(format!("{} stopped at readiness", provider.name)));
    }

    Ok(pending)
}

pub async fn bootstrap(handle: &Handle, caps: &BootCaps, view: &Namespace, services: &[Service]) -> StdResult<Vec<Running>> {
    for service in services {
        service.set_activatable(true)?;
    }

    let mut starts: FuturesUnordered<_> = services.iter().map(|service| async move {
        let started = start(handle, caps, view, service).await;
        service.set_activatable(false)?;
        let child = started?;
        println!("[INFO] [dawn] {} ready", service.provider.name);
        Ok::<_, Error>(child)
    }).collect();

    let mut pending = Vec::new();
    while let Some(child) = starts.next().await {
        pending.push(child?);
    }
    Ok(pending.into_iter().map(Pending::commit).collect())
}

pub async fn supervise(handle: &Handle, running: Vec<Running>, log: &SystemLog) -> StdResult<()> {
    let mut exits = FuturesUnordered::new();
    for child in running {
        exits.push(async move {
            handle.ready(child.process.handle(), Signal::TERMINATED).await?;
            Ok::<_, Error>(child)
        });
    }

    while let Some(result) = exits.next().await {
        let child = result?;

        let status = match child.process.info() {
            Ok(info) => format!("{} (status {})", info.short_status(), info.status_code()),
            Err(error) => format!("{error:?}"),
        };

        let message = format!("dawn: '{}' terminated {status}", child.name);
        write_both(&log, LogLevel::Info, &message);
    }

    Err(Error::application("all supervised processes exited".into()))
}
