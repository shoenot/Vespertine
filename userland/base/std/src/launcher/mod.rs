extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::mem::ManuallyDrop;

use vespertine_abi::app::launcher::*;
use vespertine_abi::packet::TYPE_FIRST_RECORD;
use vespertine_abi::tag::CAP_LAUNCHER_CONNECT;
use vespertine_abi::{
    AccessRights,
    CapabilityGrant,
    CapabilityID,
    HandleID, TaskGroupOp,
};
use vpacket::packet::record::{
    FieldType,
    NUMBER,
    TEXT,
};
use vsys::sys_close;

use crate::fs::{
    Dir,
    Path,
    open_directory_from,
    resolve_from,
};
use crate::packet::record::Field::*;
use crate::packet::record::encode_record;
use crate::packet::types::string::encode_text;
use crate::packet::{
    CallError,
    CallResult,
    RecordDescriptor,
    ServiceClient,
    ServiceDescriptor,
};
use crate::portal::{
    PortalOfferId,
    accept_handle,
    offer_handle,
    offer_handle_with_descendants,
    revoke_offer,
};
use crate::socket::Socket;
use crate::task_group::TaskGroup;
use crate::{
    Error,
    ErrorKind,
    Process,
    env, task_group,
};

const MAX_CAPABILITY_OFFERS: usize = 32;
pub const MAX_APP_NAME: usize = 256;
const MAX_ARGUMENTS: usize = 128;
const MAX_ARGUMENT_LENGTH: usize = 4096;
pub const MAX_DESIGNATED: usize = 32;
const MAX_DESIGNATED_PATH: usize = 4096;
const DESIGNATED_CREATABLE: u64 = 1 << 0;
const DESIGNATED_EXPLICIT: u64 = 1 << 1;

#[derive(Clone, Copy)]
pub enum Program<'a> {
    App(&'a str),
    File { name: &'a str, handle: HandleID },
}

impl<'a> Program<'a> {
    pub fn name(self) -> &'a str {
        match self {
            Self::App(name) | Self::File { name, .. } => name,
        }
    }
}

#[derive(Clone, Copy)]
pub struct Stdio {
    pub source: HandleID,
    pub sink: HandleID,
    pub report: HandleID,
}

impl Stdio {
    pub fn inherit() -> Self { Self { source: env::source(), sink: env::sink(), report: env::report() } }
}

#[derive(Debug)]
pub struct AppMetadataResponse {
    pub status: u32,
    pub app_id: String,
    pub display_name: String,
}

#[derive(Debug)]
pub struct ExecuteRequest {
    pub app_name: String,
    pub arguments: Vec<String>,

    pub source_offer: PortalOfferId,
    pub sink_offer: PortalOfferId,
    pub executable_offer: Option<PortalOfferId>,
    pub report_offer: Option<PortalOfferId>,
    pub root: PlaceOffer,
    pub cwd: PlaceOffer,
    pub designated: Vec<DesignatedOffer>,

    pub capability_offers: Vec<CapabilityOffer>,
    pub task_group_offer: Option<PortalOfferId>,
}

#[derive(Debug)]
pub struct ExecuteResponse {
    pub status: u32,
    pub process_offer: Option<PortalOfferId>,
    pub message: String,
}

#[derive(Debug, Clone, Copy)]
pub struct CapabilityOffer {
    pub capability: CapabilityID,
    pub offer_id: PortalOfferId,
}

#[derive(Debug, Clone)]
pub struct DesignatedOffer {
    pub path: String,
    pub place: PlaceOffer,
    pub creatable: bool,
    pub explicit: bool,
}

