use std::num::NonZeroU32;
use std::sync::Arc;
use std::thread;

use vespertine_abi::app::launcher::*;
use vespertine_abi::tag::{
    CAP_LAUNCHER_CONNECT,
    CAP_SPAWNER_CONNECT,
    is_attachment,
};
use vespertine_abi::{
    AccessRights as R,
    Delegation,
};
use vstd::Process;
use vstd::launcher::{
    DesignatedOffer,
    ExecuteRequest,
    NULL_REPORT,
    NULL_SINK,
    NULL_SOURCE,
    PlaceOffer,
    cwd_rights,
};
use vstd::log::SystemLog;
use vstd::packet::{
    ReplyWriter,
    Request,
    ServicePacketReader,
    decode_request,
    encode_u64_value,
};
use vstd::portal::{
    accept_handle,
    accept_handle_with_descendants,
    create_portal,
    offer_handle,
    revoke_offer,
};
use vstd::prelude::*;
use vstd::socket::Socket;
use vsys::sys_duplicate;

use crate::construct::{
    AbsPath,
    Granted,
    Slot,
    construct,
};
use crate::handle::Owned;
use crate::launch::{
    Designation,
    Inputs,
    Launcher,
    Program,
};
use crate::plan::{
    LaunchPlan,
    Root,
};

const SESSION_STACK: usize = 64 * 1024;

pub enum LaunchAuthority {
    Spawn,
    Launch(Option<Arc<LaunchPlan>>),
}

struct Endpoint {
    launcher: Arc<Launcher>,
    authority: LaunchAuthority,
}

pub fn endpoint(launcher: Arc<Launcher>, authority: LaunchAuthority, delegation: Delegation) -> Result<Slot, Error> {
    let tag = if matches!(authority, LaunchAuthority::Spawn) { CAP_SPAWNER_CONNECT } else { CAP_LAUNCHER_CONNECT };
    let (portal, accept) = create_portal(tag, R::READ | R::WRITE)?;
    let handle = Owned::new(sys_duplicate(portal.handle(), R::READ, R::new())?);
    let endpoint = Arc::new(Endpoint { launcher, authority });

    thread::Builder::new()
        .stack_size(SESSION_STACK)
        .spawn(move || {
            let mut bytes = [0; 8];
            loop {
                match accept.read_exact_or_eof(&mut bytes) {
                    Ok(true) => {
                        if let Err(error) = serve(bytes, endpoint.clone()) {
                            let _ = endpoint.launcher.log.write_string(format!("dawn: launcher session: {error:?}"));
                        }
                    },
                    Ok(false) => break,
                    Err(error) => {
                        let _ = endpoint.launcher.log.write_string(format!("dawn: launcher accept: {error:?}"));
                        break;
                    },
                }
            }
        })
        .map_err(Error::from)?;

    Ok(Slot { tag, handle, rights: R::READ, descendant_rights: R::new(), delegation })
}

fn serve(bytes: [u8; 8], endpoint: Arc<Endpoint>) -> Result<(), Error> {
    let launcher = endpoint.launcher.clone();
    let log = launcher.log.clone();
    let word = |at: usize| HandleID(u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]) as usize);
    let socket = Socket::from_handle(word(0));
    let caller = Process::from_handle(word(4));
    thread::Builder::new()
        .stack_size(SESSION_STACK)
        .spawn(move || {
            let serve = || -> Result<(), Error> {
                if caller.info()?.user != launcher.account.identity.user() {
                    return Err(Error::access_denied("launcher caller is outside the desktop account".into()));
                }
                drop(caller);
                let mut replies = ReplyWriter::new(&socket);
                let mut packets = ServicePacketReader::service();
                while let Some(frame) = packets.read_packet(&socket)? {
                    handle(&endpoint, &socket, &mut replies, decode_request(frame.as_ref())?, &log)?;
                }
                Ok(())
            };

            if let Err(error) = serve() {
                let _ = log.write_string(format!("dawn: launcher session ended: {error:?}"));
            }
        })
        .map(|_| ())
        .map_err(Error::from)
}

