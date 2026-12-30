use std::cell::{
    Cell,
    RefCell,
};
use std::future::Future;
use std::rc::Rc;
use std::time::SystemTime;

use vasync::race;
use vespertine_abi::AccessRights as R;
use vespertine_abi::tag::CAP_SERVICE_PUBLISH;
use vstd::fs::link_object;
use vstd::portal::{
    self,
    create_service_portal,
};
use vstd::typed::datetime_value;
use vstd::{
    Error,
    Handle,
    env,
};
use vsys::sys_duplicate;
use vsystem::mailbox::Mailbox;
use vsystem::service::{
    Enablement,
    Operation,
    Outcome,
    ServiceOperation,
    ServiceState,
    ServiceSummary,
};

use crate::definition::Definition;

#[derive(Clone)]
struct Report {
    outcome: Outcome,
    current: ServiceState,
    detail: String,
}

pub struct Service {
    pub definition: Definition,
    pub portal: Option<Handle>,
    pub commands: Mailbox<Operation>,
    enablement: Cell<Enablement>,
    state: Cell<ServiceState>,
    since: Cell<SystemTime>,
    pid: Cell<Option<usize>>,
    underway: Cell<Option<Operation>>,
    waiting: RefCell<Vec<Rc<Mailbox<Report>>>>,
}

impl Service {
    pub fn publish(definition: Definition, enablement: Enablement) -> Result<Self, Error> {
        let portal = definition.publishes.as_deref().map(publish_portal).transpose()?;
        Ok(Self {
            definition,
            portal,
            commands: Mailbox::new(),
            enablement: Cell::new(enablement),
            state: Cell::new(ServiceState::Stopped),
            since: Cell::new(SystemTime::now()),
            pid: Cell::new(None),
            underway: Cell::new(None),
            waiting: RefCell::new(Vec::new()),
        })
    }

    pub fn set_activatable(&self, activatable: bool) -> Result<(), Error> {
        if let Some(portal) = &self.portal {
            portal::set_activatable(portal.id(), activatable)?;
        }
        Ok(())
    }

    pub fn summary(&self) -> Result<ServiceSummary, Error> {
        Ok(ServiceSummary {
            name: self.definition.name.clone(),
            pid: self.pid.get().map(|pid| pid.to_string()).unwrap_or_default(),
            state: self.state.get(),
            since: datetime_value(self.since.get())?,
            enablement: self.enablement.get(),
        })
    }

    pub fn enabled(&self) -> bool { self.enablement.get() == Enablement::Enabled }

    pub fn set_enablement(&self, enablement: Enablement) { self.enablement.set(enablement); }

    pub fn set_pid(&self, pid: Option<usize>) { self.pid.set(pid); }

    pub fn enter(&self, state: ServiceState) {
        if self.state.replace(state) != state {
            self.since.set(SystemTime::now());
        }
        if state == ServiceState::Starting && self.underway.get().is_none() {
            self.underway.set(Some(Operation::Start));
        }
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

    pub async fn operate(&self, operation: Operation, wait: bool) -> ServiceOperation {
        let previous = self.state.get();
        let report = self.request(operation, wait).await;
        ServiceOperation {
            name: self.definition.name.clone(),
            operation,
            outcome: report.outcome,
            previous,
            current: report.current,
            detail: report.detail,
        }
    }

    async fn request(&self, operation: Operation, wait: bool) -> Report {
        let state = self.state.get();
        let immediate = |outcome| Report { outcome, current: state, detail: String::new() };

        if self.underway.get().is_none() &&
            matches!((operation, state), (Operation::Start, ServiceState::Running) | (Operation::Stop, ServiceState::Stopped))
        {
            return immediate(Outcome::Unchanged);
        }

        self.submit(operation);
        if !wait {
            return immediate(Outcome::Accepted);
        }
        let waiter = Rc::new(Mailbox::new());
        self.waiting.borrow_mut().push(waiter.clone());
        waiter.take().await
    }

    pub fn submit(&self, operation: Operation) {
        let joins = match self.underway.get() {
            Some(Operation::Restart) => operation != Operation::Stop,
            underway => underway == Some(operation),
        };
        if !joins {
            self.finish(Outcome::Superseded, &format!("replaced by {}", operation.as_str()));
            self.underway.set(Some(operation));
            self.commands.put(operation);
        }
    }
}

fn publish_portal(name: &str) -> Result<Handle, Error> {
    let context = |error: Error| error.context(format_args!("publishing /Services/{name}"));
    let publisher = env::capability(CAP_SERVICE_PUBLISH).ok_or_else(|| Error::access_denied("no service publisher".into()))?;
    let portal = create_service_portal().map_err(|error| context(error.into()))?;
    let connect_only = Handle::from_id(sys_duplicate(portal.id(), R::READ, R::new())?);
    link_object(publisher.id, name, connect_only.id()).map_err(context)?;
    Ok(portal)
}
