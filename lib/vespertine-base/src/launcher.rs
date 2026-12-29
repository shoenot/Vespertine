use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use vespertine_abi::app::launcher::*;
use vespertine_abi::tag::{
    CAP_LAUNCHER_CONNECT,
    CAP_SPAWNER_CONNECT,
};
use vespertine_abi::{
    AccessRights,
    CapabilityGrant,
    CapabilityID,
    HandleID,
    ProcSignalSet,
};
use vpacket::launcher::*;
use vpacket::packet::{
    CallError,
    ServiceClient,
};

use crate::portal::{
    self,
    PortalOfferId,
    accept_handle,
    offer_handle,
    offer_handle_with_descendants,
    revoke_offer,
};
use crate::process::{
    Process,
    SuspendedProcess,
};
use crate::vreg::LaunchTarget;
use crate::{
    Error,
    Handle,
    Socket,
};

#[derive(Debug)]
pub enum Failure {
    Native(Error),
    Denied(String),
    NotExecutable(String),
    NotFound(String),
    InvalidRequest(String),
    Other(String),
}

impl From<Error> for Failure {
    fn from(error: Error) -> Self { Self::Native(error) }
}

impl From<vpacket::Error> for Failure {
    fn from(error: vpacket::Error) -> Self { Self::Native(error.into()) }
}

pub enum Program<'a, H = HandleID> {
    Application(LaunchTarget),
    /// `path` is where the file was found, canonical in the caller's root. only spawn takes one
    File { name: &'a str, file: H, path: Option<&'a str> },
    /// a system program, by the name of its definition. only system launchers have these
    System(&'a str),
}

impl<'a, H> From<LaunchTarget> for Program<'a, H> {
    fn from(target: LaunchTarget) -> Self { Self::Application(target) }
}

#[derive(Clone, Copy)]
pub enum Channel<H = HandleID> {
    Null,
    Closed,
    Inherit(HandleID),
    Object(H),
}

pub enum Offer<H = HandleID> {
    Explicit { tag: CapabilityID, object: H, rights: AccessRights },
    Inherit(CapabilityGrant),
}

/// a directory-like handle and exactly the rights held on it
#[derive(Debug, Clone, Copy)]
pub struct Place {
    pub handle: HandleID,
    pub rights: AccessRights,
    pub below: AccessRights,
}

impl Place {
    fn offer(self, offers: &mut PendingOffers<'_>) -> Result<PlaceOffer, Error> { offers.place(self.handle, self.rights, self.below) }
}

pub struct Designation<'a> {
    pub path: &'a str,
    pub place: Place,
    pub creatable: bool,
    pub explicit: bool,
}

pub struct Execution<'a, H = HandleID> {
    pub program: Program<'a, H>,
    pub arguments: Vec<String>,
    pub invocation_name: Option<String>,
    pub source: Channel<H>,
    pub sink: Channel<H>,
    pub report: Channel<H>,
    pub root: Place,
    pub cwd: Place,
    pub designated: Vec<Designation<'a>>,
    pub offers: Vec<Offer<H>>,
    pub group: Option<HandleID>,
}

pub struct Spawner(Launcher);

impl Spawner {
    pub fn connect(portal: HandleID) -> Result<Self, Error> {
        let handle = portal::connect(portal, CAP_SPAWNER_CONNECT, AccessRights::READ | AccessRights::WRITE)?;
        Ok(Self(Launcher { session: ServiceClient::from_transport(handle.into()), operation: SPAWN_REQUEST }))
    }

    pub fn spawn_suspended<H: Into<HandleID>>(
        &mut self,
        mut exec: Execution<'_, H>,
        grants: &[CapabilityGrant],
    ) -> Result<SuspendedProcess, Failure> {
        if !exec.designated.is_empty() {
            return Err(Failure::InvalidRequest("path designations require launch".into()));
        }
        let supplied = exec.offers.len();
        for grant in grants {
            if !exec.offers[..supplied].iter().any(|offer| offer.tag() == grant.capability) {
                exec.offers.push(Offer::Inherit(*grant));
            }
        }
        self.0.start(exec)
    }
}

impl<H> Offer<H> {
    fn tag(&self) -> CapabilityID {
        match self {
            Self::Explicit { tag, .. } => *tag,
            Self::Inherit(grant) => grant.capability,
        }
    }
}

pub struct Launcher {
    operation: u32,
    session: ServiceClient<Socket>,
}

impl Launcher {
    pub fn connect(portal: HandleID) -> Result<Self, Error> {
        let handle = portal::connect(portal, CAP_LAUNCHER_CONNECT, AccessRights::READ | AccessRights::WRITE)?;
        Ok(Self { session: ServiceClient::from_transport(handle.into()), operation: LAUNCH_REQUEST })
    }

