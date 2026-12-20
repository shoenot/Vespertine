#![no_std]
#![no_main]
extern crate alloc;

use alloc::string::ToString;

use vdriver::mmio::Mmio;
use vespertine_abi::{DeviceCache, ResourceKind};
use vstd::{Error, env, log::SystemLog, time::Time};
use alloc::format;

use crate::regs::*;

pub mod regs;
pub mod desc;
pub mod rx;
pub mod tx;

#[vapp::main]
fn main() {
    let log = SystemLog::connect();
    if let Err(error) = run(&log) {
        let message = error.to_string();
        log.error(&format!("{}", message)).expect("could not print error to log");
        vsys::sys_terminate(1);
    }
}

fn run(log: &SystemLog) -> Result<(), Error> {
    let dev = vdriver::take_device()?;
    let info = dev.info()?;
    for (i, resource) in info.resources.iter().enumerate() {
        match resource.kind {
            ResourceKind::ABSENT => {},
            ResourceKind::MEMORY => log.info(&format!("BAR{}: Memory, size: {} KiB", i, resource.size / 1024))?,
            ResourceKind::IO => log.info(&format!("BAR{}: I/O, size: {} KiB", i, resource.size / 1024))?,
            _ => log.warn("unknown resourcekind found")?,
        }
    }
    if info.msi_vectors > 0 { 
        log.info(&format!("{} MSI vectors", info.msi_vectors))?;
    } else {
        log.error("zero MSI vectors!")?;
    }
    log.info(&format!("{} MSI-X vectors", info.msix_vectors))?;

    let mmio = Mmio::new(&dev, 0, DeviceCache::Uncached)?;
    reset(&mmio)?;
    Ok(())
}

fn reset(mmio: &Mmio) -> Result<(), Error> {
    mmio.write(IMC, u32::MAX);
    mmio.write(RCTL, 0);
    mmio.write(TCTL, Tctl::PSP.bits());
    let _ = mmio.read(STATUS);
    Time::sleep_ms(10);

    mmio.modify(CTRL, |ctrl| ctrl | Ctrl::RST.bits());
    Time::sleep_ms(1);

    mmio.poll(CTRL, 1_000_000, 50 * 1_000_000, |ctrl| ctrl & Ctrl::RST.bits() == 0)
        .map_err(|error| error.context("reset didn't complete"))?;
    mmio.poll(EECD, 1_000_000, 50 * 1_000_000, |eecd| eecd & Eecd::AUTO_RD.bits() != 0)
        .map_err(|error| error.context("NVM auto-read didn't complete"))?;

    mmio.write(IMC, u32::MAX);
    let _ = mmio.read(ICR);
    Ok(())
}
