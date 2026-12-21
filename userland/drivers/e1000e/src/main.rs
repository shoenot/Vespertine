#![no_std]
#![no_main]
extern crate alloc;

use alloc::string::ToString;

use vdriver::{event::{EventKind, EventLoop}, mmio::{Mmio, Reg, RegValue}};
use vespertine_abi::{DeviceCache, InterruptAffinity, InterruptConfig, ResourceKind};
use vstd::{Error, env, interrupt::Interrupt, log::SystemLog, misc::scaled_filesize, time::{Time, get_monotonic_time}};
use alloc::format;
use vsys::NO_DEADLINE;

use crate::{nic::Nic, regs::*};

pub mod regs;
pub mod desc;
pub mod rx;
pub mod tx;
pub mod nic;
pub mod stats;

const STATS_INTERVAL_NS: u64 = 2_000_000_000;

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
    nic.start();
    nic.update_link()?;
    let mut arp_sent = false;

    let mut next_stats = get_monotonic_time()? as u64 + STATS_INTERVAL_NS;
    loop {
        if !arp_sent && nic.link_state.is_some() {
            nic.send(&arp_request(nic.mac_address))?;
            log.info("tx: ARP request for 10.0.2.2")?;
            arp_sent = true;
        }
        for event in events.wait(next_stats)? {
            match event.kind {
                EventKind::Interrupt(_) if event.token == irq => nic.handle_interrupt()?,
                EventKind::Retired => return Err(Error::io("interrupt source was destroyed".into())),
                other => log.warn(&format!("unexpected event: {other:?}"))?,
            }
        }
        let now = get_monotonic_time()? as u64;
        if now >= next_stats {
            nic.accumulate_stats();
            next_stats = now + STATS_INTERVAL_NS;
        }
    }
}

/// who-has 10.0.2.2, tell 10.0.2.15
fn arp_request(mac: MacAddress) -> [u8; 42] {
    let mut frame = [0u8; 42];
    frame[0..6].copy_from_slice(&[0xFF; 6]);            // destination: broadcast
    frame[6..12].copy_from_slice(&mac.0);               // source
    frame[12..14].copy_from_slice(&0x0806u16.to_be_bytes()); // ethertype ARP
    frame[14..16].copy_from_slice(&1u16.to_be_bytes());      // htype ethernet
    frame[16..18].copy_from_slice(&0x0800u16.to_be_bytes()); // ptype IPv4
    frame[18] = 6;                                       // hlen
    frame[19] = 4;                                       // plen
    frame[20..22].copy_from_slice(&1u16.to_be_bytes());      // oper request
    frame[22..28].copy_from_slice(&mac.0);              // sender MAC
    frame[28..32].copy_from_slice(&[10, 0, 2, 15]);     // sender IP
    // 32..38 target MAC stays zero
    frame[38..42].copy_from_slice(&[10, 0, 2, 2]);      // target IP
    frame
}
