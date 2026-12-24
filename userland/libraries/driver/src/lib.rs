#![no_std]
extern crate alloc;

pub mod dma;
pub mod mmio;
pub mod network;

use core::sync::atomic::{
    AtomicBool,
    Ordering,
};

use vespertine_abi::tag::CAP_DRIVER_DEVICE;
use vstd::device::Device;
use vstd::{
    Error,
    StdResult,
    env,
};

static DEVICE_TAKEN: AtomicBool = AtomicBool::new(false);

/// the device this driver was launched for. ownership moves to the caller
pub fn take_device() -> StdResult<Device> {
    if DEVICE_TAKEN.swap(true, Ordering::AcqRel) {
        return Err(Error::resource_busy("device already taken".into()));
    }
    let grant = env::capability(CAP_DRIVER_DEVICE).ok_or_else(|| Error::not_found("launched without a device capability".into()))?;
    Ok(Device::from_handle(grant.id))
}
