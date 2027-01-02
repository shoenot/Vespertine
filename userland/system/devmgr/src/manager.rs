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
use vespertine_abi::{
    AccessRights as R,
    DeviceNodeFlags,
    DeviceNodeId,
    Signal,
};
use vespertine_hw::pci::class::pci_class_name;
use vstd::device::{
    Device,
    DeviceInventory,
    DeviceNode,
    DeviceNodeExt,
};
use vstd::fs::{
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
use vsystem::device::{
    DeviceOperation,
    DeviceState,
    DeviceSummary,
    OperateRequest,
    Operation,
};
use vsystem::rpc::Failure;
use vsystem::service::{
    INTERNAL_ERROR,
    NOT_FOUND,
    Outcome,
    REFUSED,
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
use crate::{
    pci,
    report_error,
};
use vasync::AsyncRead;
use vasync::socket::AsyncSocket;
use vespertine_abi::tag::CAP_DRIVER_SOURCE;
use vstd::portal;
use vstd::socket::Socket;

const NS_PER_MS: u64 = 1_000_000;
const RESET_POLL_NS: u64 = 50 * NS_PER_MS;
const RESET_TIMEOUT: Duration = Duration::from_secs(5);
const RELOAD_DELAY_NS: u64 = 1_000 * NS_PER_MS;
const MAX_RELOADS: u32 = 5;

pub struct Manager {
    handle: Handle,
    log: Rc<SystemLog>,
    inventory: DeviceInventory,
    drivers: RefCell<Vec<Driver>>,
    /// unloaded and failed devices stay here, so only a load starts them again
    devices: RefCell<BTreeMap<DeviceNodeId, Rc<ManagedDevice>>>,
}

impl Manager {
    pub fn new(handle: Handle, log: Rc<SystemLog>, inventory: DeviceInventory) -> Self {
        Self { handle, log, inventory, drivers: RefCell::default(), devices: RefCell::default() }
    }

    pub async fn run(self: Rc<Self>) -> StdResult<()> {
        let grant = env::capability(CAP_DRIVER_SOURCE).ok_or_else(|| Error::access_denied("no driver source".into()))?;
        let session = portal::connect(grant.id, CAP_DRIVER_SOURCE, R::READ | R::WRITE)?;
        let session = AsyncSocket::new(Socket::from_handle(session.into_id()), &self.handle);
        ready::announce()?;

        let listing = R::TRAVERSE | R::LIST;
        for source in 0.. {
            let mut offer = [0; 8];
            session.read_exact(&mut offer).await?;
            let offer = u64::from_le_bytes(offer) as usize;
            let directory = portal::accept_handle_with_descendants(session.socket().handle(), offer, listing, listing | R::READ)?;

            let manager = self.clone();
            self.handle.spawn(async move {
                if let Err(error) = manager.watch_drivers(source, &directory).await {
                    report_error(&manager.log, "watching drivers", &error);
                }
            });
        }
        Ok(())
    }

    async fn watch_drivers(self: &Rc<Self>, source: usize, directory: &vstd::Handle) -> StdResult<()> {
        let installed = watch(directory.id())?;
        let mut reloads = 0;
        loop {
            let found = definition::load_all(source, directory.id(), installed.id(), &self.log)?;
            {
                let mut drivers = self.drivers.borrow_mut();
                drivers.retain(|driver| driver.source != source);
                drivers.extend(found.drivers);
                drivers.sort_by_key(|driver| driver.source);
            }
            self.claim_devices()?;

            let changed = async { self.handle.ready(installed.id(), Signal::READABLE).await.map(|()| true) };
            let changed = if found.incomplete && reloads < MAX_RELOADS {
                race(changed, async { self.handle.sleep(RELOAD_DELAY_NS).await.map(|()| false) }).await?
            } else {
                changed.await?
            };
            reloads = if changed { 0 } else { reloads + 1 };
        }
    }

    pub fn list(&self) -> StdResult<Vec<DeviceSummary>> {
        let mut devices: Vec<_> = self.inventory.nodes()?.iter().filter_map(|node| self.summary(node)).collect();
        devices.sort_by(|a, b| (a.entry.is_empty(), &a.address).cmp(&(b.entry.is_empty(), &b.address)));
        Ok(devices)
    }

    pub async fn operate(self: &Rc<Self>, request: &OperateRequest) -> Result<DeviceOperation, Failure> {
        let (address, managed) = self.target(request)?;
        let report = managed.request(request.operation, request.wait).await;
        Ok(DeviceOperation {
            address,
            entry: managed.path(),
            operation: request.operation,
            outcome: report.outcome,
            current: report.current,
            detail: report.detail,
        })
    }

    fn summary(&self, node: &DeviceNode) -> Option<DeviceSummary> {
        let (vendor, product) = node.pci_ids()?;
        let (class, subclass, interface) = node.pci_class()?;
        let mut summary = DeviceSummary {
            node: node.id,
            bus: "pci".into(),
            address: pci::address(node)?,
            kind: pci_class_name(class, subclass, interface).into(),
            class: u32::from_be_bytes([0, class, subclass, interface]),
            vendor,
            product,
            driver: String::new(),
            pid: String::new(),
            state: DeviceState::NoDriver,
            entry: String::new(),
            detail: String::new(),
        };
        if let Some(managed) = self.devices.borrow().get(&node.id) {
            summary.driver = managed.driver.clone();
            summary.pid = managed.pid().map(|pid| pid.to_string()).unwrap_or_default();
            summary.state = managed.state();
            summary.entry = managed.path();
            summary.detail = managed.error();
        } else if node.flags.contains(DeviceNodeFlags::KERNEL_OWNED) {
            summary.driver = "kernel".into();
            summary.state = DeviceState::InUse;
        } else if let Some(driver) = self.drivers.borrow().iter().find(|driver| driver.supports(vendor, product)) {
            summary.driver = driver.name.clone();
            summary.state = DeviceState::InUse;
        }
        Some(summary)
    }

    fn target(self: &Rc<Self>, request: &OperateRequest) -> Result<(String, Rc<ManagedDevice>), Failure> {
        let nodes = self.inventory.nodes().map_err(|error| Failure::new(INTERNAL_ERROR, error))?;
        let unknown = || Failure { code: NOT_FOUND, message: format!("no device {:#x}", request.node.0) };
        let node = nodes.iter().find(|node| node.id == request.node).ok_or_else(unknown)?;
        let summary = self.summary(node).ok_or_else(unknown)?;

        let managed = self.devices.borrow().get(&node.id).cloned();
        if let Some(managed) = managed {
            return Ok((summary.address, managed));
        }
        let refused = |message| Failure { code: REFUSED, message };
        if node.flags.contains(DeviceNodeFlags::KERNEL_OWNED) {
            return Err(refused(format!("{} is used by the kernel", summary.address)));
        }
        if request.operation == Operation::Unload {
            return Err(refused(format!("{} is not managed by the device manager", summary.address)));
        }

        let drivers = self.drivers.borrow();
        let driver = node
            .pci_ids()
            .and_then(|(vendor, product)| drivers.iter().find(|driver| driver.supports(vendor, product)))
            .ok_or_else(|| refused(format!("no installed driver supports {:04x}:{:04x}", summary.vendor, summary.product)))?;
        let managed = self.claim(node.id, driver).map_err(|error| Failure::new(REFUSED, error))?;
        Ok((summary.address, managed))
    }

    fn claim_devices(self: &Rc<Self>) -> StdResult<()> {
        let drivers = self.drivers.borrow();
        for node in self.inventory.nodes()? {
            if node.flags.contains(DeviceNodeFlags::KERNEL_OWNED) || self.devices.borrow().contains_key(&node.id) {
                continue;
            }
            let Some((vendor, device)) = node.pci_ids() else { continue };
            let Some(driver) = drivers.iter().find(|driver| driver.supports(vendor, device)) else { continue };
            let label = format!("{} for {vendor:04x}:{device:04x}", driver.name);
            match self.claim(node.id, driver) {
                Ok(_) => {},
                Err(error) if error.kind == ErrorKind::ResourceBusy => {
                    let _ = self.log.info(&format!("{label}: the device is already in use"));
                },
                Err(error) => report_error(&self.log, &label, &error),
            }
        }
        Ok(())
    }

    fn claim(self: &Rc<Self>, node: DeviceNodeId, driver: &Driver) -> StdResult<Rc<ManagedDevice>> {
        let device = self.inventory.acquire(node).map_err(|error| error.context("acquiring the device"))?;
        let managed = Rc::new(ManagedDevice::new(node, driver, self.free_entry(driver.class)?)?);
        self.devices.borrow_mut().insert(node, managed.clone());

        let (manager, supervised) = (self.clone(), managed.clone());
        self.handle.spawn(async move { manager.supervise(&supervised, device).await });
        Ok(managed)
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
        let mut device = Some(device);
        let mut backoff = Backoff::default();
        let mut command = None;

        loop {
            while command == Some(Operation::Unload) {
                self.withdraw(managed, &label);
                managed.enter(DeviceState::Unloaded);
                managed.finish(Outcome::Completed, "");
                command = Some(managed.commands.take().await);
            }
            if command.is_some() {
                backoff.reset();
            }

            let started = Instant::now();
            let error = match self.drive(managed, device.take(), &label).await {
                Ok(operation) => {
                    command = Some(operation);
                    continue;
                },
                Err(error) => error,
            };

            backoff.failed_after(started.elapsed());
            let gave_up = backoff.exhausted();
            managed.fail(if gave_up { DeviceState::Failed } else { DeviceState::Restarting }, &error.to_string());
            let _ = self.log.warn(&format!("{label}: {error:?}"));

            command = if gave_up {
                self.withdraw(managed, &label);
                let _ = self.log.error(&format!("{label} keeps failing, giving up"));
                Some(managed.commands.take().await)
            } else {
                managed.unless_commanded(self.handle.sleep(backoff.delay_ns())).await.err()
            };
        }
    }

    /// runs one driver process until it fails or a command replaces it
    async fn drive(&self, managed: &ManagedDevice, device: Option<Device>, label: &str) -> StdResult<Operation> {
        managed.enter(DeviceState::Starting);
        managed.accept_clients()?;
        let device = match device {
            Some(device) => device,
            None => match managed.unless_commanded(self.reacquire(managed.node)).await {
                Ok(device) => device.map_err(|error| error.context("acquiring the device"))?,
                Err(operation) => return Ok(operation),
            },
        };
        let child = managed.launch(device).map_err(|error| error.context("launching"))?;
        managed.set_pid(child.process.info().ok().map(|info| info.pid));

        let ended = managed.unless_commanded(self.serve(managed, &child, label)).await;
        if ended.is_err() {
            managed.enter(DeviceState::Stopping);
            self.withdraw(managed, label);
        }
        terminate(&self.handle, &child.process).await?;
        managed.set_pid(None);

        match managed.commands.try_take() {
            Some(newer) => Ok(newer),
            None => match ended {
                Ok(error) => Err(error),
                Err(operation) => Ok(operation),
            },
        }
    }

    async fn serve(&self, managed: &ManagedDevice, child: &Child, label: &str) -> Error {
        if let Err(error) = await_ready(&self.handle, &child.process, child.ready.handle()).await {
            return error;
        }
        let exited = async {
            let status = await_exit(&self.handle, &child.process).await?;
            Err(Error::application(format!("terminated {status}")))
        };
        if let Err(error) = race(exited, managed.publish(&self.handle)).await {
            return error.context("publishing");
        }
        managed.enter(DeviceState::Running);
        managed.finish(Outcome::Completed, "");
        let _ = self.log.info(&format!("{label} ready"));
        match await_exit(&self.handle, &child.process).await {
            Ok(status) => Error::application(format!("terminated {status}")),
            Err(error) => error,
        }
    }

    fn withdraw(&self, managed: &ManagedDevice, label: &str) {
        if let Err(error) = managed.withdraw() {
            report_error(&self.log, &format!("withdrawing {label}"), &error);
        }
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