pub const LAUNCHER_SERVICE: ServiceDescriptor = ServiceDescriptor {
    path: "/Services/Launcher",
    capability: CAP_LAUNCHER_CONNECT,
    rights: AccessRights::READ.union(AccessRights::WRITE),
};
pub const METADATA_RECORD: RecordDescriptor = RecordDescriptor {
    id: TYPE_FIRST_RECORD,
    name: "vespertine.launcher.AppMetadata",
    version: 1,
    fields: &[("app_id", TEXT), ("display_name", TEXT)],
};
pub const EXECUTE_RECORD: RecordDescriptor = RecordDescriptor {
    id: TYPE_FIRST_RECORD + 1,
    name: "vespertine.launcher.Execute",
    version: 7,
    fields: &[
        ("app_name", TEXT),
        ("arguments", FieldType::list(TEXT)),
        ("source_offer", NUMBER),
        ("sink_offer", NUMBER),
        ("executable_offer", NUMBER),
        ("report_offer", NUMBER),
        ("root_offer", NUMBER),
        ("root_rights", NUMBER),
        ("root_below", NUMBER),
        ("cwd_offer", NUMBER),
        ("cwd_rights", NUMBER),
        ("cwd_below", NUMBER),
        ("designated_paths", FieldType::list(TEXT)),
        ("designated_offers", FieldType::list(NUMBER)),
        ("designated_rights", FieldType::list(NUMBER)),
        ("designated_below", FieldType::list(NUMBER)),
        ("designated_flags", FieldType::list(NUMBER)),
        ("capabilities", FieldType::list(NUMBER)),
        ("offers", FieldType::list(NUMBER)),
        ("task_group_offer", NUMBER),
    ],
};

fn optional(value: u64) -> Result<Option<usize>, Error> { if value == 0 { Ok(None) } else { positive(value).map(Some) } }

fn byte(value: u64) -> Result<u8, Error> { u8::try_from(value).map_err(|_| Error::invalid_encoding("mode exceeds u8".into())) }

fn positive(value: u64) -> Result<usize, Error> {
    usize::try_from(value).ok().filter(|&n| n != 0).ok_or_else(|| Error::invalid_argument("invalid capability or offer ID".into()))
}

impl AppMetadataResponse {
    fn validate(&self) -> Result<(), Error> {
        if self.app_id.len() > MAX_APP_NAME || self.display_name.len() > MAX_APP_NAME {
            return Err(Error::invalid_argument("application metadata exceeds name limit".into()));
        }
        Ok(())
    }
    pub fn encode(&self) -> Result<Vec<u8>, Error> {
        self.validate()?;
        Ok(encode_record(METADATA_RECORD, &[Text(&self.app_id), Text(&self.display_name)])?)
    }
    pub fn decode(value: &CallResult) -> Result<Self, Error> {
        let fields = METADATA_RECORD.decode_result(value)?;
        let [Text(id), Text(name)] = fields.as_slice() else {
            return Err(Error::invalid_encoding("invalid metadata fields".into()));
        };
        let result = Self { status: LAUNCHER_STATUS_OK, app_id: (*id).into(), display_name: (*name).into() };
        result.validate()?;
        Ok(result)
    }
}
impl ExecuteRequest {
    fn validate(&self) -> Result<(), Error> {
        if self.app_name.len() > MAX_APP_NAME ||
            self.arguments.len() > MAX_ARGUMENTS ||
            self.arguments.iter().any(|arg| arg.len() > MAX_ARGUMENT_LENGTH) ||
            self.capability_offers.len() > MAX_CAPABILITY_OFFERS
        {
            return Err(Error::invalid_argument("launch request exceeds service limits".into()));
        }
        if self.designated.len() > MAX_DESIGNATED || self.designated.iter().any(|d| d.path.len() > MAX_DESIGNATED_PATH) {
            return Err(Error::invalid_argument("too many or too long designated paths".into()));
        }
        if self.executable_offer == Some(0) || self.report_offer == Some(0) || self.task_group_offer == Some(0) {
            return Err(Error::invalid_argument("invalid optional offer".into()));
        }
        for designated in &self.designated {
            positive(designated.place.offer as u64)?;
        }
        for offer in [self.source_offer, self.sink_offer, self.root.offer, self.cwd.offer] {
            positive(offer as u64)?;
        }
        for (index, offer) in self.capability_offers.iter().enumerate() {
            positive(offer.offer_id as u64)?;
            positive(offer.capability.0 as u64)?;
            if self.capability_offers[..index].iter().any(|previous| previous.capability == offer.capability) {
                return Err(Error::invalid_argument("duplicate capability offer".into()));
            }
        }
        Ok(())
    }

