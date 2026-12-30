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

use std::sync::Arc;
use std::thread;
use vasync::Handle;
use vespertine_abi::tag::{
    CAP_READY,
    CAP_SERVICE_SERVE,
};
use vespertine_abi::{
    Delegation,
    LogLevel,
};
use vstd::log::SystemLog;
use vstd::portal::create_service_portal;
use vstd::prelude::*;
use vstd::ready;
use vsys::{
    sys_duplicate,
    sys_set_event,
};
use vsystem::supervise::{
    await_exit,
    await_ready,
};

use crate::boot::{
    BootCaps,
    BootVolumes,
    Running,
};
use crate::construct::Slot;
use crate::handle::Owned;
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
const MAX_STARTUP_PROGRAMS: usize = BINDINGS / 2;
const LAUNCH_STACK: usize = 1024 * 1024;
const SERVICE_MANAGER: &str = "svcmgr";

pub fn write_both(log: &SystemLog, log_level: LogLevel, message: &str) {
    let _ = log.log(log_level, message.as_bytes());
    println!("[{}] [dawn] {message}", log_level.as_str());
}

fn run() -> Result<(), Error> {
    let runtime = vasync::Runtime::new(BINDINGS)?;
    runtime.block_on(boot_system(runtime.handle().clone()))?
}

fn main() -> std::process::ExitCode { vstd::proc::finish(run()) }

async fn boot_system(handle: Handle) -> Result<(), Error> {
    let caps = BootCaps::take()?;
    let log = Arc::new(SystemLog::from_handle(sys_duplicate(caps.log, AccessRights::WRITE, AccessRights::new())?));
    let vol_inventory = vstd::volume::VolumeInventory::borrow_handle(caps.vol_inventory);
    let volumes = Arc::new(BootVolumes::discover(vol_inventory)?);

    let root = volumes.root();
    let view = Arc::new(boot::management_view(&caps, root.handle.id())?);
    let sysinfo = Owned::new(vol_inventory.create_system_info(root.info.attachment)?);
    boot::publish_kernel_objects(&caps, sysinfo.id())?;
    boot::create_device_classes(&view)?;

    for driver in drivers::start_drivers(&handle, &caps, &view, &log).await? {
        watch(&handle, &log, LogLevel::Info, driver);
    }

    let portal = Owned::from(create_service_portal().map_err(Error::from)?);
    let service_control = Arc::new(Owned::new(sys_duplicate(portal.id(), AccessRights::READ, AccessRights::new())?));
    let system = Arc::new(Launcher { adapters: Default::default(), log: log.clone(), caps, view, volumes, service_control, account: None });

    let manager = start_service_manager(&handle, &system, portal).await.map_err(|error| error.context("starting the service manager"))?;
    watch(&handle, &log, LogLevel::Error, manager);

    for program in on_thread(&handle, move || start_desktop(&system)).await? {
        watch(&handle, &log, LogLevel::Info, program);
    }
    write_both(&log, LogLevel::Info, "boot complete");

    std::future::pending().await
}

async fn start_service_manager(handle: &Handle, system: &Arc<Launcher>, portal: Owned) -> Result<Running, Error> {
    let (event, ready) = boot::readiness()?;
    let slot = |tag, handle| Slot {
        tag,
        handle,
        rights: AccessRights::MUTATE,
        descendant_rights: AccessRights::new(),
        delegation: Delegation::Local,
    };
    let offered = vec![slot(CAP_READY, ready), slot(CAP_SERVICE_SERVE, portal)];
    let launcher = system.clone();
    let process = on_thread(handle, move || launcher.launch_local(SERVICE_MANAGER, offered)).await?;
    await_ready(handle, &process, event.id()).await?;
    Ok(Running { name: SERVICE_MANAGER.into(), process })
}

fn start_desktop(system: &Launcher) -> Result<Vec<Running>, Error> {
    let account = issue::default_account(&system.view).map_err(|error| error.context("issuing the desktop account"))?;
    let launcher = Arc::new(system.for_account(account));

    let config = launcher.read("/System/Policy/Startup.toml")?;
    let startup: Startup =
        toml::from_str(&config).map_err(|e| Error::invalid_encoding(format!("invalid Startup.toml: {}", e.message())))?;

    if startup.program.len() > MAX_STARTUP_PROGRAMS {
        return Err(Error::invalid_argument(format!("Startup.toml lists more than {MAX_STARTUP_PROGRAMS} programs")));
    }

    let mut running = Vec::new();
    for StartupProgram { name } in startup.program {
        let process = launcher.launch_local(&name, Vec::new()).map_err(|error| error.context(format_args!("starting '{name}'")))?;
        running.push(Running { name, process });
    }
    Ok(running)
}

fn watch(handle: &Handle, log: &Arc<SystemLog>, level: LogLevel, child: Running) {
    let (waiting, log) = (handle.clone(), log.clone());
    handle.spawn(async move {
        let (level, message) = match await_exit(&waiting, &child.process).await {
            Ok(status) => (level, format!("'{}' terminated {status}", child.name)),
            Err(error) => (LogLevel::Error, format!("cannot watch '{}': {error:?}", child.name)),
        };
        write_both(&log, level, &message);
    });
}

async fn on_thread<T: Send + 'static>(handle: &Handle, work: impl FnOnce() -> Result<T, Error> + Send + 'static) -> Result<T, Error> {
    let (event, done) = boot::readiness()?;
    let worker = thread::Builder::new().stack_size(LAUNCH_STACK).spawn(move || {
        let result = work();
        sys_set_event(done.id(), ready::SIGNAL).expect("signalling a finished worker");
        result
    })?;
    handle.ready(event.id(), ready::SIGNAL).await?;
    worker.join().expect("Dawn worker panicked")
}
