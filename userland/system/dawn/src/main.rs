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

use std::sync::Arc;
use vespertine_abi::LogLevel;
use vstd::log::SystemLog;
use vstd::prelude::*;

use crate::boot::{
    BootCaps,
    NETWORK,
    PROVIDERS,
    Running,
    Service,
};
use crate::launch::Launcher;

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
    let vol_inventory = vstd::volume::VolumeInventory::borrow_handle(caps.vol_inventory);
    let volumes = boot::BootVolumes::discover(vol_inventory)?;

    let root = volumes.root();
    let view = boot::management_view(&caps, root.handle.id())?;
    let sysinfo = crate::handle::Owned::new(vol_inventory.create_system_info(root.info.attachment)?);
    boot::publish_kernel_objects(&caps, sysinfo.id())?;

    let services = PROVIDERS.iter().map(|provider| Service::publish(&caps, provider)).collect::<Result<Vec<_>, _>>()?;
    let network = Service::publish(&caps, &NETWORK)?;

    let mut running = manager::bootstrap(&handle, &caps, &view, &services).await?;

    let log = Arc::new(boot::connect_log(&view)?);
    let drivers = drivers::start_drivers(&caps, &view, &log)?;
    let networked = !drivers.is_empty();
    running.extend(drivers);
    if networked {
        match manager::start(&handle, &caps, &view, &network).await {
            Ok(process) => {
                running.push(process.commit());
                write_both(&log, LogLevel::Info, &format!("{} ready", NETWORK.name));
            },
            Err(error) => {
                write_both(&log, LogLevel::Warn, &format!("{error:?}"));
            }
        }
    }
    let account = issue::default_account(&view).map_err(|error| error.context("issuing the desktop account"))?;
    let launcher = Arc::new(Launcher { caps, view, account, volumes, log: log.clone(), adapters: Default::default() });

    let config = launcher.read("/System/Policy/Startup.toml")?;
    let startup: Startup =
        toml::from_str(&config).map_err(|e| Error::invalid_encoding(format!("invalid Startup.toml: {}", e.message())))?;

    if running.len() + startup.program.len() > BINDINGS {
        return Err(Error::invalid_argument("Dawn supervision port capacity exceeded".into()));
    }

    for StartupProgram { name } in startup.program {
        let process = launcher.launch_local(&name, &log).map_err(|error| error.context(format_args!("starting '{name}'")))?;
        running.push(Running { name, process });
    }
    write_both(&log, LogLevel::Info, "boot complete");

    manager::supervise(&handle, running, &log).await
}
