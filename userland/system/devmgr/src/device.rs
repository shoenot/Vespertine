use std::cell::{
    Cell,
    RefCell,
};
use std::future::Future;
use std::rc::Rc;

use vasync::race;
use vconfig::drivers::DeviceClass;
use vespertine_abi::tag::{
    CAP_DRIVER_DEVICE,
    CAP_READY,
    CAP_SERVICE_SERVE,
};
use vespertine_abi::{
    AccessRights as R,
    DeviceNodeId,
};
use vstd::device::Device;
use vstd::event::Event;
use vstd::exec::{
    Exec,
    Program,
    Resume,
};
use vstd::fs::{
    link_object,
    open_directory_from,
    unlink_object,
};
use vstd::portal::{
    create_service_portal,
    set_activatable,
};
use vstd::{
    Handle,
    Process,
    StdResult,
    env,
};
use vsys::sys_duplicate;
use vsystem::device::{
    DeviceState,
    Operation,
};
use vsystem::mailbox::Mailbox;
use vsystem::service::Outcome;

use crate::definition::Driver;

pub struct Child {
    pub process: Process,
    pub ready: Event,
}

#[derive(Clone)]
pub struct Report {
    pub outcome: Outcome,
    pub current: DeviceState,
    pub detail: String,
}

pub struct ManagedDevice {
    pub node: DeviceNodeId,
    pub driver: String,
    pub class: DeviceClass,
    /// its name in the class directory, reserved while this record exists
    pub entry: String,
    bundle: String,
    portal: Handle,
    published: Cell<bool>,
    pub commands: Mailbox<Operation>,
    state: Cell<DeviceState>,
    pid: Cell<Option<usize>>,
    error: RefCell<String>,
    underway: Cell<Option<Operation>>,
    waiting: RefCell<Vec<Rc<Mailbox<Report>>>>,
}

pub fn open_class(class: DeviceClass) -> StdResult<Handle> {
    let path = format!("/Devices/{}", class.directory());
    let rights = R::TRAVERSE | R::LIST | R::CREATE | R::REMOVE;
    Ok(Handle::from_id(open_directory_from(&path, env::root(), env::cwd(), rights, R::new())?))
}

impl ManagedDevice {
    pub fn new(node: DeviceNodeId, driver: &Driver, entry: String) -> StdResult<Self> {
        let portal = create_service_portal()?;
        Ok(Self {
            node,
            driver: driver.name.clone(),
            class: driver.class,
            entry,
            bundle: driver.bundle.clone(),
            portal,
            published: Cell::new(false),
            commands: Mailbox::new(),
            state: Cell::new(DeviceState::Starting),
            pid: Cell::new(None),
            error: RefCell::default(),
            underway: Cell::new(Some(Operation::Load)),
            waiting: RefCell::default(),
        })
    }

    /// takes the device by value: it is only released once no handle to it is left
    pub fn launch(&self, device: Device) -> StdResult<Child> {
        let ready = Event::create()?;
        let process = Exec::new(Program::System(&self.bundle))
            .inherit_sink()
            .inherit_report()
            .offer(CAP_DRIVER_DEVICE, &device, R::READ | R::WRITE | R::MUTATE)
            .offer(CAP_SERVICE_SERVE, &self.portal, R::MUTATE)
            .offer(CAP_READY, &ready, R::MUTATE)
            .launch(Resume::Normal)?;
        Ok(Child { process, ready })
    }

    pub fn accept_clients(&self) -> StdResult<()> { Ok(set_activatable(self.portal.id(), true)?) }

    pub fn publish(&self) -> StdResult<()> {
        if self.published.get() {
            return Ok(());
        }
        let connect_only = Handle::from_id(sys_duplicate(self.portal.id(), R::READ, R::new())?);
        link_object(open_class(self.class)?.id(), &self.entry, connect_only.id())?;
        self.published.set(true);
        Ok(())
    }

    /// removes the name and fails waiting clients
    pub fn withdraw(&self) -> StdResult<()> {
        set_activatable(self.portal.id(), false)?;
        if self.published.replace(false) {
            unlink_object(open_class(self.class)?.id(), &self.entry)?;
        }
        Ok(())
    }

    /// below /Devices
    pub fn path(&self) -> String { format!("{}/{}", self.class.directory(), self.entry) }

    pub fn state(&self) -> DeviceState { self.state.get() }

    pub fn pid(&self) -> Option<usize> { self.pid.get() }

    pub fn set_pid(&self, pid: Option<usize>) { self.pid.set(pid); }

    /// why the driver last failed, until it runs again or is unloaded
    pub fn error(&self) -> String { self.error.borrow().clone() }

    pub fn enter(&self, state: DeviceState) {
        self.state.set(state);
        match state {
            DeviceState::Starting if self.underway.get().is_none() => self.underway.set(Some(Operation::Load)),
            DeviceState::Running | DeviceState::Unloaded => self.error.borrow_mut().clear(),
            _ => {},
        }
    }

    pub fn fail(&self, state: DeviceState, error: &str) {
        self.enter(state);
        self.error.replace(error.into());
        self.finish(Outcome::Failed, error);
    }

    pub fn finish(&self, outcome: Outcome, detail: &str) {
        self.underway.set(None);
        let report = Report { outcome, current: self.state.get(), detail: detail.into() };
        for waiter in self.waiting.take() {
            waiter.put(report.clone());
        }
    }

    pub async fn unless_commanded<T>(&self, work: impl Future<Output = T>) -> Result<T, Operation> {
        race(async { Err(self.commands.take().await) }, async { Ok(work.await) }).await
    }

    pub async fn request(&self, operation: Operation, wait: bool) -> Report {
        let current = self.state.get();
        let immediate = |outcome| Report { outcome, current, detail: String::new() };
        let underway = self.underway.get();

        if underway.is_none() &&
            matches!((operation, current), (Operation::Load, DeviceState::Running) | (Operation::Unload, DeviceState::Unloaded))
        {
            return immediate(Outcome::Unchanged);
        }
        if underway != Some(operation) {
            self.finish(Outcome::Superseded, &format!("replaced by {}", operation.as_str()));
            self.underway.set(Some(operation));
            self.commands.put(operation);
        }
        if !wait {
            return immediate(Outcome::Accepted);
        }
        let waiter = Rc::new(Mailbox::new());
        self.waiting.borrow_mut().push(waiter.clone());
        waiter.take().await
    }
}
