#![feature(vespertine_ext)]
mod control;
mod definition;
mod device;
mod manager;
mod pci;

use std::rc::Rc;

use vasync::Runtime;
use vespertine_abi::tag::CAP_BOOT_DEVICE_INVENTORY;
use vstd::device::DeviceInventory;
use vstd::log::SystemLog;
use vstd::{
    Error,
    StdResult,
    env,
};

use crate::manager::Manager;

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
    let grant = env::capability(CAP_BOOT_DEVICE_INVENTORY).ok_or_else(|| Error::access_denied("no device inventory".into()))?;
    let runtime = Runtime::new(PENDING_WAITS)?;
    let manager = Rc::new(Manager::new(runtime.handle().clone(), log.clone(), DeviceInventory::borrow_handle(grant.id)));
    control::serve(runtime.handle(), manager.clone(), log.clone())?;
    runtime.block_on(manager.run())?
}
