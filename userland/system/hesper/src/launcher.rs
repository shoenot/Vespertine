use core::num::NonZeroU32;

use vespertine_abi::UserID;
use vespertine_abi::app::hesper::{
    HESPER_APP_METADATA_REQUEST,
    HESPER_EXECUTE_REQUEST,
    HESPER_STATUS_INVALID_REQUEST,
    HESPER_STATUS_LAUNCH_FAILED,
    HESPER_STATUS_NOT_FOUND,
    HESPER_STATUS_OK,
};
use vespertine_abi::tag::{
    CAP_FRAMEBUFFER,
    CAP_LIBC,
    CAP_PROCMAN,
};
use vstd::broker::Broker;
use vstd::fs::resolve;
use vstd::hesper::{
    AppMetadataResponse,
    CapabilityOffer,
    ExecuteRequest,
    MAX_APP_NAME,
    METADATA_RECORD,
};
use vstd::launch_adapter::environment;
use vstd::log::SystemLog;
use vstd::packet::types::string::decode_text;
use vstd::packet::{
    ReplyWriter,
    Request,
    encode_u64_value,
};
use vstd::portal::{
    accept_handle,
    offer_handle,
    revoke_offer,
};
use vstd::prelude::*;
use vstd::vreg::{
    ResolvedApplication,
    VRegistryClient,
};
use vstd::{
    Exec,
    NamespaceRights,
    Process,
};
use vsys::{
    sys_close,
    sys_yield,
};

use crate::meta::load_manifest;
use crate::policy::{
    CapabilityPolicy,
    LaunchPolicy,
    PolicyStore,
};

const LAUNCH_ADAPTERS: &[(&str, &str)] = &[("posix", "/System/Core/posixer")];

struct AcceptedHandle {
    handle: HandleID,
}

impl AcceptedHandle {
    fn accept(session: HandleID, offer_id: usize, rights: AccessRights) -> Result<Self, Error> {
        let handle = accept_handle(session, offer_id, rights)?;
        Ok(Self { handle })
    }

    fn handle(&self) -> HandleID { self.handle }
}

impl Drop for AcceptedHandle {
    fn drop(&mut self) { let _ = sys_close(self.handle); }
}

struct AcceptedCapability {
    handle: AcceptedHandle,
    policy: CapabilityPolicy,
}

fn connect_registry() -> Result<VRegistryClient, Error> {
    let context = |error: Error| error.context("cannot connect to VReg");
    for _ in 0..100 {
        match VRegistryClient::connect() {
            Ok(client) => return Ok(client),
            Err(error) if error.kind == ErrorKind::NotFound => sys_yield(),
            Err(error) => return Err(context(error)),
        }
    }
    Err(Error::unknown("VReg service did not appear".into()))
}

fn resolve_request(name: &str) -> Result<ResolvedApplication, Error> {
    let mut registry = connect_registry()?;
    registry.resolve(name).map_err(|error| error.context(format_args!("cannot resolve application '{name}' through VReg")))
}

fn failure(replies: &ReplyWriter<'_, Socket>, id: u32, status: u32, message: &str) -> Result<(), Error> {
    let code = NonZeroU32::new(status).ok_or_else(|| Error::invalid_argument("missing launch failure code".into()))?;
    replies.failure(id, code, if message.len() <= 4096 { message } else { "application launch failed" })
}
pub fn handle_request(
    socket: &Socket, replies: &mut ReplyWriter<'_, Socket>, request: Request<'_>, log: &SystemLog, policy: &PolicyStore,
    caller_user: UserID,
) -> Result<(), Error> {
    let Request { id, operation, arguments } = request;
    match operation {
        HESPER_APP_METADATA_REQUEST => {
            let name = match decode_text(arguments, MAX_APP_NAME) {
                Ok(name) => name,
                Err(e) => return failure(replies, id, HESPER_STATUS_INVALID_REQUEST, &e.to_string()),
            };
            match resolve_request(&name) {
                Ok(app) => {
                    let metadata = AppMetadataResponse { status: HESPER_STATUS_OK, app_id: app.app_id, display_name: app.display_name };
                    let bytes = metadata.encode()?;
                    replies.describe(METADATA_RECORD)?;
                    replies.success(id, &bytes)
                },
                Err(error) => {
                    let status = if error.kind == ErrorKind::NotFound { HESPER_STATUS_NOT_FOUND } else { HESPER_STATUS_LAUNCH_FAILED };
                    let _ = log.write_string(format!("Hesper metadata lookup failed: {error:?}"));
                    failure(replies, id, status, "application metadata lookup failed")
                },
            }
        },
        HESPER_EXECUTE_REQUEST => match ExecuteRequest::decode(arguments) {
            Ok(request) => handle_execute(socket, replies, id, request, log, policy, caller_user),
            Err(e) => failure(replies, id, HESPER_STATUS_INVALID_REQUEST, &e.to_string()),
        },
        _ => failure(replies, id, HESPER_STATUS_INVALID_REQUEST, "unknown launcher operation"),
    }
}

