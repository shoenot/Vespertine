use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::{
    Duration,
    Instant,
};

use vasync::{
    Handle,
    race,
};
use vconfig::drivers::DeviceClass;
use vconfig::programs::DRIVERS;
use vespertine_abi::{
    AccessRights as R,
    DeviceNodeFlags,
    DeviceNodeId,
    Signal,
};
use vstd::device::{
    Device,
    DeviceInventory,
    DeviceNodeExt,
};
use vstd::fs::{
    open_directory_from,
    read_dir,
    watch,
};
use vstd::log::SystemLog;
use vstd::{
    Error,
    ErrorKind,
    StdResult,
    env,
    ready,
};
use vsystem::supervise::{
    Backoff,
    await_exit,
    await_ready,
    terminate,
};

use crate::definition::{
    self,
    Driver,
};
use crate::device::{
    Child,
    ManagedDevice,
    open_class,
};
use crate::report_error;

const NS_PER_MS: u64 = 1_000_000;
const RESET_POLL_NS: u64 = 50 * NS_PER_MS;
const RESET_TIMEOUT: Duration = Duration::from_secs(5);
const RELOAD_DELAY_NS: u64 = 1_000 * NS_PER_MS;
const MAX_RELOADS: u32 = 5;

pub struct Manager {
    handle: Handle,
    log: Rc<SystemLog>,
    inventory: DeviceInventory,
    /// a device whose driver failed for good stays here, so nothing claims it again
    devices: RefCell<BTreeMap<DeviceNodeId, Rc<ManagedDevice>>>,
}

impl Manager {
    pub fn new(handle: Handle, log: Rc<SystemLog>, inventory: DeviceInventory) -> Self {
        Self { handle, log, inventory, devices: RefCell::default() }
    }

    pub async fn run(self: Rc<Self>) -> StdResult<()> {
        let directory = vstd::Handle::from_id(open_directory_from(DRIVERS, env::root(), env::cwd(), R::TRAVERSE | R::LIST, R::new())?);
        let installed = watch(directory.id())?;
        ready::announce()?;

        let mut reloads = 0;
        loop {
            let found = definition::load_all(installed.id(), &self.log)?;
            self.claim_devices(&found.drivers)?;

            let changed = async { self.handle.ready(installed.id(), Signal::READABLE).await.map(|()| true) };
            let changed = if found.incomplete && reloads < MAX_RELOADS {
                race(changed, async { self.handle.sleep(RELOAD_DELAY_NS).await.map(|()| false) }).await?
            } else {
                changed.await?
            };
            reloads = if changed { 0 } else { reloads + 1 };
        }
    }

    fn claim_devices(self: &Rc<Self>, drivers: &[Driver]) -> StdResult<()> {
        for node in self.inventory.nodes()? {
            if node.flags.contains(DeviceNodeFlags::KERNEL_OWNED) || self.devices.borrow().contains_key(&node.id) {
                continue;
            }
            let Some((vendor, device)) = node.pci_ids() else { continue };
            let Some(driver) = drivers.iter().find(|driver| driver.supports(vendor, device)) else { continue };
            if let Err(error) = self.claim(node.id, driver) {
                report_error(&self.log, &format!("{} for {vendor:04x}:{device:04x}", driver.name), &error);
            }
        }
        Ok(())
    }

    fn claim(self: &Rc<Self>, node: DeviceNodeId, driver: &Driver) -> StdResult<()> {
        let device = self.inventory.acquire(node).map_err(|error| error.context("acquiring the device"))?;
        let managed = Rc::new(ManagedDevice::new(node, driver, self.free_entry(driver.class)?)?);
        self.devices.borrow_mut().insert(node, managed.clone());

        let manager = self.clone();
        self.handle.spawn(async move { manager.supervise(&managed, device).await });
        Ok(())
    }

    /// the lowest number that is neither published nor reserved
    fn free_entry(&self, class: DeviceClass) -> StdResult<String> {
        let directory = open_class(class)?;
        let mut taken = Vec::new();
        for entry in read_dir(directory.id())? {
            taken.push(entry?.name);
        }
        taken.extend(self.devices.borrow().values().filter(|device| device.class == class).map(|device| device.entry.clone()));

        let mut number = 0;
        loop {
            let name = format!("{}{number}", class.entry_prefix());
            if !taken.contains(&name) {
                return Ok(name);
            }
            number += 1;
        }
    }

    async fn supervise(&self, managed: &ManagedDevice, device: Device) {
        let label = format!("{} ({})", managed.driver, managed.entry);
        let mut device: StdResult<Device> = Ok(device);
        let mut backoff = Backoff::default();

        loop {
            let started = Instant::now();
            let error = match device {
                Ok(device) => self.drive(managed, device, &label).await,
                Err(error) => error,
            };
            backoff.failed_after(started.elapsed());
            let _ = self.log.warn(&format!("{label}: {error:?}"));
            if backoff.exhausted() {
                break;
            }
            device = match self.handle.sleep(backoff.delay_ns()).await {
                Ok(()) => self.reacquire(managed.node).await,
                Err(error) => Err(error),
            };
        }

        let _ = self.log.error(&format!("{label} keeps failing, giving up"));
        if let Err(error) = managed.withdraw() {
            report_error(&self.log, &format!("withdrawing {label}"), &error);
        }
    }

    /// runs one driver process and returns why it ended
    async fn drive(&self, managed: &ManagedDevice, device: Device, label: &str) -> Error {
        let child = match managed.launch(device) {
            Ok(child) => child,
            Err(error) => return error.context("launching"),
        };
        let ended = self.serve(managed, &child, label).await;
        if let Err(error) = terminate(&self.handle, &child.process).await {
            report_error(&self.log, &format!("stopping {label}"), &error);
        }
        match ended {
            Ok(status) => Error::application(format!("terminated {status}")),
            Err(error) => error,
        }
    }

    async fn serve(&self, managed: &ManagedDevice, child: &Child, label: &str) -> StdResult<String> {
        await_ready(&self.handle, &child.process, child.ready.handle()).await?;
        managed.publish().map_err(|error| error.context("publishing"))?;
        let _ = self.log.info(&format!("{label} ready"));
        await_exit(&self.handle, &child.process).await
    }

    /// the kernel resets a device after its driver exits, and it stays busy until that is done
    async fn reacquire(&self, node: DeviceNodeId) -> StdResult<Device> {
        let started = Instant::now();
        loop {
            match self.inventory.acquire(node) {
                Err(error) if error.kind == ErrorKind::ResourceBusy && started.elapsed() < RESET_TIMEOUT => {
                    self.handle.sleep(RESET_POLL_NS).await?;
                },
                result => return result,
            }
        }
    }
}
