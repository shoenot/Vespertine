use alloc::string::String;
use alloc::vec::Vec;
use core::ffi::{
    CStr,
    c_char,
};
use core::slice;

use vespertine_abi::app::launcher::*;
use vespertine_abi::tag::{CAP_LAUNCHER_CONNECT, CAP_SPAWNER_CONNECT};
use vespertine_abi::{
    AccessRights as R,
    CapabilityID,
    HandleID,
    Invocation,
    PortalOp,
    ProcSignalSet,
    STARTUP_MAX,
    SysError,
};
use vpacket::launcher::*;
use vpacket::packet::{
    CallError,
    MAX_ENVELOPE_BODY,
    ServiceClient,
};
use vsys::sys_invoke;

use crate::Status;
use crate::service::{
    ServiceTransport,
    TransportError,
};

#[repr(C)]
pub struct Grant {
    handle: HandleID,
    tag: CapabilityID,
    rights: u8,
    below: u8,
}

#[repr(C)]
pub struct Launch {
    launcher: HandleID,
    executable: HandleID,
    root: HandleID,
    cwd: HandleID,
    source: HandleID,
    sink: HandleID,
    report: HandleID,
    group: HandleID,
    root_rights: u8,
    root_below: u8,
    cwd_rights: u8,
    cwd_below: u8,
    name: *const c_char,
    invocation_name: *const c_char,
    arguments: *const *const c_char,
    argument_count: usize,
    grants: *const Grant,
    grant_count: usize,
    runtime: *const c_char,
    adapter_data: *const u8,
    adapter_len: usize,
    startup: *const u8,
    startup_len: usize,
    caught: u64,
    exec_path: *const c_char,
}

const _: () = assert!(size_of::<Grant>() == 24 && size_of::<Launch>() == 176);

unsafe fn array<'a, T>(p: *const T, n: usize, max: usize) -> Result<&'a [T], SysError> {
    if n == 0 {
        return Ok(&[]);
    }
    if n > max {
        return Err(SysError::BufferFull);
    }
    if p.is_null() || !p.is_aligned() {
        return Err(SysError::InvalidPointer);
    }
    Ok(unsafe { slice::from_raw_parts(p, n) })
}

unsafe fn text(p: *const c_char) -> Result<String, SysError> {
    if p.is_null() {
        return Err(SysError::InvalidPointer);
    }
    let s = unsafe { CStr::from_ptr(p) }.to_str().map_err(|_| SysError::InvalidEncoding)?;
    if s.len() > 4096 {
        return Err(SysError::BufferFull);
    }
    Ok(String::from(s))
}