    pub fn encode(&self) -> Result<Vec<u8>, Error> {
        self.validate()?;

        let arguments = self.arguments.iter().map(|arg| Text(arg.as_str())).collect();
        let designated_paths = self.designated.iter().map(|d| Text(d.path.as_str())).collect();
        let designated_offers = self.designated.iter().map(|d| Number(d.place.offer as u64)).collect();
        let designated_rights = self.designated.iter().map(|d| Number(d.place.rights.bits() as u64)).collect();
        let designated_below = self.designated.iter().map(|d| Number(d.place.below.bits() as u64)).collect();
        let designated_flags = self
            .designated
            .iter()
            .map(|d| Number(if d.creatable { DESIGNATED_CREATABLE } else { 0 } | if d.explicit { DESIGNATED_EXPLICIT } else { 0 }))
            .collect();

        let (ids, offers) =
            self.capability_offers.iter().map(|entry| (Number(entry.capability.0 as u64), Number(entry.offer_id as u64))).unzip();

        Ok(encode_record(
            EXECUTE_RECORD,
            &[
                Text(&self.app_name),
                List(arguments),
                Number(self.source_offer as u64),
                Number(self.sink_offer as u64),
                Number(self.executable_offer.unwrap_or(0) as u64),
                Number(self.report_offer.unwrap_or(0) as u64),
                Number(self.root.offer as u64),
                Number(self.root.rights.bits() as u64),
                Number(self.root.below.bits() as u64),
                Number(self.cwd.offer as u64),
                Number(self.cwd.rights.bits() as u64),
                Number(self.cwd.below.bits() as u64),
                List(designated_paths),
                List(designated_offers),
                List(designated_rights),
                List(designated_below),
                List(designated_flags),
                List(ids),
                List(offers),
                Number(self.task_group_offer.unwrap_or(0) as u64),
            ],
        )?)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        let fields = EXECUTE_RECORD.decode_argument(bytes)?;
        let [
            Text(name),
            List(args),
            Number(source),
            Number(sink),
            Number(executable),
            Number(report),
            Number(root_offer),
            Number(root_rights),
            Number(root_below),
            Number(cwd_offer),
            Number(cwd_rights),
            Number(cwd_below),
            List(designated_paths),
            List(designated_offers),
            List(designated_rights),
            List(designated_below),
            List(designated_flags),
            List(ids),
            List(offers),
            Number(task_group),
        ] = fields.as_slice()
        else {
            return Err(Error::invalid_encoding("invalid execute fields".into()));
        };

        if args.len() > MAX_ARGUMENTS || ids.len() != offers.len() || ids.len() > MAX_CAPABILITY_OFFERS {
            return Err(Error::invalid_argument("invalid launch list lengths".into()));
        }

        let mut arguments = Vec::with_capacity(args.len());
        for arg in args {
            let Text(arg) = arg else {
                return Err(Error::invalid_encoding("invalid launch argument".into()));
            };
            if arg.len() > MAX_ARGUMENT_LENGTH {
                return Err(Error::invalid_argument("launch argument too long".into()));
            }
            arguments.push(String::from(*arg));
        }

        let mut capability_offers = Vec::with_capacity(ids.len());
        for (id, offer) in ids.iter().zip(offers) {
            let (Number(id), Number(offer)) = (id, offer) else {
                return Err(Error::invalid_encoding("invalid capability offer fields".into()));
            };
            capability_offers.push(CapabilityOffer { capability: CapabilityID(positive(*id)?), offer_id: positive(*offer)? });
        }

        let count = designated_paths.len();
        if count > MAX_DESIGNATED ||
            [designated_offers.len(), designated_rights.len(), designated_below.len(), designated_flags.len()]
                .iter()
                .any(|&len| len != count)
        {
            return Err(Error::invalid_argument("invalid designated path lists".into()));
        }
        let mut designated = Vec::with_capacity(count);
        for index in 0..count {
            let (Text(path), Number(offer), Number(rights), Number(below)) =
                (&designated_paths[index], &designated_offers[index], &designated_rights[index], &designated_below[index])
            else {
                return Err(Error::invalid_encoding("invalid designated path fields".into()));
            };
            let Number(flags) = designated_flags[index] else {
                return Err(Error::invalid_encoding("invalid designated flags".into()));
            };
            if flags & !(DESIGNATED_CREATABLE | DESIGNATED_EXPLICIT) != 0 {
                return Err(Error::invalid_encoding("unknown designated flags".into()));
            }
            designated.push(DesignatedOffer {
                path: (*path).into(),
                place: PlaceOffer { offer: positive(*offer)?, rights: decode_rights(*rights)?, below: decode_rights(*below)? },
                creatable: flags & DESIGNATED_CREATABLE != 0,
                explicit: flags & DESIGNATED_EXPLICIT != 0,
            });
        }

        let request = Self {
            app_name: (*name).into(),
            arguments,
            source_offer: positive(*source)?,
            sink_offer: positive(*sink)?,
            executable_offer: optional(*executable)?,
            report_offer: optional(*report)?,
            root: PlaceOffer { offer: positive(*root_offer)?, rights: decode_rights(*root_rights)?, below: decode_rights(*root_below)? },
            cwd: PlaceOffer { offer: positive(*cwd_offer)?, rights: decode_rights(*cwd_rights)?, below: decode_rights(*cwd_below)? },
            designated,
            capability_offers,
            task_group_offer: optional(*task_group)?,
        };
        request.validate()?;
        Ok(request)
    }
}
pub struct Launcher {
    session: ServiceClient<Socket>,
}
impl Launcher {
    pub fn connect() -> Result<Self, Error> { Ok(Self { session: ServiceClient::connect(LAUNCHER_SERVICE)? }) }
    pub fn metadata(&mut self, app_name: &str) -> Result<AppMetadataResponse, Error> {
        let argument = encode_text(app_name, MAX_APP_NAME)?;
        match self.session.call(LAUNCHER_APP_METADATA_REQUEST, Some(&argument)) {
            Ok(result) => AppMetadataResponse::decode(&result),
            Err(CallError::Remote { code, .. }) => {
                Ok(AppMetadataResponse { status: code.get(), app_id: String::new(), display_name: String::new() })
            },
            Err(e) => Err(e.into()),
        }
    }
    pub fn execute(&mut self, request: ExecuteRequest) -> Result<ExecuteResponse, Error> {
        let argument = request.encode()?;
        match self.session.call(LAUNCHER_EXECUTE_REQUEST, Some(&argument)) {
            Ok(result) => {
                Ok(ExecuteResponse { status: LAUNCHER_STATUS_OK, process_offer: Some(positive(result.as_u64()?)?), message: String::new() })
            },
            Err(CallError::Remote { code, message }) => Ok(ExecuteResponse { status: code.get(), process_offer: None, message }),
            Err(e) => Err(e.into()),
        }
    }
    pub fn offer(&self, handle: HandleID, max_rights: AccessRights) -> Result<PortalOfferId, Error> {
        offer_handle(self.session.session_handle()?, handle, max_rights)
    }

