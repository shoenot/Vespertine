#![feature(nonpoison_mutex, sync_nonpoison, vespertine_ext, dirfd)]

mod boot;
mod construct;
mod drivers;
mod elf;
mod handle;
mod issue;
mod launch;
mod plan;
mod session;
mod manager;
mod mailbox;
mod service;
mod control;

use std::rc::Rc;
use std::sync::Arc;
use vespertine_abi::LogLevel;
use vstd::exec::Namespace;
use vstd::log::SystemLog;
use vstd::prelude::*;

use crate::boot::{
    BootCaps,
    BootVolumes,
    NETWORK,
    PROVIDERS,
    Running,
};
use crate::handle::Owned;
use crate::launch::Launcher;
use crate::manager::Manager;
use crate::service::Service;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Startup {
    program: Vec<StartupProgram>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct StartupProgram {
    name: String,
}

// arbitrary limit 
const BINDINGS: usize = 256;
const MAX_STARTUP_PROGRAMS: usize = BINDINGS / 2;
const LAUNCH_STACK: usize = 1024 * 1024;

pub fn write_both(log: &SystemLog, log_level: LogLevel, message: &str) {
    let _ = log.log(log_level, message.as_bytes());
    println!("[{}] [dawn] {message}", log_level.as_str());
}

fn run() -> Result<(), Error> {
    let runtime = vasync::Runtime::new(BINDINGS)?;
    runtime.block_on(boot_system(runtime.handle().clone()))?
}

fn main() -> std::process::ExitCode { vstd::proc::finish(run()) }

async fn boot_system(handle: vasync::Handle) -> Result<(), Error> {
    let caps = BootCaps::take()?;
    let log = Arc::new(SystemLog::from_handle(vsys::sys_duplicate(caps.log, AccessRights::WRITE, AccessRights::new())?));
    let vol_inventory = vstd::volume::VolumeInventory::borrow_handle(caps.vol_inventory);
    let volumes = boot::BootVolumes::discover(vol_inventory)?;

    let root = volumes.root();
    let view = Arc::new(boot::management_view(&caps, root.handle.id())?);
    let sysinfo = crate::handle::Owned::new(vol_inventory.create_system_info(root.info.attachment)?);
    boot::publish_kernel_objects(&caps, sysinfo.id())?;

    let mut services = Vec::new();
    for provider in PROVIDERS {
        services.push(Rc::new(Service::publish(&caps, provider)?));
    }
    let network = Rc::new(Service::publish(&caps, &NETWORK)?);

    let manager = Manager { handle: handle.clone(), caps, view: view.clone(), log: log.clone() };
    for service in &services {
        manager.supervise(service.clone());
        manager.start(service)?;
    }
    manager.supervise(network.clone());
    services.push(network.clone());
    let service_control = control::servce(&handle, services, log.clone())?;

    let drivers = drivers::start_drivers(&manager).await?;
    if !drivers.is_empty() {
        manager.start(&network)?;
    }
    for driver in drivers {
        manager.watch_in_background(driver);
    }

    let desktop = manager::on_thread(&handle, LAUNCH_STACK, {
        let log = log.clone();
        move || start_desktop(caps, view, volumes, service_control, log)
    })
    .await?;
    for program in desktop {
        manager.watch_in_background(program);
    }
    write_both(&log, LogLevel::Info, "boot complete");

    std::future::pending().await
}

fn start_desktop(caps: BootCaps, view: Arc<Namespace>, volumes: BootVolumes, service_control: Owned, log: Arc<SystemLog>) -> Result<Vec<Running>, Error> {
    let account = issue::default_account(&view).map_err(|error| error.context("issuing the desktop account"))?;
    let launcher = Arc::new(Launcher { caps, view, account, volumes, service_control, log: log.clone(), adapters: Default::default() });

    let config = launcher.read("/System/Policy/Startup.toml")?;
    let startup: Startup =
        toml::from_str(&config).map_err(|e| Error::invalid_encoding(format!("invalid Startup.toml: {}", e.message())))?;

    if startup.program.len() > MAX_STARTUP_PROGRAMS {
        return Err(Error::invalid_argument(format!("Startup.toml lists more than {MAX_STARTUP_PROGRAMS} programs")));
    }

    let mut running = Vec::new();
    for StartupProgram { name } in startup.program {
        let process = launcher.launch_local(&name, &log).map_err(|error| error.context(format_args!("starting '{name}'")))?;
        running.push(Running { name, process });
    }
    Ok(running)
}