    fn session_handle(&self) -> Result<HandleID, Error> { self.session.transport().map(Socket::handle).ok_or(Error::Disconnected) }

    pub fn execute(&mut self, request: ExecuteRequest) -> Result<ExecuteResponse, Error> {
        let argument = request.encode()?;
        match self.session.call(self.operation, Some(&argument)) {
            Ok(result) => {
                Ok(ExecuteResponse { status: LAUNCHER_STATUS_OK, process_offer: Some(positive(result.as_u64()?)?), message: String::new() })
            },
            Err(CallError::Remote { code, message }) => Ok(ExecuteResponse { status: code.get(), process_offer: None, message }),
            Err(CallError::Io(error)) => Err(error),
            Err(CallError::Protocol(error)) => Err(error.into()),
            Err(CallError::Closed) => Err(Error::Disconnected),
        }
    }

    pub fn offer(&self, handle: HandleID, max_rights: AccessRights) -> Result<PortalOfferId, Error> {
        offer_handle(self.session_handle()?, handle, max_rights)
    }

    pub fn accept(&self, offer_id: PortalOfferId, requested_rights: AccessRights) -> Result<Handle, Error> {
        accept_handle(self.session_handle()?, offer_id, requested_rights)
    }

    pub fn revoke(&self, offer_id: PortalOfferId) -> Result<(), Error> { revoke_offer(self.session_handle()?, offer_id) }

    pub fn launch_suspended<H: Into<HandleID>>(&mut self, exec: Execution<'_, H>) -> Result<SuspendedProcess, Failure> { self.start(exec) }

    fn start<H: Into<HandleID>>(&mut self, launch: Execution<'_, H>) -> Result<SuspendedProcess, Failure> {
        let mut offers = PendingOffers::new(self);
        let request = launch.into_request(&mut offers)?;
        let response = offers.execute(request)?;
        if response.status != LAUNCHER_STATUS_OK {
            return Err(launch_error(response.status, response.message));
        }
        let offer =
            response.process_offer.ok_or_else(|| vpacket::Error::invalid_encoding("launcher omitted the process capability".into()))?;
        Ok(self.accept_process(offer)?)
    }

    pub fn accept_process(&self, offer: PortalOfferId) -> Result<SuspendedProcess, Error> {
        let handle = self.accept(offer, AccessRights::READ | AccessRights::WRITE)?;
        Ok(SuspendedProcess::new(Process::from_handle(handle.into_id())))
    }
}

struct ProgramOffer {
    name: String,
    entrypoint: Option<String>,
    executable: Option<PortalOfferId>,
    path: Option<String>,
}

impl<H: Into<HandleID>> Program<'_, H> {
    fn into_offer(self, offers: &mut PendingOffers<'_>) -> Result<ProgramOffer, Error> {
        match self {
            Self::Application(target) => {
                let (name, entrypoint) = target.into_parts();
                Ok(ProgramOffer { name, entrypoint: Some(entrypoint), executable: None, path: None })
            },
            Self::File { name, file, path } => {
                let executable = offers.offer(file.into(), AccessRights::READ | AccessRights::EXECUTE)?;
                Ok(ProgramOffer { name: name.into(), entrypoint: None, executable: Some(executable), path: path.map(String::from) })
            },
            Self::System(name) => Ok(ProgramOffer { name: name.into(), entrypoint: None, executable: None, path: None }),
        }
    }
}