    pub fn accept(&self, offer_id: PortalOfferId, requested_rights: AccessRights) -> Result<HandleID, Error> {
        accept_handle(self.session.session_handle()?, offer_id, requested_rights)
    }

    pub fn revoke(&self, offer_id: PortalOfferId) -> Result<(), Error> { revoke_offer(self.session.session_handle()?, offer_id) }

    pub fn launch_with_capabilities(
        &mut self,
        program: Program<'_>,
        arguments: &[String],
        stdio: Stdio,
        root: Place,
        cwd: Place,
        designated: &[Designated],
        capabilities: &[CapabilityGrant],
    ) -> Result<Process, Error> {
        self.launch_in_group(program, arguments, stdio, root, cwd, designated, capabilities, None)
    }

    pub fn launch_in_group(
        &mut self,
        program: Program<'_>,
        arguments: &[String],
        stdio: Stdio,
        root: Place,
        cwd: Place,
        designated: &[Designated],
        capabilities: &[CapabilityGrant],
        task_group: Option<&TaskGroup>,
    ) -> Result<Process, Error> {
        let mut pending_offers = Vec::new();

        let response_result = (|| {
            let source_offer = self.offer(stdio.source, AccessRights::READ)?;
            pending_offers.push(source_offer);

            let sink_offer = self.offer(stdio.sink, AccessRights::WRITE)?;
            pending_offers.push(sink_offer);

            let report_offer = if stdio.report == HandleID::NONE {
                None
            } else {
                let offer = self.offer(stdio.report, AccessRights::WRITE)?;
                pending_offers.push(offer);
                Some(offer)
            };

            let executable_offer = match program {
                Program::App(_) => None,
                Program::File { handle, .. } => {
                    let offer = self.offer(handle, AccessRights::READ | AccessRights::EXECUTE)?;
                    pending_offers.push(offer);
                    Some(offer)
                },
            };
            // always offer both, the launcher accepts only what the plan uses
            let session = self.session.session_handle()?;
            let root_offer = offer_handle_with_descendants(session, root.handle, root.rights, root.below)?;
            pending_offers.push(root_offer);

            let cwd_offer = offer_handle_with_descendants(session, cwd.handle, cwd.rights, cwd.below)?;
            pending_offers.push(cwd_offer);

            let mut designated_offers = Vec::with_capacity(designated.len());
            for item in designated {
                let offer = offer_handle_with_descendants(session, item.place.handle, item.place.rights, item.place.below)?;
                pending_offers.push(offer);
                designated_offers.push(DesignatedOffer {
                    path: item.path.clone(),
                    place: PlaceOffer { offer, rights: item.place.rights, below: item.place.below },
                    creatable: item.creatable,
                    explicit: item.explicit,
                });
            }

            if capabilities.len() > MAX_CAPABILITY_OFFERS {
                return Err(Error::invalid_argument("too many capabilities".into()));
            }

            let mut capability_offers = Vec::with_capacity(capabilities.len());

            for grant in capabilities {
                if capability_offers.iter().any(|offer: &CapabilityOffer| offer.capability == grant.capability) {
                    return Err(Error::invalid_argument("duplicate capability".into()));
                }

                let offer_id = self.offer(grant.id, grant.rights)?;

                pending_offers.push(offer_id);

                capability_offers.push(CapabilityOffer { capability: grant.capability, offer_id });
            }

            let task_group_offer = match task_group {
                Some(group) => {
                    let offer = self.offer(group.handle(), AccessRights::READ | AccessRights::WRITE | AccessRights::MUTATE)?;
                    pending_offers.push(offer);
                    Some(offer)
                },
                None => None,
            };

            self.execute(ExecuteRequest {
                app_name: program.name().into(),
                arguments: arguments.to_vec(),
                source_offer,
                sink_offer,
                executable_offer,
                report_offer,
                root: PlaceOffer { offer: root_offer, rights: root.rights, below: root.below },
                cwd: PlaceOffer { offer: cwd_offer, rights: cwd.rights, below: cwd.below },
                designated: designated_offers,
                capability_offers,
                task_group_offer,
            })
        })();

        for offer_id in pending_offers {
            let _ = self.revoke(offer_id);
        }

        let response = response_result?;

        if response.status != LAUNCHER_STATUS_OK {
            return Err(match response.status {
                LAUNCHER_STATUS_NOT_FOUND => Error::not_found(response.message),

                LAUNCHER_STATUS_INVALID_REQUEST => Error::invalid_argument(response.message),

                LAUNCHER_STATUS_LAUNCH_FAILED => Error::unknown(response.message),

                _ => Error::unknown("Launcher returned an unknown status".into()),
            });
        }

        let process_offer = response
            .process_offer
            .ok_or_else(|| Error::invalid_argument("successful launch response omitted process capability".into()))?;

        let process_handle = self.accept(process_offer, AccessRights::READ | AccessRights::WRITE)?;

        Ok(Process::from_handle(process_handle))
    }