struct PreparedLaunch {
    app: ResolvedApplication,
    policy: LaunchPolicy,
    adapter_path: Option<&'static str>,
}

fn resolve_launch_adapter(id: &str) -> Result<&'static str, Error> {
    LAUNCH_ADAPTERS
        .iter()
        .find_map(|&(name, path)| (name == id).then_some(path))
        .ok_or_else(|| Error::invalid_argument(format!("unknown launch adapter '{id}'")))
}

struct PrepareError {
    status: u32,
    error: Error,
    public_message: Option<&'static str>,
}

impl PrepareError {
    fn invalid(error: Error, public_message: Option<&'static str>) -> Self {
        Self { status: HESPER_STATUS_INVALID_REQUEST, error, public_message }
    }
}

fn prepare_launch(name: &str, policies: &PolicyStore) -> Result<PreparedLaunch, PrepareError> {
    let app = resolve_request(&name).map_err(|error| {
        let status = if error.kind == ErrorKind::NotFound { HESPER_STATUS_NOT_FOUND } else { HESPER_STATUS_LAUNCH_FAILED };
        PrepareError { status, error, public_message: None }
    })?;

    let manifest = load_manifest(&app.bundle).map_err(|e| PrepareError::invalid(e, Some("Application manifest is invalid")))?;

    if manifest.application.id != app.app_id {
        return Err(PrepareError::invalid(
            Error::access_denied("Registry app ID does not match bundle manifest".into()),
            Some("Application registry app ID does not match bundle manifest"),
        ));
    }

    let policy = policies.resolve(&app.app_id, &manifest).map_err(|e| PrepareError::invalid(e, None))?;

    let adapter_path = manifest
        .application
        .launch_adapter
        .as_deref()
        .map(resolve_launch_adapter)
        .transpose()
        .map_err(|error| PrepareError::invalid(error, Some("Invalid launch adapter")))?;

    Ok(PreparedLaunch { app, policy, adapter_path })
}

pub struct LaunchHandles {
    pub source: HandleID,
    pub sink: HandleID,
    pub cwd: HandleID,
}

fn run_launch_adapter(path: &str, user: UserID, app_id: &str) -> Result<Vec<(String, String)>, Error> {
    let rights = AccessRights::READ | AccessRights::TRAVERSE | AccessRights::LIST;

    let (session, child) = Socket::new_pair()?;
    let helper = Exec::open(&Path::new(path), path.into())?
        .source(child.handle())
        .sink(child.handle())
        .user(user)
        .namespace_rights(NamespaceRights::from_access_rights(rights))
        .spawn()
        .map_err(|error| error.context(format_args!("starting launch adapter '{path}'")))?;

    drop(child);
    let result = environment(&session, app_id).map_err(|error| error.context(format_args!("launch adapter '{path}'")));

    if result.is_err() {
        let _ = helper.send_kill();
    }

    result
}

fn spawn_application(
    launch: PreparedLaunch, user: UserID, handles: LaunchHandles, args: &[String], capabilities: &[AcceptedCapability],
) -> Result<Process, Error> {
    let PreparedLaunch { app, policy, adapter_path } = launch;
    let binary_path = format!("{}/bin/{}", app.bundle, app.binary);
    let mut exec = Exec::open(&Path::new(&binary_path), app.binary)?
        .start_suspended()
        .args(args)
        .source(handles.source)
        .sink(handles.sink)
        .cwd(handles.cwd, policy.cwd_rights)
        .namespace_rights(policy.namespace_rights)
        .user(user);

    for grant in capabilities {
        exec = exec.grant_new(grant.handle.handle(), grant.policy.capability, grant.policy.rights)?;
    }

    if let Some(path) = adapter_path {
        for (name, value) in run_launch_adapter(path, user, &app.app_id)? {
            exec = exec.env(&name, &value);
        }
    }

    exec.spawn()
}

