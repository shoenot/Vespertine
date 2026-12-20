#![no_std]
#![no_main]
extern crate alloc;

use alloc::string::ToString;

use vdriver::{event::{EventKind, EventLoop}, mmio::{Mmio, Reg, RegValue}};
use vespertine_abi::{DeviceCache, InterruptAffinity, InterruptConfig, ResourceKind};
use vstd::{Error, env, interrupt::Interrupt, log::SystemLog, misc::scaled_filesize, time::Time};
use alloc::format;
use vsys::NO_DEADLINE;

use crate::{nic::Nic, regs::*};

pub mod regs;
pub mod desc;
pub mod rx;
pub mod tx;
pub mod nic;

#[vapp::main]
fn main() {
    let log = SystemLog::connect();
    if let Err(error) = run(&log) {
        let message = error.to_string();
        log.error(&message).expect("could not print error to log");
        vsys::sys_terminate(1);
    }
}

fn run(log: &SystemLog) -> Result<(), Error> {
    let mut nic = Nic::create(log)?;

    let msi = InterruptConfig::Msi { vectors: 1, affinity: InterruptAffinity::Any };
    if nic.device.configure_interrupts(msi)? == 0 {
        return Err(Error::io("no MSI vector granted".into()));
    }

    let interrupt = nic.device.create_interrupt(0, InterruptAffinity::Any)?;

    let mut events = EventLoop::new(4)?;
    let irq = events.add_interrupt(interrupt)?;

    nic.device.set_bus_master(true)?;

    nic.unmask(Cause::LSC);
    nic.update_link()?;

    loop {
        for event in events.wait(NO_DEADLINE)? {
            match event.kind {
                EventKind::Interrupt(_) if event.token == irq => nic.handle_interrupt()?,
                EventKind::Retired => return Err(Error::io("interrupt source was destroyed".into())),
                other => log.warn(&format!("unexpected event: {other:?}"))?,
            }
        }
    }
}
