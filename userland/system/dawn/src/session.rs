use alloc::format;
use alloc::string::ToString;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::num::NonZeroU32;

use vespertine_abi::AccessRights as R;
use vespertine_abi::app::launcher::*;
use vrt::thread as rt_thread;
use vstd::Process;
use vstd::launcher::{
    AppMetadataResponse,
    DesignatedOffer,
    ExecuteRequest,
    MAX_APP_NAME,
    METADATA_RECORD,
    PlaceOffer,
    cwd_rights,
};
use vstd::log::SystemLog;
use vstd::packet::types::string::decode_text;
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
    offer_handle,
    revoke_offer,
};
use vstd::prelude::*;
use vstd::socket::Socket;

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

/// take one connection off the portal's accept socket and serve it on its own thread
pub fn accept(portal: &Socket, launcher: Arc<Launcher>, log: Arc<SystemLog>) -> Result<(), Error> {
    let mut bytes = [0u8; 8];
    portal.read_exact(&mut bytes)?;
    let word = |at: usize| HandleID(u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]) as usize);
    let (socket, caller) = (Socket::from_handle(word(0)), Process::from_handle(word(4)));

    rt_thread::spawn(move || {
        let serve = || -> Result<(), Error> {
            // everyone who can reach the launcher runs as the desktop account. anyone else is refused.
            if caller.info()?.user != launcher.account.identity.user() {
                return Err(Error::access_denied("launcher caller is outside the desktop account".into()));
            }
            drop(caller);
            let mut replies = ReplyWriter::new(&socket);
            let mut packets = ServicePacketReader::service();
            while let Some(frame) = packets.read_packet(&socket)? {
                handle(&launcher, &socket, &mut replies, decode_request(frame.as_ref())?, &log)?;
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
    launcher: &Launcher,
    socket: &Socket,
    replies: &mut ReplyWriter<'_, Socket>,
    request: Request<'_>,
    log: &SystemLog,
) -> Result<(), Error> {
    let Request { id, operation, arguments } = request;
    let result = match operation {
        LAUNCHER_APP_METADATA_REQUEST => metadata(launcher, replies, id, arguments),
        LAUNCHER_EXECUTE_REQUEST => launch(launcher, socket, replies, id, arguments, log),
        _ => Err(Error::invalid_argument("unknown launcher operation".into())),
    };

    let Err(error) = result else { return Ok(()) };
    let _ = log.write_string(format!("dawn: launcher request {operation:#x} failed: {error:?}"));
    let status = match error.kind {
        ErrorKind::NotFound => LAUNCHER_STATUS_NOT_FOUND,
        ErrorKind::InvalidArgument | ErrorKind::InvalidEncoding | ErrorKind::AccessDenied => LAUNCHER_STATUS_INVALID_REQUEST,
        _ => LAUNCHER_STATUS_LAUNCH_FAILED,
    };
    let message = error.to_string();
    let message = if message.len() <= 4096 { message.as_str() } else { "application launch failed" };
    replies.failure(id, NonZeroU32::new(status).expect("failure statuses are nonzero"), message)
}

fn execute(launcher: &Launcher, socket: &Socket, request: ExecuteRequest, log: &SystemLog) -> Result<Process, Error> {
    let session = socket.handle();
    let prepared = match request.executable_offer {
        Some(offer) => {
            let image = Owned::new(accept_handle(session, offer, R::READ | R::EXECUTE)?);
            launcher.prepare_file(&request.app_name, image)?
        },
        None => launcher.prepare(&request.app_name)?,
    };

    let source = Owned::new(accept_handle(session, request.source_offer, R::READ)?);
    let sink = Owned::new(accept_handle(session, request.sink_offer, R::WRITE)?);
    let report = request.report_offer.map(|offer| accept_handle(session, offer, R::WRITE).map(Owned::new)).transpose()?;
    let accept_place = |place: &PlaceOffer, rights: R, below: R| -> Result<Granted, Error> {
        let handle = Owned::new(accept_handle_with_descendants(session, place.offer, rights, below)?);
        Ok(Granted { handle, rights, below })
    };
    let (root, cwd) = match prepared.plan.root {
        Some(ceiling) => {
            let root = accept_place(&request.root, request.root.rights, ceiling & request.root.below)?;
            let below = ceiling & request.cwd.below;
            (Some(root), Some(accept_place(&request.cwd, request.cwd.rights & cwd_rights(below), below)?))
        },
        None => {
            let below = prepared.plan.cwd & request.cwd.below;
            (None, Some(accept_place(&request.cwd, request.cwd.rights & cwd_rights(below), below)?))
        },
    };
    let mut designated = Vec::new();
    let mut dropped = Vec::new();
    if prepared.plan.root.is_none() {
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
    for accept in &prepared.plan.accepts {
        for &(tag, rights) in accept.spec.slots {
            match request.capability_offers.iter().find(|offer| offer.capability == tag) {
                Some(offer) => {
                    let handle = Owned::new(accept_handle(session, offer.offer_id, rights)?);
                    offered.push(Slot { tag, handle, rights, descendant_rights: R::new() });
                },
                None if accept.optional => {},
                None => return Err(Error::access_denied(format!("required capability '{}' was not offered", accept.spec.name))),
            }
        }
    }

    let task_group = request
        .task_group_offer
        .map(|offer| accept_handle(session, offer, R::READ | R::WRITE | R::MUTATE).map(Owned::new))
        .transpose()?;

    let inputs = Inputs { source: Some(source), sink: Some(sink), report, root, cwd, offered, args: request.arguments, designated, task_group };
    construct(launcher.caps.procman, launcher.realize(prepared, inputs)?)
}

fn metadata(launcher: &Launcher, replies: &mut ReplyWriter<'_, Socket>, id: u32, arguments: &[u8]) -> Result<(), Error> {
    let name = decode_text(arguments, MAX_APP_NAME).map_err(|error| Error::invalid_encoding(error.to_string()))?;
    let Program::App { app, .. } = launcher.prepare(&name)?.program else {
        return Err(Error::invalid_argument("metadata is only for registered applications".into()));
    };
    let metadata = AppMetadataResponse { status: LAUNCHER_STATUS_OK, app_id: app.app_id, display_name: app.display_name };
    replies.describe(METADATA_RECORD)?;
    replies.success(id, &metadata.encode()?)
}

fn launch(
    launcher: &Launcher,
    socket: &Socket,
    replies: &mut ReplyWriter<'_, Socket>,
    id: u32,
    arguments: &[u8],
    log: &SystemLog,
) -> Result<(), Error> {
    let request = ExecuteRequest::decode(arguments)?;
    let process = execute(launcher, socket, request, log)?;
    let offer = offer_handle(socket.handle(), process.handle(), R::READ | R::WRITE).inspect_err(|_| {
        let _ = process.send_kill();
    })?;
    replies.success(id, &encode_u64_value(offer as u64)).inspect_err(|_| {
        let _ = revoke_offer(socket.handle(), offer);
        let _ = process.send_kill();
    })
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