unsafe fn execute(r: &Launch, spawn: bool) -> Result<usize, SysError> {
    if r.caught & !ProcSignalSet::ALL.bits() != 0 {
        return Err(SysError::InvalidArgument);
    }
    let rw = R::READ | R::WRITE;
    let capability = if spawn { CAP_SPAWNER_CONNECT } else { CAP_LAUNCHER_CONNECT };
    let connect = PortalOp::Connect { capability, requested_rights: rw };
    let id = HandleID(sys_invoke(r.launcher, &Invocation::Portal(connect))?);
    // one connection per call. closing it releases every unconsumed offer
    let mut client = ServiceClient::from_transport(ServiceTransport(id));
    let portal = |op| sys_invoke(id, &Invocation::Portal(op));
    let inherit =
        |handle, max_rights, max_descendant_rights| portal(PortalOp::OfferInherited { handle, max_rights, max_descendant_rights });
    let required = |handle, rights, below| match inherit(handle, rights, below)? {
        0 => Err(SysError::AccessDenied),
        n => Ok(n),
    };
    let place = |handle, here: u8, below: u8| -> Result<PlaceOffer, SysError> {
        let (rights, below) = (R::from(here), R::from(below));
        Ok(PlaceOffer { offer: required(handle, rights, below)?, rights, below })
    };
    let channel = |h, rights| if h == HandleID::NONE { Ok(0) } else { inherit(h, rights, R::new()) };
    let optional = |n| (n != 0).then_some(n);
    let mut offers = Vec::new();
    for g in unsafe { array(r.grants, r.grant_count, MAX_CAPABILITY_OFFERS)? } {
        let rights = R::from(g.rights);
        let below = if spawn { R::from(g.below) } else { R::new() };
        let offer_id = inherit(g.handle, rights, below)?;
        if offer_id != 0 {
            offers.push(CapabilityOffer { capability: g.tag, offer_id, rights, below });
        }
    }
    let mut arguments = Vec::new();
    let mut remaining = MAX_ENVELOPE_BODY;
    for &arg in unsafe { array(r.arguments, r.argument_count, MAX_ARGUMENTS)? } {
        let s = unsafe { text(arg)? };
        remaining = remaining.checked_sub(s.len() + 4).ok_or(SysError::BufferFull)?;
        arguments.push(s);
    }
    let request = ExecuteRequest {
        null_channels: 0,
        app_name: unsafe { text(r.name)? },
        entrypoint: None,
        invocation_name: (!r.invocation_name.is_null()).then(|| unsafe { text(r.invocation_name) }).transpose()?,
        exec_path: (!r.exec_path.is_null()).then(|| unsafe { text(r.exec_path) }).transpose()?,
        arguments,
        source_offer: channel(r.source, R::READ)?,
        sink_offer: channel(r.sink, R::WRITE)?,
        report_offer: optional(channel(r.report, R::WRITE)?),
        executable_offer: (r.executable != HandleID::NONE)
            .then(|| portal(PortalOp::Offer { handle: r.executable, max_rights: R::READ | R::EXECUTE }))
            .transpose()?,
        root: place(r.root, r.root_rights, r.root_below)?,
        cwd: place(r.cwd, r.cwd_rights, r.cwd_below)?,
        task_group_offer: (r.group != HandleID::NONE).then(|| required(r.group, rw | R::MUTATE, R::new())).transpose()?,
        designated: Vec::new(),
        capability_offers: offers,
        runtime: unsafe { text(r.runtime)? },
        adapter_data: unsafe { array(r.adapter_data, r.adapter_len, 4096)? }.to_vec(),
        startup: unsafe { array(r.startup, r.startup_len, STARTUP_MAX)? }.to_vec(),
        caught: ProcSignalSet::from_bits_truncate(r.caught),
        bundle_only: false,
    };
    request.validate().map_err(|_| SysError::InvalidArgument)?;
    let bytes = request.encode().map_err(|_| SysError::BufferFull)?;
    if bytes.len() > MAX_ENVELOPE_BODY {
        return Err(SysError::BufferFull);
    }
    let result = client.call(if spawn { SPAWN_REQUEST } else { LAUNCH_REQUEST }, Some(&bytes)).map_err(|e| match e {
        CallError::Remote { code, .. } => match code.get() {
            LAUNCHER_STATUS_NOT_FOUND => SysError::NotFound,
            LAUNCHER_STATUS_DENIED => SysError::AccessDenied,
            LAUNCHER_STATUS_NOT_EXECUTABLE => SysError::NotExecutable,
            LAUNCHER_STATUS_INVALID_REQUEST => SysError::InvalidArgument,
            _ => SysError::Io,
        },
        CallError::Io(TransportError(e)) => e,
        CallError::Protocol(_) => SysError::InvalidEncoding,
        CallError::Closed => SysError::BrokenPipe,
    })?;
    let offer_id = result.as_u64().map_err(|_| SysError::InvalidEncoding)? as usize;
    portal(PortalOp::Accept { offer_id, requested_rights: rw })
}

/// Borrows all inputs. UINTPTR_MAX means absent for executable (registry lookup),
/// stdio and group. Arguments exclude the optional invocation name. Runtime
/// data applies only to matching images. exec_path is the executable's canonical
/// path. It may be null, and only spawn accepts it. On success the caller owns a suspended
/// process handle and must resume or terminate it.
/// all referenced strings and arrays must remain readable for the call
/// the output points to one writable handle
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vespertine_launch_suspended(r: *const Launch, size: usize, out: *mut usize) -> Status {
    unsafe { execute_suspended(r, size, out, false) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vespertine_spawn_suspended(r: *const Launch, size: usize, out: *mut usize) -> Status {
    unsafe { execute_suspended(r, size, out, true) }
}

unsafe fn execute_suspended(r: *const Launch, size: usize, out: *mut usize, spawn: bool) -> Status {
    if size != size_of::<Launch>() {
        return SysError::InvalidArgument as u32;
    }
    if r.is_null() || !r.is_aligned() || out.is_null() || !out.is_aligned() {
        return SysError::InvalidPointer as u32;
    }
    match unsafe { execute(&*r, spawn) } {
        Ok(h) => {
            unsafe { out.write(h) };
            SysError::Success as u32
        },
        Err(e) => e as u32,
    }
}
