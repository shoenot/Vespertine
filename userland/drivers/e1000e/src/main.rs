#![no_std]
#![no_main]
extern crate alloc;

use core::cell::RefCell;

use alloc::{rc::Rc, string::ToString};

use vasync::{Handle, Runtime, interrupt::AsyncInterrupt};
use vespertine_abi::{InterruptAffinity, InterruptConfig};
use vstd::{Error, StdResult, log::SystemLog};
use alloc::format;

use crate::{nic::Nic, regs::*};

pub mod regs;
pub mod desc;
pub mod rx;
pub mod tx;
pub mod nic;
pub mod stats;

const STATS_INTERVAL_NS: u64 = 2_000_000_000;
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

    let nic = Rc::new(RefCell::new(nic));
    handle.spawn(accumulate_stats(handle.clone(), Rc::clone(&nic), Rc::clone(&log)));

    let mut arp_sent = false;
    loop {
        {
            let mut nic = nic.borrow_mut();
            if !arp_sent && nic.link_state.is_some() {
                let frame = arp_request(nic.mac_address);
                nic.send(&frame)?;
                log.info("tx: ARP request for 10.0.2.2")?;
                arp_sent = true;
            }
        }
        interrupt.wait().await?;
        nic.borrow_mut().handle_interrupt()?;
    }
}

async fn accumulate_stats(handle: Handle, nic: Rc<RefCell<Nic>>, log: Rc<SystemLog>) {
    loop {
        if let Err(error) = handle.sleep(STATS_INTERVAL_NS).await {
            let _ = log.error(&format!("stats timer stopped: {error}"));
            return;
        }
        nic.borrow_mut().accumulate_stats();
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
