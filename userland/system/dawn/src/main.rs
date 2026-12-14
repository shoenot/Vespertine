#![no_std]
#![no_main]

extern crate alloc;

mod boot;
mod construct;
mod elf;
mod handle;
mod issue;
mod launch;
mod plan;
mod session;

use alloc::format;
use alloc::vec::Vec;

use vespertine_abi::Signal;
use vespertine_abi::tag::CAP_LAUNCHER_CONNECT;
use vstd::fs::link_object;
use vstd::log::SystemLog;
use vstd::portal::create_portal;
use vstd::prelude::*;
use vstd::proc::Waiter;

use crate::boot::{
    BootCaps,
    PROVIDERS,
    Running,
};
use crate::launch::Launcher;

const PARK_NS: usize = 3_600_000_000_000;

#[vapp::main]
fn main() -> Result<(), Error> {
    let caps = BootCaps::take()?;
    let inventory = vstd::volume::VolumeInventory::borrow_handle(caps.inventory);
    let volumes = boot::BootVolumes::discover(inventory)?;

    let root = volumes.root();
    let view = boot::management_view(&caps, root.handle.id())?;
    let sysinfo = crate::handle::Owned::new(inventory.create_system_info(root.info.attachment)?);
    boot::publish_kernel_objects(&caps, sysinfo.id())?;

    let mut running = Vec::with_capacity(PROVIDERS.len() + 1);
    for provider in PROVIDERS {
        running.push(boot::start(&caps, &view, provider)?);
        println!("[INFO] [dawn] {} ready", provider.name);
    }

    let log = Arc::new(boot::connect_log(&view)?);
    let account = issue::default_account(&view).map_err(|error| error.context("issuing the desktop account"))?;
    let launcher = Arc::new(Launcher { caps, view, account, volumes });

    let (portal, accept) = create_portal(CAP_LAUNCHER_CONNECT, AccessRights::READ | AccessRights::WRITE)?;
    link_object(caps.service_publish, "Launcher", portal.handle()).map_err(|error| error.context("publishing /Services/Launcher"))?;
    drop(portal);

    let gloam = launcher.launch_local("gloam", &log).map_err(|error| error.context("launching Gloam"))?;
    running.push(Running { name: "gloam", process: gloam });
    log.info("dawn: boot complete")?;

    supervise(running, &accept, &launcher, &log)
}

/// serve launcher connections and record deaths. no restarts. never returns ok.
fn supervise(mut running: Vec<Running>, accept: &Socket, launcher: &Arc<Launcher>, log: &Arc<SystemLog>) -> Result<(), Error> {
    loop {
        let mut waiter = running
            .iter()
            .fold(Waiter::new().readable(accept.handle()), |waiter, child| waiter.on(child.process.handle(), Signal::TERMINATED));
        waiter.wait()?;

        if waiter.ready(0) {
            if let Err(error) = session::accept(accept, launcher.clone(), log.clone()) {
                let _ = log.write_string(format!("dawn: cannot start launcher session: {error:?}"));
            }
        }

        let mut index = 1;
        running.retain(|child| {
            let down = waiter.ready(index);
            index += 1;
            if down {
                let message = match child.process.info() {
                    Ok(info) => {
                        format!("dawn: provider '{}' terminated: {} (status {})", child.name, info.short_status(), info.status_code())
                    },
                    Err(error) => format!("dawn: provider '{}' terminated: {error:?}", child.name),
                };
                println!("[WARN] {message}");
                let _ = log.write_string(message);
            }
            !down
        });
    }
}
