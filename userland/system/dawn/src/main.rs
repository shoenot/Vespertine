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
use vespertine_abi::Signal;
use vstd::log::SystemLog;
use vstd::prelude::*;
use vstd::proc::Waiter;

use crate::boot::{
    BootCaps,
    NETWORK,
    PROVIDERS,
    Running,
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

fn main() -> std::process::ExitCode { vstd::proc::finish(run()) }

fn run() -> Result<(), Error> {
    let caps = BootCaps::take()?;
    let vol_inventory = vstd::volume::VolumeInventory::borrow_handle(caps.vol_inventory);
    let volumes = boot::BootVolumes::discover(vol_inventory)?;

    let root = volumes.root();
    let view = boot::management_view(&caps, root.handle.id())?;
    let sysinfo = crate::handle::Owned::new(vol_inventory.create_system_info(root.info.attachment)?);
    boot::publish_kernel_objects(&caps, sysinfo.id())?;

    let mut running = Vec::with_capacity(PROVIDERS.len() + 1);
    for provider in PROVIDERS {
        running.push(boot::start(&caps, &view, provider)?);
        println!("[INFO] [dawn] {} ready", provider.name);
    }

    let log = Arc::new(boot::connect_log(&view)?);
    let drivers = drivers::start_drivers(&caps, &view, &log)?;
    let networked = !drivers.is_empty();
    running.extend(drivers);
    if networked {
        match boot::start(&caps, &view, &NETWORK) {
            Ok(process) => {
                running.push(process);
                println!("[INFO] [dawn] {} ready", NETWORK.name);
            },
            Err(error) => {
                let message = format!("dawn: {error:?}");
                println!("[WARN] {message}");
                let _ = log.warn(&message);
            },
        }
    }
    let account = issue::default_account(&view).map_err(|error| error.context("issuing the desktop account"))?;
    let launcher = Arc::new(Launcher { caps, view, account, volumes, log: log.clone(), adapters: Default::default() });

    let config = launcher.read("/System/Policy/Startup.toml")?;
    let startup: Startup =
        toml::from_str(&config).map_err(|e| Error::invalid_encoding(format!("invalid Startup.toml: {}", e.message())))?;
    if startup.program.len() + running.len() > 64 {
        return Err(Error::invalid_argument("too many programs to supervise".into()));
    }
    for StartupProgram { name } in startup.program {
        let process = launcher.launch_local(&name, &log).map_err(|error| error.context(format_args!("starting '{name}'")))?;
        running.push(Running { name, process });
    }
    log.info("dawn: boot complete")?;

    supervise(running, &log)
}

/// Record provider deaths. Private launch portals have their own readers.
fn supervise(mut running: Vec<Running>, log: &Arc<SystemLog>) -> Result<(), Error> {
    loop {
        if running.is_empty() {
            return Err(Error::application("all supervised processes exited".into()));
        }
        let mut waiter = running.iter().fold(Waiter::new(), |waiter, child| waiter.on(child.process.handle(), Signal::TERMINATED));
        waiter.wait()?;

        let mut index = 0;
        running.retain(|child| {
            let down = waiter.ready(index);
            index += 1;
            if down {
                let message = match child.process.info() {
                    Ok(info) => {
                        format!(
                            "dawn: supervised process '{}' terminated: {} (status {})",
                            child.name,
                            info.short_status(),
                            info.status_code()
                        )
                    },
                    Err(error) => format!("dawn: supervised process '{}' terminated: {error:?}", child.name),
                };
                println!("[WARN] {message}");
                let _ = log.write_string(message);
            }
            !down
        });
    }
}