    pub fn launch(&mut self, program: Program<'_>, arguments: &[String], stdio: Stdio, root: Place, cwd: Place) -> Result<Process, Error> {
        self.launch_with_capabilities(program, arguments, stdio, root, cwd, &[], env::capabilities())
    }
}

pub fn cwd_rights(below: AccessRights) -> AccessRights { AccessRights::TRAVERSE | AccessRights::LIST | below.directory_operations() }

/// a directory-like handle and exactly the rights held on it
#[derive(Debug, Clone, Copy)]
pub struct Place {
    pub handle: HandleID,
    pub rights: AccessRights,
    pub below: AccessRights,
}

impl Place {
    pub fn root() -> Self { Self { handle: env::root(), rights: env::root_rights(), below: env::root_descendant_rights() } }

    pub fn cwd() -> Self { Self { handle: env::cwd(), rights: env::cwd_rights(), below: env::cwd_descendant_rights() } }
}

#[derive(Debug, Clone, Copy)]
pub struct PlaceOffer {
    pub offer: PortalOfferId,
    pub rights: AccessRights,
    pub below: AccessRights,
}

fn decode_rights(value: u64) -> Result<AccessRights, Error> {
    u8::try_from(value).map(AccessRights::from).map_err(|_| Error::invalid_encoding("invalid rights".into()))
}