fn handle(
    endpoint: &Endpoint,
    socket: &Socket,
    replies: &mut ReplyWriter<'_, Socket>,
    request: Request<'_>,
    log: &SystemLog,
) -> Result<(), Error> {
    let Request { id, operation, arguments } = request;
    let result = match (&endpoint.authority, operation) {
        (LaunchAuthority::Spawn, SPAWN_REQUEST) | (LaunchAuthority::Launch(_), LAUNCH_REQUEST) => {
            start(endpoint, socket, replies, id, arguments, log)
        },
        _ => Err(Error::invalid_argument("unknown launcher operation".into())),
    };

    let Err(error) = result else { return Ok(()) };
    let _ = log.write_string(format!("dawn: launcher request {operation:#x} failed: {error:?}"));
    let status = match error.kind {
        ErrorKind::NotFound => LAUNCHER_STATUS_NOT_FOUND,
        ErrorKind::AccessDenied => LAUNCHER_STATUS_DENIED,
        ErrorKind::NotExecutable => LAUNCHER_STATUS_NOT_EXECUTABLE,
        ErrorKind::InvalidArgument | ErrorKind::InvalidEncoding => LAUNCHER_STATUS_INVALID_REQUEST,
        _ => LAUNCHER_STATUS_LAUNCH_FAILED,
    };
    let message = error.to_string();
    let message = if message.len() <= 4096 { message.as_str() } else { "application launch failed" };
    Ok(replies.failure(id, NonZeroU32::new(status).expect("failure statuses are nonzero"), message)?)
}

fn execute(endpoint: &Endpoint, socket: &Socket, request: ExecuteRequest, log: &SystemLog) -> Result<Option<Process>, Error> {
    let launcher = &endpoint.launcher;
    let spawn = matches!(endpoint.authority, LaunchAuthority::Spawn);
    if spawn && (request.bundle_only || !request.designated.is_empty()) {
        return Err(Error::invalid_argument("application options require launch".into()));
    }
    if !spawn && request.exec_path.is_some() {
        return Err(Error::invalid_argument("executable paths require spawn".into()));
    }
    let session = socket.handle();
    let image = request.executable_offer.map(|offer| accept_handle(session, offer, R::READ | R::EXECUTE).map(Owned::from)).transpose()?;
    let prepared = match &endpoint.authority {
        LaunchAuthority::Spawn => launcher.prepare_spawn(&request.app_name, request.entrypoint.as_deref(), image, request.exec_path)?,
        LaunchAuthority::Launch(plan) => {
            let caller = plan.as_deref();
            if let Some(image) = image {
                let Some(prepared) = launcher.prepare_file(&request.app_name, image, caller, request.bundle_only)? else {
                    return Ok(None);
                };
                prepared
            } else {
                launcher.prepare_application(&request.app_name, request.entrypoint.as_deref(), caller)?
            }
        },
    };

    let channel = |offer, rights, bit| -> Result<Option<Owned>, Error> {
        if request.null_channels & bit != 0 {
            return Owned::duplicate(launcher.caps.null, rights);
        }
        Ok((offer != 0).then(|| accept_handle(session, offer, rights).map(Owned::from)).transpose()?)
    };
    let source = channel(request.source_offer, R::READ, NULL_SOURCE)?;
    let sink = channel(request.sink_offer, R::WRITE, NULL_SINK)?;
    let report = channel(request.report_offer.unwrap_or(0), R::WRITE, NULL_REPORT)?;
    let accept_place = |place: &PlaceOffer, rights: R, below: R| -> Result<Granted, Error> {
        let handle = Owned::from(accept_handle_with_descendants(session, place.offer, rights, below)?);
        Ok(Granted { handle, rights, below })
    };
    let (root, cwd) = match prepared.plan.root {
        Root::Spawn => {
            let inherit = |p: &PlaceOffer| accept_place(p, p.rights, p.below).map(Some);
            (inherit(&request.root)?, inherit(&request.cwd)?)
        },
        Root::Inherit(ceiling) => {
            let root = accept_place(&request.root, request.root.rights & ceiling, ceiling & request.root.below)?;
            let below = ceiling & request.cwd.below;
            let cwd = accept_place(&request.cwd, request.cwd.rights & ceiling & cwd_rights(below), below)?;
            (Some(root), Some(cwd))
        },
        Root::Build => {
            let below = prepared.plan.cwd & request.cwd.below;
            (None, Some(accept_place(&request.cwd, request.cwd.rights & cwd_rights(below), below)?))
        },
    };
    let mut designated = Vec::new();
    let mut dropped = Vec::new();
    if matches!(prepared.plan.root, Root::Build) {
        for item in &request.designated {
            let ceiling = if item.explicit { prepared.plan.run } else { prepared.plan.arguments };
            if ceiling.is_empty() && !item.explicit {
                continue;
            }
            match designation(item, ceiling, &accept_place)? {
                Ok(designation) => {
                    if designation.explicit {
                        let granted = &designation.granted;
                        let _ = log.write_string(format!(
                            "dawn: {}: run granted {} ({:?}, below {:?})",
                            request.app_name, item.path, granted.rights, granted.below
                        ));
                    }
                    designated.push(designation);
                },
                Err(reason) if item.explicit => {
                    return Err(Error::access_denied(format!("cannot grant {}: {reason}", item.path)));
                },
                Err(reason) => dropped.push(format!("{} ({reason})", item.path)),
            }
        }
    }
    if !dropped.is_empty() {
        let _ = log.write_string(format!("dawn: {}: dropped designated {}", request.app_name, dropped.join(", ")));
    }

    let mut offered = Vec::new();
    for item in &request.capability_offers {
        if spawn {
            let handle = accept_handle_with_descendants(session, item.offer_id, item.rights, item.below)?;
            offered.push(Slot {
                tag: item.capability,
                handle: handle.into(),
                rights: item.rights,
                descendant_rights: item.below,
                delegation: Delegation::Inheritable,
            });
            continue;
        }
        if !is_attachment(item.capability) {
            continue;
        }
        let rights = item.rights;
        if rights.is_empty() || !(R::READ | R::WRITE).contains(rights) {
            return Err(Error::invalid_argument("invalid attachment rights".into()));
        }
        let handle = Owned::from(accept_handle(session, item.offer_id, rights)?);
        offered.push(Slot { tag: item.capability, handle, rights, descendant_rights: R::new(), delegation: Delegation::Inheritable });
    }
    for accept in &prepared.plan.accepts {
        if accept.optional &&
            !accept.spec.slots.iter().any(|(tag, _)| request.capability_offers.iter().any(|offer| offer.capability == *tag))
        {
            continue;
        }
        for &(tag, rights) in accept.spec.slots {
            match request.capability_offers.iter().find(|offer| offer.capability == tag) {
                Some(offer) => {
                    let handle = Owned::from(accept_handle(session, offer.offer_id, rights)?);
                    offered.push(Slot { delegation: accept.delegation, tag, handle, rights, descendant_rights: R::new() });
                },
                None => return Err(Error::access_denied(format!("required capability '{}' was not offered", accept.spec.name))),
            }
        }
    }

    let task_group = request
        .task_group_offer
        .map(|offer| { accept_handle(session, offer, R::READ | R::WRITE | R::MUTATE) }.map(Owned::from))
        .transpose()?;

    let invocation_name = request.invocation_name.unwrap_or_else(|| match &prepared.program {
        Program::App { app, .. } => app.binary.clone(),
        Program::File { name, .. } => name.clone(),
    });

    let inputs = Inputs {
        source,
        sink,
        report,
        root,
        cwd,
        offered,
        invocation_name,
        args: request.arguments,
        designated,
        task_group,
        adapter_data: request.adapter_data,
        startup: request.startup,
        runtime: request.runtime,
        caught: request.caught,
    };
    let spec = launcher.realize(prepared, inputs)?;
    construct(launcher.caps.procman, spec).map(Some)
}