pub struct PendingOffers<'a> {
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
    pub fn new(launcher: &'a mut Launcher) -> Self { Self { launcher, pending: Vec::new() } }

    pub fn offer(&mut self, handle: HandleID, rights: AccessRights) -> Result<PortalOfferId, Error> {
        let id = self.launcher.offer(handle, rights)?;
        self.pending.push(id);
        Ok(id)
    }

    pub fn inherit(&mut self, handle: HandleID, rights: AccessRights) -> Result<Option<PortalOfferId>, Error> {
        self.inherit_with_descendants(handle, rights, AccessRights::new())
    }

    fn inherit_with_descendants(
        &mut self,
        handle: HandleID,
        rights: AccessRights,
        below: AccessRights,
    ) -> Result<Option<PortalOfferId>, Error> {
        let session = self.launcher.session_handle()?;
        let offer = portal::offer_inherited_with_descendants(session, handle, rights, below)?;
        if let Some(id) = offer {
            self.pending.push(id);
        }
        Ok(offer)
    }

    pub fn place(&mut self, handle: HandleID, rights: AccessRights, below: AccessRights) -> Result<PlaceOffer, Error> {
        let session = self.launcher.session_handle()?;
        if self.launcher.operation == SPAWN_REQUEST {
            let offer = self.inherit_with_descendants(handle, rights, below)?.ok_or(vsys::SysError::AccessDenied)?;
            return Ok(PlaceOffer { offer, rights, below });
        }
        let offer = offer_handle_with_descendants(session, handle, rights, below)?;
        self.pending.push(offer);
        Ok(PlaceOffer { offer, rights, below })
    }

    pub fn execute(self, request: ExecuteRequest) -> Result<ExecuteResponse, Error> { self.launcher.execute(request) }

    fn channel<H: Into<HandleID>>(&mut self, channel: Channel<H>, rights: AccessRights) -> Result<Option<PortalOfferId>, Error> {
        match channel {
            Channel::Null | Channel::Closed => Ok(None),
            Channel::Inherit(handle) if handle == HandleID::NONE => Ok(None),
            Channel::Inherit(handle) => self.inherit(handle, rights),
            Channel::Object(object) => Ok(Some(self.offer(object.into(), rights)?)),
        }
    }

    fn designations(&mut self, items: &[Designation<'_>]) -> Result<Vec<DesignatedOffer>, Error> {
        let mut result = Vec::with_capacity(items.len());
        for item in items {
            result.push(DesignatedOffer {
                path: item.path.into(),
                place: item.place.offer(self)?,
                creatable: item.creatable,
                explicit: item.explicit,
            });
        }
        Ok(result)
    }

    fn task_group(&mut self, group: Option<HandleID>) -> Result<Option<PortalOfferId>, Error> {
        group.map(|handle| self.offer(handle, AccessRights::READ | AccessRights::WRITE | AccessRights::MUTATE)).transpose()
    }

    fn capability<H: Into<HandleID>>(&mut self, offer: Offer<H>) -> Result<Option<CapabilityOffer>, Failure> {
        let capability = offer.tag();
        if self.launcher.operation == LAUNCH_REQUEST && matches!(capability, CAP_LAUNCHER_CONNECT | CAP_SPAWNER_CONNECT) {
            return Err(Failure::InvalidRequest("Dawn supplies launch and spawn capabilities".into()));
        }

        let (offer_id, rights, below) = match offer {
            Offer::Explicit { object, rights, .. } => (self.offer(object.into(), rights)?, rights, AccessRights::new()),
            Offer::Inherit(grant) => {
                let Some(id) = self.inherit_with_descendants(grant.id, grant.rights, grant.descendant_rights)? else {
                    return Ok(None);
                };
                (id, grant.rights, grant.descendant_rights)
            },
        };
        Ok(Some(CapabilityOffer { capability, offer_id, rights, below }))
    }

    fn capabilities<H: Into<HandleID>>(&mut self, offers: Vec<Offer<H>>) -> Result<Vec<CapabilityOffer>, Failure> {
        let mut result = Vec::with_capacity(offers.len());
        for offer in offers {
            if let Some(capability) = self.capability(offer)? {
                result.push(capability);
            }
        }
        Ok(result)
    }
}

impl<H: Into<HandleID>> Execution<'_, H> {
    fn into_request(self, offers: &mut PendingOffers<'_>) -> Result<ExecuteRequest, Failure> {
        if self.offers.len() > MAX_CAPABILITY_OFFERS {
            return Err(Failure::InvalidRequest("too many capability offers".into()));
        }
        if self.designated.len() > MAX_DESIGNATED {
            return Err(Failure::InvalidRequest("too many designated paths".into()));
        }

        let program = self.program.into_offer(offers)?;
        let mut null_channels = 0;
        if matches!(self.source, Channel::Null) {
            null_channels |= NULL_SOURCE;
        }
        if matches!(self.sink, Channel::Null) {
            null_channels |= NULL_SINK;
        }
        if matches!(self.report, Channel::Null) {
            null_channels |= NULL_REPORT;
        }
        Ok(ExecuteRequest {
            null_channels,
            app_name: program.name,
            entrypoint: program.entrypoint,
            executable_offer: program.executable,
            arguments: self.arguments,
            invocation_name: self.invocation_name,
            exec_path: program.path,
            source_offer: offers.channel(self.source, AccessRights::READ)?.unwrap_or(0),
            sink_offer: offers.channel(self.sink, AccessRights::WRITE)?.unwrap_or(0),
            report_offer: offers.channel(self.report, AccessRights::WRITE)?,
            root: self.root.offer(offers)?,
            cwd: self.cwd.offer(offers)?,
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

fn launch_error(status: u32, message: String) -> Failure {
    match status {
        LAUNCHER_STATUS_DENIED => Failure::Denied(message),
        LAUNCHER_STATUS_NOT_EXECUTABLE | LAUNCHER_STATUS_NOT_APP => Failure::NotExecutable(message),
        LAUNCHER_STATUS_NOT_FOUND => Failure::NotFound(message),
        LAUNCHER_STATUS_INVALID_REQUEST => Failure::InvalidRequest(message),
        LAUNCHER_STATUS_LAUNCH_FAILED => Failure::Other(message),
        _ => Failure::Other(format!("unknown launcher status {status}: {message}")),
    }
}