/// a path resolved from an argument, holding the handle it will be offered with
pub struct Designated {
    pub path: String,
    pub place: Place,
    pub creatable: bool,
    pub explicit: bool,
}

impl Drop for Designated {
    fn drop(&mut self) { let _ = sys_close(self.place.handle); }
}

/// resolve every argument (and the value of `key=value` arguments) that names something in the caller's view.
/// over-approximates on purpose: the launcher keeps only what the app's [arguments] grant allows, and the user typed every one of these
pub fn designate(args: &[String], root: HandleID, cwd: HandleID) -> Vec<Designated> {
    let mut found: Vec<Designated> = Vec::new();
    for arg in args {
        let value = arg.split_once('=').map(|(_, value)| value);
        for candidate in core::iter::once(arg.as_str()).chain(value) {
            if found.len() >= MAX_DESIGNATED || candidate.is_empty() || candidate == "-" {
                continue;
            }
            if let Some(item) = designate_one(candidate, root, cwd) {
                if !found.iter().any(|existing| existing.path == item.path) {
                    found.push(item);
                }
            }
        }
    }
    found
}

/// what run hands over
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    Read,
    Write,
}

impl Access {
    /// rights on a granted file
    fn file(self) -> AccessRights {
        match self {
            Self::Read => AccessRights::READ,
            Self::Write => AccessRights::READ | AccessRights::WRITE,
        }
    }

    /// rights below a granted directory
    fn below(self) -> AccessRights {
        let read = AccessRights::TRAVERSE | AccessRights::LIST | AccessRights::READ;
        match self {
            Self::Read => read,
            Self::Write => read | AccessRights::WRITE | AccessRights::CREATE | AccessRights::REMOVE,
        }
    }
}

/// hand `path` to the next launch with exactly `access`, for the shell's `run`.
/// unlike designate this fails loudly because the user asked for these rights by name
pub fn grant(candidate: &str, access: Access, root: HandleID, cwd: HandleID) -> Result<Designated, Error> {
    let path = Path::new(candidate);
    path.validate().map_err(Error::from)?;
    let explicit = |path, place, creatable| Designated { path, place, creatable, explicit: true };

    let below = access.below();
    let as_dir = open_directory_from(&path, root, cwd, cwd_rights(below), below);
    match as_dir {
        Ok(handle) => {
            let view = ManuallyDrop::new(Dir::from_handle(handle)).view_path();
            let view = view.inspect_err(|_| {
                let _ = sys_close(handle);
            })?;
            return Ok(explicit(view, Place { handle, rights: cwd_rights(below), below }, false));
        },
        Err(ref error) if error.kind == ErrorKind::NotFound => {
            if access != Access::Write {
                return Err(Error::not_found(format!("'{candidate}' doesn't exist")));
            }
            let mut slot =
                designate_creatable(candidate, root, cwd).ok_or_else(|| Error::access_denied(format!("cannot create '{candidate}'")))?;
            slot.explicit = true;
            return Ok(slot);
        },
        // not a directory, or not one we can open like this: try it as a file
        Err(_) => {},
    }

    let (parent, name) = split_name(candidate).ok_or_else(|| Error::invalid_argument(format!("cannot grant '{candidate}'")))?;
    let parent = open_directory_from(&Path::new(parent), root, cwd, AccessRights::TRAVERSE, AccessRights::new())?;
    let parent_path = ManuallyDrop::new(Dir::from_handle(parent)).view_path();
    let _ = sys_close(parent);
    let view = join(&parent_path?, name);

    let rights = access.file();
    match resolve_from(&path, root, cwd, rights) {
        Ok(handle) => Ok(explicit(view, Place { handle, rights, below: AccessRights::new() }, false)),
        // a directory we lack the rights for says more than the file attempt does
        Err(error) => Err(match as_dir {
            Err(dir) if dir.kind == ErrorKind::AccessDenied => dir,
            _ => error,
        }),
    }
}

