mod blk;
mod mmio;
mod worker;

use std::ptr::{
    addr_of,
    addr_of_mut,
    read_volatile,
    write_volatile,
};
use std::thread;

use vdriver::take_device;
use vespertine_abi::InterruptConfig;
use vespertine_hw::blockdev::virtio::{
    BlkFeatures,
    VIRTIO_MSI_NO_VECTOR,
};
use vstd::log::SystemLog;
use vstd::{
    Error,
    StdResult,
};
use vsys::sys_get_cpu_count;
use vdriver::storage::serve_disk;

use crate::blk::{
    bind_queue_vector,
    negotiate_features,
    perform_handshake,
    read_geometry,
    vq_setup,
};
use crate::mmio::init_virtio;

const WORKER_STACK: usize = 64 * 1024;
const MAX_DEPTH: usize = 1024;

fn main() {
    let log = SystemLog::connect();
    if let Err(error) = run(&log) {
        fail(&log, &error);
    }
}

fn fail(log: &SystemLog, error: &Error) -> ! {
    let _ = log.error(&error.to_string());
    std::process::exit(1)
}

fn run(log: &SystemLog) -> StdResult<()> {
    let drv = init_virtio(take_device()?)?;
    let cfg = drv.common_cfg;
    let status_ptr = unsafe { addr_of_mut!((*cfg).device_status) };

    perform_handshake(&drv);
    let features = negotiate_features(&drv);
    let num_queues = unsafe {
        let status = read_volatile(status_ptr);
        write_volatile(status_ptr, status | 8); // write FEATURES_OK
        if read_volatile(status_ptr) & 8 == 0 {
            return Err(Error::io("device rejected the negotiated features".into()));
        }
        if features.contains(BlkFeatures::MQ) { read_volatile(addr_of!((*cfg).num_queues)) } else { 1 }
    };

    let cores = sys_get_cpu_count()?;
    let vectors = drv.device.configure_interrupts(InterruptConfig::Msix)?;
    unsafe { write_volatile(addr_of_mut!((*cfg).config_msix_vector), VIRTIO_MSI_NO_VECTOR) };

    let num_to_setup = usize::from(num_queues).min(cores).min(vectors);
    let queues = (0..num_to_setup).map(|i| vq_setup(&drv, i as u16)).collect::<StdResult<Vec<_>>>()?;
    let queue_size = queues.iter().map(|vq| vq.queue_size).min().ok_or_else(|| Error::io("no usable queues".into()))?;

    let mut config = read_geometry(&drv, features, queue_size).ok_or_else(|| Error::io("unusable disk geometry".into()))?;
    config.depth = (queues.len() * usize::from(queue_size)).min(MAX_DEPTH) as u32;

    let interrupts = (0..queues.len()).map(|i| bind_queue_vector(&drv, i, cores)).collect::<StdResult<Vec<_>>>()?;
    drv.device.set_bus_master(true)?;
    unsafe {
        let status = read_volatile(status_ptr);
        write_volatile(status_ptr, status | 4); // write DRIVER_OK
    }

    let queue = drv.device.create_block_queue(config)?;
    let disk = queue.disk()?;
    log.info(&format!("{} sectors, {} queues of {queue_size}", config.sectors, queues.len()))?;

    thread::scope(|scope| {
        for (vq, interrupt) in queues.into_iter().zip(interrupts) {
            let queue = &queue;
            let spawned = thread::Builder::new().stack_size(WORKER_STACK).spawn_scoped(scope, move || {
                if let Err(error) = worker::serve(vq, interrupt, queue) {
                    fail(log, &error);
                }
            });
            if let Err(error) = spawned {
                fail(log, &error.into());
            }
        }
        if let Err(error) = serve_disk(&disk, log) {
            fail(log, &error);
        }
    });
    Ok(())
}
