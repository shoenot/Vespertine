#![no_std]
#![no_main]
extern crate alloc;

use alloc::rc::Rc;
use alloc::string::ToString;

use vasync::interrupt::AsyncInterrupt;
use vasync::{
    Handle,
    Runtime,
};
use vdriver::network::{
    publish_link,
    serve,
};
use vespertine_abi::{
    InterruptAffinity,
    InterruptConfig,
};
use vstd::log::SystemLog;
use vstd::{
    Error,
    StdResult,
};

use crate::nic::Nic;

pub mod desc;
pub mod nic;
pub mod regs;
pub mod rx;
pub mod stats;
pub mod tx;

const PENDING_WAITS: usize = 16;

#[vapp::main]
fn main() {
    let log = Rc::new(SystemLog::connect());
    if let Err(error) = run(&log) {
        let _ = log.error(&error.to_string());
        vsys::sys_terminate(1);
    }
}

fn run(log: &Rc<SystemLog>) -> StdResult<()> {
    let runtime = Runtime::new(PENDING_WAITS)?;
    runtime.block_on(drive(runtime.handle().clone(), Rc::clone(log)))?
}

async fn drive(handle: Handle, log: Rc<SystemLog>) -> StdResult<()> {
    let mut nic = Nic::create(Rc::clone(&log), &handle).await?;

    let msi = InterruptConfig::Msi { vectors: 1, affinity: InterruptAffinity::Any };
    if nic.device.configure_interrupts(msi)? == 0 {
        return Err(Error::io("no MSI vector granted".into()));
    }
    let interrupt = AsyncInterrupt::new(nic.device.create_interrupt(0, InterruptAffinity::Any)?, &handle);

    nic.device.set_bus_master(true)?;
    nic.start();
    nic.update_link()?;

    let accept = publish_link(&handle)?;
    serve(&handle, &mut nic, &interrupt, &accept, &log).await
}