fn designate_one(candidate: &str, root: HandleID, cwd: HandleID) -> Option<Designated> {
    let path = Path::new(candidate);
    path.validate().ok()?;

    // directories: the strongest delegable rights the view allows, then read-only, then none
    let ceiling = env::root_descendant_rights();
    let read = AccessRights::READ | AccessRights::TRAVERSE | AccessRights::LIST;
    for below in [ceiling, ceiling & read, AccessRights::new()] {
        match open_directory_from(&path, root, cwd, cwd_rights(below), below) {
            Ok(handle) => {
                let view = ManuallyDrop::new(Dir::from_handle(handle)).view_path();
                return match view {
                    Ok(path) => Some(Designated {
                        path,
                        place: Place { handle, rights: cwd_rights(below), below },
                        creatable: false,
                        explicit: false,
                    }),
                    Err(_) => {
                        let _ = sys_close(handle);
                        None
                    },
                };
            },
            Err(error) if error.kind == ErrorKind::AccessDenied => continue,
            Err(error) if error.kind == ErrorKind::NotFound => return designate_creatable(candidate, root, cwd),
            // not a directory: try it as a file below
            Err(_) => break,
        }
    }

    // files and other objects: the view path is the parent's plus the name
    let (parent, name) = split_name(candidate)?;
    let parent = open_directory_from(&Path::new(parent), root, cwd, AccessRights::TRAVERSE, AccessRights::new()).ok()?;
    let parent_path = ManuallyDrop::new(Dir::from_handle(parent)).view_path();
    let _ = sys_close(parent);
    let view = join(&parent_path.ok()?, name);

    for rights in [AccessRights::READ | AccessRights::WRITE, AccessRights::READ, AccessRights::WRITE] {
        match resolve_from(&path, root, cwd, rights) {
            Ok(handle) => {
                return Some(Designated {
                    path: view,
                    place: Place { handle, rights, below: AccessRights::new() },
                    creatable: false,
                    explicit: false,
                });
            },
            Err(error) if error.kind == ErrorKind::AccessDenied => continue,
            Err(_) => return None,
        }
    }
    None
}

/// `candidate` as (parent path, name), or None for names that can't be bound
fn split_name(candidate: &str) -> Option<(&str, &str)> {
    let (parent, name) = match candidate.rsplit_once('/') {
        Some(("", name)) => ("/", name),
        Some(split) => split,
        None => (".", candidate),
    };
    (!name.is_empty() && name != "." && name != "..").then_some((parent, name))
}

fn join(parent: &str, name: &str) -> String { if parent == "/" { format!("/{name}") } else { format!("{parent}/{name}") } }

/// a name that doesn't exist yet: offer its parent with just enough to create it.
/// fails quietly if the caller couldn't create there itself
fn designate_creatable(candidate: &str, root: HandleID, cwd: HandleID) -> Option<Designated> {
    let (parent, name) = split_name(candidate)?;
    let (rights, below) = (AccessRights::TRAVERSE | AccessRights::CREATE, AccessRights::READ | AccessRights::WRITE);
    let handle = open_directory_from(&Path::new(parent), root, cwd, rights, below).ok()?;
    let Ok(parent_path) = ManuallyDrop::new(Dir::from_handle(handle)).view_path() else {
        let _ = sys_close(handle);
        return None;
    };
    Some(Designated { path: join(&parent_path, name), place: Place { handle, rights, below }, creatable: true, explicit: false })
}
