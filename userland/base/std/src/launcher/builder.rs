use std::os::vespertine::io::AsRawHandle;

use vespertine_abi::{
    CapabilityID,
    ProcInfo,
    ProcSignalSet,
};

use super::*;
use crate::Handle;
use crate::vreg::LaunchTarget;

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

impl_as_handle!(Socket, Process, TaskGroup,);

impl AsHandle for Handle {
    fn as_handle(&self) -> HandleID { self.id() }
}

impl AsHandle for std::fs::File {
    fn as_handle(&self) -> HandleID { HandleID(self.as_raw_handle()) }
}

impl AsHandle for std::fs::Dir {
    fn as_handle(&self) -> HandleID { HandleID(self.as_raw_handle()) }
}

pub enum Program<'a> {
    Application(LaunchTarget),
    File { name: &'a str, file: &'a dyn AsHandle },
}

impl<'a> From<LaunchTarget> for Program<'a> {
    fn from(target: LaunchTarget) -> Self { Self::Application(target) }
}

#[derive(Clone, Copy)]
enum Channel<'a> {
    Closed,
    Inherit(HandleID),
    Object(&'a dyn AsHandle),
}

enum Offer<'a> {
    Explicit { tag: CapabilityID, object: &'a dyn AsHandle, rights: AccessRights },
    Inherit(CapabilityGrant),
}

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

    source: Channel<'a>,
    sink: Channel<'a>,
    report: Channel<'a>,

    cwd: Option<Place>,
    designated: Vec<Designated>,

    offers: Vec<Offer<'a>>,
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

    pub fn file(file: &'a dyn AsHandle, name: &'a str) -> Self { Self::new(Program::File { name, file }) }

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

    pub fn launch(self) -> Result<Process, Error> { Launcher::connect()?.launch(self) }

    pub fn spawn(self) -> Result<Process, Error> { Launcher::connect()?.spawn(self) }

    pub fn spawn_suspended(self) -> Result<SuspendedProcess, Error> { Launcher::connect()?.spawn_suspended(self) }
}

#[must_use = "dropping a suspended process requests its termination"]
pub struct SuspendedProcess {
    process: Option<Process>,
}

impl SuspendedProcess {
    fn new(process: Process) -> Self { Self { process: Some(process) } }

    pub fn info(&self) -> Result<ProcInfo, Error> { self.process.as_ref().unwrap().info() }

    fn start(mut self, resume: fn(&Process) -> Result<(), Error>) -> Result<Process, Error> {
        resume(self.process.as_ref().unwrap())?;
        Ok(self.process.take().unwrap())
    }

    pub fn resume(self) -> Result<Process, Error> { self.start(Process::resume) }

    pub fn resume_as_child(self) -> Result<Process, Error> { self.start(Process::resume_as_child) }

    pub fn terminate(mut self) -> Result<(), Error> {
        self.process.as_ref().unwrap().terminate()?;
        drop(self.process.take());
        Ok(())
    }
}

impl Drop for SuspendedProcess {
    fn drop(&mut self) {
        if let Some(process) = &self.process {
            let _ = process.terminate();
        }
    }
}

struct ProgramOffer {
    name: String,
    entrypoint: Option<String>,
    executable: Option<PortalOfferId>,
}

impl Program<'_> {
    fn into_offer(self, offers: &mut PendingOffers<'_>) -> Result<ProgramOffer, Error> {
        match self {
            Self::Application(target) => {
                let (name, entrypoint) = target.into_parts();
                Ok(ProgramOffer { name, entrypoint: Some(entrypoint), executable: None })
            },
            Self::File { name, file } => {
                let executable = offers.offer(file.as_handle(), AccessRights::READ | AccessRights::EXECUTE)?;
                Ok(ProgramOffer { name: name.into(), entrypoint: None, executable: Some(executable) })
            },
        }
    }
}

struct PendingOffers<'a> {
    launcher: &'a mut Launcher,
    pending: Vec<PortalOfferId>,
}

impl Drop for PendingOffers<'_> {
    fn drop(&mut self) {
        // dawn consumes accepted offers, anything else is revoked
        for &id in &self.pending {
            let _ = self.launcher.revoke(id);
        }
    }
}