fn handle_execute(
    socket: &Socket, replies: &ReplyWriter<'_, Socket>, request_id: u32, request: ExecuteRequest, log: &SystemLog, policy: &PolicyStore,
    caller_user: UserID,
) -> Result<(), Error> {
    let launch = match prepare_launch(&request.app_name, policy) {
        Ok(launch) => launch,
        Err(e) => {
            let message = e.public_message.map(String::from).unwrap_or_else(|| e.error.to_string());
            let _ = log.write_string(format!("Hesper launch preparation failed: {:?}", e.error));
            return failure(replies, request_id, e.status, &message);
        },
    };
    let policy = &launch.policy;

    let session = socket.handle();
    let accepted = (|| {
        let source = AcceptedHandle::accept(session, request.source_offer, AccessRights::READ)
            .map_err(|error| error.context("cannot accept standard-input offer"))?;
        let sink = AcceptedHandle::accept(session, request.sink_offer, AccessRights::WRITE)
            .map_err(|error| error.context("cannot accept standard-output offer"))?;
        let cwd = AcceptedHandle::accept(session, request.cwd_offer, policy.cwd_rights)
            .map_err(|error| error.context("cannot accept working-directory offer"))?;
        Ok::<_, Error>((source, sink, cwd))
    })();

    let (source, sink, cwd) = match accepted {
        Ok(handles) => handles,
        Err(error) => {
            let _ = log.write_string(format!("Hesper could not accept launch handles: {error:?}"));
            return failure(replies, request_id, HESPER_STATUS_INVALID_REQUEST, &error.to_string());
        },
    };

    let mut system_capabilities = Vec::new();
    let mut caller_capabilities = Vec::new();

    for capability in &policy.capabilities {
        match request_system_capability(*capability) {
            Ok(Some(capability)) => system_capabilities.push(capability),
            Ok(None) => caller_capabilities.push(*capability),
            Err(error) => {
                let _ = log.write_string(format!("Hesper launch policy denied the request: {error:?}"));
                return failure(replies, request_id, HESPER_STATUS_INVALID_REQUEST, "application launch policy denied the request");
            },
        }
    }

    let mut accepted_capabilities = match accept_capabilities(session, &request.capability_offers, &caller_capabilities) {
        Ok(capabilities) => capabilities,

        Err(error) => {
            let _ = log.write_string(format!("Hesper could not accept a launch capability: {error:?}"));
            return failure(replies, request_id, HESPER_STATUS_INVALID_REQUEST, "required launch capability was not offered");
        },
    };

    accepted_capabilities.extend(system_capabilities);

    let spawn_result = spawn_application(
        launch,
        caller_user,
        LaunchHandles { source: source.handle(), sink: sink.handle(), cwd: cwd.handle() },
        &request.arguments,
        &accepted_capabilities,
    );

    let process = match spawn_result {
        Ok(process) => process,

        Err(error) => {
            let _ = log.write_string(format!("Hesper could not spawn the application: {error:?}"));
            return failure(replies, request_id, HESPER_STATUS_LAUNCH_FAILED, &error.to_string());
        },
    };

    let process_offer = match offer_handle(session, process.handle(), AccessRights::READ | AccessRights::WRITE) {
        Ok(offer) => offer,
        Err(error) => {
            let _ = log.write_string(format!("Hesper could not offer the process handle: {error:?}"));
            return failure(replies, request_id, HESPER_STATUS_LAUNCH_FAILED, "failed to return process capability");
        },
    };

    if let Err(error) = replies.success(request_id, &encode_u64_value(process_offer as u64)) {
        // the client never learned the offer id.
        let _ = revoke_offer(session, process_offer);
        return Err(error);
    }
    Ok(())
}

pub fn spawn_local(name: &str, policies: &PolicyStore, user: UserID, handles: LaunchHandles) -> Result<Process, Error> {
    let launch = prepare_launch(name, policies).map_err(|e| e.error)?;
    let mut capabilities = Vec::new();

    for &grant in &launch.policy.capabilities {
        let capability = request_system_capability(grant)?
            .ok_or_else(|| Error::invalid_argument(format!("Local launch of '{name}' requires a caller-supplied capability")))?;
        capabilities.push(capability);
    }

    spawn_application(launch, user, handles, &[], &capabilities)
}

fn request_system_capability(policy: CapabilityPolicy) -> Result<Option<AcceptedCapability>, Error> {
    match policy.capability {
        CAP_LIBC => {
            let handle = resolve(&Path::new("/System/Libraries/libc.so"), policy.rights)
                .map_err(|error| error.context("cannot open system libc for the loader"))?;
            Ok(Some(AcceptedCapability { handle: AcceptedHandle { handle }, policy }))
        },
        CAP_PROCMAN => {
            let broker_handle = resolve(&Path::new("/System/Services/ProcManager"), AccessRights::READ)?;
            let broker = Broker::from_handle(broker_handle);
            let handle = broker.request(policy.capability, policy.rights)?;

            Ok(Some(AcceptedCapability { handle: AcceptedHandle { handle }, policy }))
        },
        CAP_FRAMEBUFFER => {
            let handle = resolve(&Path::new("/Devices/Framebuffer"), policy.rights)?;
            Ok(Some(AcceptedCapability { handle: AcceptedHandle { handle }, policy }))
        },
        _ => Ok(None),
    }
}

fn accept_capabilities(
    session: HandleID, offers: &[CapabilityOffer], policies: &[CapabilityPolicy],
) -> Result<Vec<AcceptedCapability>, Error> {
    let mut accepted = Vec::with_capacity(policies.len());

    for policy in policies {
        let offer = offers
            .iter()
            .find(|offer| offer.capability == policy.capability)
            .ok_or_else(|| Error::access_denied("required capability was not offered".into()))?;

        let handle = AcceptedHandle::accept(session, offer.offer_id, policy.rights)?;

        accepted.push(AcceptedCapability { handle, policy: *policy });
    }

    Ok(accepted)
}
