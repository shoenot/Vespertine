use std::os::vespertine::io::AsRawHandle;

use vespertine_abi::CapabilityID;
use vespertine_base::launcher::{
    Channel,
    Designation,
    Execution,
    Offer,
};

use super::*;

use crate::device::Device;

pub trait AsHandle {
    fn as_handle(&self) -> HandleID;
}

macro_rules! impl_as_handle {
    ($($ty:ty),* $(,)?) => {
        $(
            impl AsHandle for $ty {
                fn as_handle(&self) -> HandleID {
                    self.handle()
                }
            }
        )*
    };
}

impl_as_handle!(Socket, Process, TaskGroup, Event, Device);

impl AsHandle for Handle {
    fn as_handle(&self) -> HandleID { self.id() }
}

impl AsHandle for std::fs::File {
    fn as_handle(&self) -> HandleID { HandleID(self.as_raw_handle()) }
}

impl AsHandle for std::fs::Dir {
    fn as_handle(&self) -> HandleID { HandleID(self.as_raw_handle()) }
}

impl From<&dyn AsHandle> for HandleID {
    fn from(object: &dyn AsHandle) -> Self { object.as_handle() }
}

pub type Program<'a> = launcher::Program<'a, &'a dyn AsHandle>;

enum Group<'a> {
    New,
    Inherit,
    Explicit(&'a TaskGroup),
}

#[must_use]
pub struct Exec<'a> {
    program: Program<'a>,

    arguments: Vec<String>,
    invocation_name: Option<String>,

    source: Channel<&'a dyn AsHandle>,
    sink: Channel<&'a dyn AsHandle>,
    report: Channel<&'a dyn AsHandle>,

    cwd: Option<Place>,
    designated: Vec<Designated>,

    offers: Vec<Offer<&'a dyn AsHandle>>,
    group: Group<'a>,
}

impl<'a> Exec<'a> {
    pub fn new(program: impl Into<Program<'a>>) -> Self {
        Self {
            program: program.into(),

            arguments: Vec::new(),
            invocation_name: None,

            source: Channel::Closed,
            sink: Channel::Closed,
            report: Channel::Closed,

            cwd: None,
            designated: Vec::new(),

            offers: Vec::new(),
            group: Group::New,
        }
    }

    pub fn file(file: &'a dyn AsHandle, name: &'a str) -> Self { Self::new(Program::File { name, file, path: None }) }

    pub fn arg(mut self, argument: impl Into<String>) -> Self {
        self.arguments.push(argument.into());
        self
    }

    pub fn args(mut self, args: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.arguments.extend(args.into_iter().map(Into::into));
        self
    }

    pub fn invocation_name(mut self, name: impl Into<String>) -> Self {
        self.invocation_name = Some(name.into());
        self
    }

    pub fn source(mut self, source: &'a dyn AsHandle) -> Self {
        self.source = Channel::Object(source);
        self
    }

    pub fn sink(mut self, sink: &'a dyn AsHandle) -> Self {
        self.sink = Channel::Object(sink);
        self
    }

    pub fn report(mut self, report: &'a dyn AsHandle) -> Self {
        self.report = Channel::Object(report);
        self
    }

    pub fn inherit_source(mut self) -> Self {
        self.source = Channel::Inherit(env::source());
        self
    }

    pub fn inherit_sink(mut self) -> Self {
        self.sink = Channel::Inherit(env::sink());
        self
    }

    pub fn inherit_report(mut self) -> Self {
        self.report = Channel::Inherit(env::report());
        self
    }

    pub fn inherit_channels(self) -> Self { self.inherit_source().inherit_sink().inherit_report() }

    pub fn cwd(mut self, place: Place) -> Self {
        self.cwd = Some(place);
        self
    }

    pub fn designate(mut self, item: Designated) -> Self {
        self.designated.push(item);
        self
    }

    pub fn designations(mut self, items: impl IntoIterator<Item = Designated>) -> Self {
        self.designated.extend(items);
        self
    }

    pub fn offer(mut self, tag: CapabilityID, object: &'a dyn AsHandle, rights: AccessRights) -> Self {
        self.offers.push(Offer::Explicit { tag, object, rights });
        self
    }

    pub fn inherit_offer(mut self, grant: CapabilityGrant) -> Self {
        self.offers.push(Offer::Inherit(grant));
        self
    }

    pub fn inherit_offers(mut self, grants: impl IntoIterator<Item = CapabilityGrant>) -> Self {
        self.offers.extend(grants.into_iter().map(Offer::Inherit));
        self
    }

    pub fn task_group(mut self, group: &'a TaskGroup) -> Self {
        self.group = Group::Explicit(group);
        self
    }

    pub fn inherit_task_group(mut self) -> Self {
        self.group = Group::Inherit;
        self
    }

    pub fn new_task_group(mut self) -> Self {
        self.group = Group::New;
        self
    }

    pub fn launch(self, resume: Resume) -> Result<Process, Error> { Launcher::connect()?.launch(self, resume) }

    pub fn spawn(self, resume: Resume) -> Result<Process, Error> { Spawner::connect()?.spawn(self, resume) }

    pub fn launch_suspended(self) -> Result<SuspendedProcess, Error> { Launcher::connect()?.launch_suspended(self) }

    pub fn spawn_suspended(self) -> Result<SuspendedProcess, Error> { Spawner::connect()?.spawn_suspended(self) }
}

#[derive(Clone, Copy)]
pub enum Resume {
    Normal,
    AsChild,
}

impl Resume {
    fn start(self, process: SuspendedProcess) -> Result<Process, Error> {
        Ok(match self {
            Self::Normal => process.resume()?,
            Self::AsChild => process.resume_as_child()?,
        })
    }
}

impl Launcher {
    pub fn launch(&mut self, exec: Exec<'_>, resume: Resume) -> Result<Process, Error> { resume.start(self.launch_suspended(exec)?) }

    pub fn launch_suspended(&mut self, exec: Exec<'_>) -> Result<SuspendedProcess, Error> {
        exec.execute(|request| self.0.launch_suspended(request))
    }
}

impl Spawner {
    pub fn spawn(&mut self, exec: Exec<'_>, resume: Resume) -> Result<Process, Error> { resume.start(self.spawn_suspended(exec)?) }

    pub fn spawn_suspended(&mut self, exec: Exec<'_>) -> Result<SuspendedProcess, Error> {
        exec.execute(|request| self.0.spawn_suspended(request, env::capabilities()))
    }
}

impl<'a> Exec<'a> {
    fn execute(
        self,
        start: impl FnOnce(Execution<'_, &'a dyn AsHandle>) -> Result<SuspendedProcess, launcher::Failure>,
    ) -> Result<SuspendedProcess, Error> {
        let exec = self;
        let group = match exec.group {
            Group::New => None,
            Group::Inherit => Some(env::task_group()),
            Group::Explicit(group) => Some(group.handle()),
        };
        let designated = exec
            .designated
            .iter()
            .map(|item| Designation { path: &item.path, place: item.place.into(), creatable: item.creatable, explicit: item.explicit })
            .collect();

        Ok(start(Execution {
            program: exec.program,
            arguments: exec.arguments,
            invocation_name: exec.invocation_name,
            source: exec.source,
            sink: exec.sink,
            report: exec.report,
            root: Place::root().into(),
            cwd: exec.cwd.unwrap_or_else(Place::cwd).into(),
            designated,
            offers: exec.offers,
            group,
        })?)
    }
}