impl<'a> PendingOffers<'a> {
    fn new(launcher: &'a mut Launcher) -> Self { Self { launcher, pending: Vec::new() } }

    fn offer(&mut self, handle: HandleID, rights: AccessRights) -> Result<PortalOfferId, Error> {
        let id = self.launcher.offer(handle, rights)?;
        self.pending.push(id);
        Ok(id)
    }

    fn inherit(&mut self, handle: HandleID, rights: AccessRights) -> Result<Option<PortalOfferId>, Error> {
        let session = self.launcher.session.session_handle()?;
        let offer = portal::offer_inherited(session, handle, rights)?;
        if let Some(id) = offer {
            self.pending.push(id);
        }
        Ok(offer)
    }

    fn place(&mut self, place: Place) -> Result<PlaceOffer, Error> {
        let session = self.launcher.session.session_handle()?;
        let offer = offer_handle_with_descendants(session, place.handle, place.rights, place.below)?;
        self.pending.push(offer);
        Ok(PlaceOffer { offer, rights: place.rights, below: place.below })
    }

    fn channel(&mut self, channel: Channel<'_>, rights: AccessRights) -> Result<Option<PortalOfferId>, Error> {
        match channel {
            Channel::Closed => Ok(None),
            Channel::Inherit(handle) if handle == HandleID::NONE => Ok(None),
            Channel::Inherit(handle) => self.inherit(handle, rights),
            Channel::Object(object) => self.offer(object.as_handle(), rights).map(Some),
        }
    }

    fn designations(&mut self, items: &[Designated]) -> Result<Vec<DesignatedOffer>, Error> {
        let mut result = Vec::with_capacity(items.len());
        for item in items {
            result.push(DesignatedOffer {
                path: item.path.clone(),
                place: self.place(item.place)?,
                creatable: item.creatable,
                explicit: item.explicit,
            });
        }
        Ok(result)
    }

    fn task_group(&mut self, group: Group<'_>) -> Result<Option<PortalOfferId>, Error> {
        let handle = match group {
            Group::New => return Ok(None),
            Group::Inherit => env::task_group(),
            Group::Explicit(group) => group.handle(),
        };
        self.offer(handle, AccessRights::READ | AccessRights::WRITE | AccessRights::MUTATE).map(Some)
    }

    fn capability(&mut self, offer: Offer<'_>) -> Result<Option<CapabilityOffer>, Error> {
        let capability = match &offer {
            Offer::Explicit { tag, .. } => *tag,
            Offer::Inherit(grant) => grant.capability,
        };
        if capability == CAP_LAUNCHER_CONNECT {
            return Err(Error::invalid_argument("Dawn supplies the launcher capability".into()));
        }

        let (offer_id, rights) = match offer {
            Offer::Explicit { object, rights, .. } => (self.offer(object.as_handle(), rights)?, rights),
            Offer::Inherit(grant) => {
                let Some(id) = self.inherit(grant.id, grant.rights)? else {
                    return Ok(None);
                };
                (id, grant.rights)
            },
        };
        Ok(Some(CapabilityOffer { capability, offer_id, rights }))
    }

    fn capabilities(&mut self, offers: Vec<Offer<'_>>) -> Result<Vec<CapabilityOffer>, Error> {
        let mut result = Vec::with_capacity(offers.len());
        for offer in offers {
            if let Some(capability) = self.capability(offer)? {
                result.push(capability);
            }
        }
        Ok(result)
    }
}

impl Exec<'_> {
    fn into_request(self, offers: &mut PendingOffers<'_>) -> Result<ExecuteRequest, Error> {
        if self.offers.len() > MAX_CAPABILITY_OFFERS {
            return Err(Error::invalid_argument("too many capability offers".into()));
        }
        if self.designated.len() > MAX_DESIGNATED {
            return Err(Error::invalid_argument("too many designated paths".into()));
        }

        let program = self.program.into_offer(offers)?;
        Ok(ExecuteRequest {
            app_name: program.name,
            entrypoint: program.entrypoint,
            executable_offer: program.executable,
            arguments: self.arguments,
            invocation_name: self.invocation_name,
            source_offer: offers.channel(self.source, AccessRights::READ)?.unwrap_or(0),
            sink_offer: offers.channel(self.sink, AccessRights::WRITE)?.unwrap_or(0),
            report_offer: offers.channel(self.report, AccessRights::WRITE)?,
            root: offers.place(Place::root())?,
            cwd: offers.place(self.cwd.unwrap_or_else(Place::cwd))?,
            designated: offers.designations(&self.designated)?,
            capability_offers: offers.capabilities(self.offers)?,
            task_group_offer: offers.task_group(self.group)?,
            adapter_data: Vec::new(),
            startup: Vec::new(),
            bundle_only: false,
            runtime: String::new(),
            caught: ProcSignalSet::EMPTY,
        })
    }
}

fn launch_error(status: u32, message: String) -> Error {
    match status {
        LAUNCHER_STATUS_DENIED => Error::access_denied(message),
        LAUNCHER_STATUS_NOT_EXECUTABLE | LAUNCHER_STATUS_NOT_APP => Error::new(ErrorKind::NotExecutable, message),
        LAUNCHER_STATUS_NOT_FOUND => Error::not_found(message),
        LAUNCHER_STATUS_INVALID_REQUEST => Error::invalid_argument(message),
        LAUNCHER_STATUS_LAUNCH_FAILED => Error::unknown(message),
        _ => Error::unknown(format!("unknown launcher status {status}: {message}")),
    }
}

impl Launcher {
    pub fn launch(&mut self, exec: Exec<'_>) -> Result<Process, Error> { self.spawn_suspended(exec)?.resume() }

    pub fn spawn(&mut self, exec: Exec<'_>) -> Result<Process, Error> { self.spawn_suspended(exec)?.resume_as_child() }

    pub fn spawn_suspended(&mut self, exec: Exec<'_>) -> Result<SuspendedProcess, Error> {
        let mut offers = PendingOffers::new(self);
        let request = exec.into_request(&mut offers)?;
        let response = offers.launcher.execute(request)?;
        drop(offers);
        self.accept_process(response)
    }

    fn accept_process(&self, response: ExecuteResponse) -> Result<SuspendedProcess, Error> {
        if response.status != LAUNCHER_STATUS_OK {
            return Err(launch_error(response.status, response.message));
        }

        let offer = response.process_offer.ok_or_else(|| Error::invalid_encoding("launcher omitted the process capability".into()))?;

        let handle = self.accept(offer, AccessRights::READ | AccessRights::WRITE)?;

        Ok(SuspendedProcess::new(Process::from_handle(handle)))
    }
}