fn start(
    endpoint: &Endpoint,
    socket: &Socket,
    replies: &mut ReplyWriter<'_, Socket>,
    id: u32,
    arguments: &[u8],
    log: &SystemLog,
) -> Result<(), Error> {
    let request = ExecuteRequest::decode(arguments)?;
    let Some(process) = execute(endpoint, socket, request, log)? else {
        return Ok(replies.failure(id, NonZeroU32::new(LAUNCHER_STATUS_NOT_APP).unwrap(), "not a registered application")?);
    };
    let offer = offer_handle(socket.handle(), process.handle(), R::READ | R::WRITE).inspect_err(|_| {
        let _ = process.send_kill();
    })?;
    replies.success(id, &encode_u64_value(offer as u64)).inspect_err(|_| {
        let _ = revoke_offer(socket.handle(), offer);
        let _ = process.send_kill();
    })?;
    Ok(())
}

fn designation(
    item: &DesignatedOffer,
    ceiling: R,
    accept: &impl Fn(&PlaceOffer, R, R) -> Result<Granted, Error>,
) -> Result<Result<Designation, &'static str>, Error> {
    let Ok(at) = AbsPath::new(item.path.as_str()) else { return Ok(Err("invalid path")) };
    let (rights, below) = if item.creatable {
        let parent = R::TRAVERSE | R::CREATE;
        if !ceiling.contains(R::CREATE) || !item.place.rights.contains(parent) {
            return Ok(Err("no create grant"));
        }
        (parent, item.place.below & ceiling)
    } else if item.place.rights.contains(R::TRAVERSE) {
        let below = ceiling & item.place.below;
        (item.place.rights & cwd_rights(below), below)
    } else {
        (item.place.rights & ceiling, R::new())
    };
    if rights.is_empty() {
        return Ok(Err("no rights within the policy"));
    }
    if item.explicit && (rights != item.place.rights || below != item.place.below) {
        return Ok(Err("the policy's [run] doesn't allow those rights"));
    }
    let granted = accept(&item.place, rights, below)?;
    Ok(Ok(Designation { at, granted, creatable: item.creatable, explicit: item.explicit }))
}
