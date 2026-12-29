mod control;
mod definition;
mod enablement;
mod mailbox;
mod manager;
mod rpc;
mod service;

use std::future::pending;
use std::rc::Rc;

use vasync::{
    Handle,
    Runtime,
};
use vconfig::services::ServicePolicy;
use vstd::log::SystemLog;
use vstd::{
    Error,
    StdResult,
    ready,
};
use vsystem::service::Enablement;

use crate::manager::Manager;
use crate::service::Service;

const PENDING_WAITS: usize = 256;

fn main() {
    let log = Rc::new(SystemLog::connect());
    if let Err(error) = run(&log) {
        let _ = log.error(&error.to_string());
        std::process::exit(1);
    }
}

fn report_error(log: &SystemLog, what: &str, error: &Error) { let _ = log.error(&format!("{what}: {error:?}")); }

fn run(log: &Rc<SystemLog>) -> StdResult<()> {
    let runtime = Runtime::new(PENDING_WAITS)?;
    runtime.block_on(manage(runtime.handle().clone(), Rc::clone(log)))?
}

async fn manage(handle: Handle, log: Rc<SystemLog>) -> StdResult<()> {
    let services = publish_services(&log)?;
    let manager = Manager { handle: handle.clone(), log: log.clone() };
    for service in &services {
        manager.supervise(service.clone());
    }
    for service in services.iter().filter(|service| service.enabled()) {
        manager.start(service)?;
    }
    control::serve(&handle, services, log)?;
    ready::announce()?;
    pending().await
}

fn publish_services(log: &SystemLog) -> StdResult<Vec<Rc<Service>>> {
    let policy = enablement::load().unwrap_or_else(|error| {
        report_error(log, "only required services will start", &error);
        ServicePolicy::default()
    });

    let mut services = Vec::new();
    for definition in definition::load_all(log)? {
        let name = definition.name.clone();
        let enabled = definition.required || policy.enabled.get(&name) == Some(&true);
        let enablement = if enabled { Enablement::Enabled } else { Enablement::Disabled };
        match Service::publish(definition, enablement) {
            Ok(service) => services.push(Rc::new(service)),
            Err(error) => report_error(log, &format!("skipping {name}"), &error),
        }
    }
    Ok(services)
}
