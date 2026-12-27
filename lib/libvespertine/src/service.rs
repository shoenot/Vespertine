use alloc::boxed::Box;
use alloc::rc::Rc;
use alloc::string::String;
use core::cell::RefCell;
use core::ffi::{
    CStr,
    c_char,
    c_ulong,
};
use core::{
    ptr,
    slice,
};

use vespertine_abi::{
    ACCEPT_ANY,
    AT_VESPERTINE_INITPKG,
    AccessRights,
    CapabilityID,
    DirectoryOp,
    HandleID,
    Invocation,
    PortalOp,
    ProcessInitPackage,
    SysError,
};
use vpacket::io::{
    IoError,
    Read,
    Write,
};
use vpacket::packet::{
    CallError,
    CallResult,
    MAX_ENVELOPE_BODY,
    ReplyReader,
    ServiceClient,
};
use vsys::{
    sys_close,
    sys_invoke,
    sys_read,
    sys_write,
};

use crate::Status;

pub type SharedClient = Rc<RefCell<ServiceClient<ServiceTransport>>>;

unsafe extern "C" {
    fn getauxval(kind: c_ulong) -> c_ulong;
}

fn init_package() -> Result<&'static ProcessInitPackage, SysError> {
    let address = unsafe { getauxval(AT_VESPERTINE_INITPKG as c_ulong) };

    unsafe { (address as *const ProcessInitPackage).as_ref() }.ok_or(SysError::NotFound)
}

pub fn resolve_path(package: &ProcessInitPackage, path: &str, rights: AccessRights) -> Result<HandleID, SysError> {
    let op = Invocation::Directory(DirectoryOp::OpenAny {
        start: package.cwd_handle,
        path_ptr: path.as_ptr() as usize,
        path_len: path.len(),
        accept: ACCEPT_ANY,
        links: vespertine_abi::LinkPolicy::Reject,
        rights,
        optional: AccessRights::new(),
        directory_rights: rights,
        directory_descendants: AccessRights::new(),
    });
    sys_invoke(package.root_handle, &op).map(HandleID)
}

fn connect_service(package: &ProcessInitPackage, path: &str, capability: CapabilityID, rights: AccessRights) -> Result<HandleID, SysError> {
    let portal = resolve_path(package, path, AccessRights::READ)?;
    let op = Invocation::Portal(PortalOp::Connect { capability, requested_rights: rights });
    let result = sys_invoke(portal, &op);
    let _ = sys_close(portal);
    result.map(HandleID)
}

/// use a service handle for the duration of an operation
/// callback borrows the service and leaves it open
pub(crate) fn with_service<T>(
    capability: CapabilityID,
    rights: AccessRights,
    acquire: impl FnOnce(&ProcessInitPackage) -> Result<HandleID, SysError>,
    operation: impl FnOnce(HandleID) -> Result<T, SysError>,
) -> Result<T, SysError> {
    let package = init_package()?;
    if package.capabilities_len != 0 {
        if let Some(grant) = package.capabilities().iter().find(|grant| grant.capability == capability && grant.rights.contains(rights)) {
            return operation(grant.id);
        }
    }

    let handle = acquire(package)?;
    let result = operation(handle);
    let _ = sys_close(handle);
    result
}

pub struct ServiceTransport(pub HandleID);

pub enum ServiceResult {
    Success(CallResult),
    Remote { status: u32, message: String },
}

pub struct ServiceStream {
    pub reader: ReplyReader<ServiceTransport>,
    pub session: Option<SharedClient>,
}

pub struct ServiceSession {
    pub client: SharedClient,
}

pub struct BorrowedSocket(pub(crate) HandleID);

impl Read for BorrowedSocket {
    type Error = TransportError;

    fn read(&self, buf: &mut [u8]) -> Result<usize, Self::Error> {
        sys_read(self.0, buf.as_mut_ptr(), buf.len(), 0).map_err(TransportError)
    }
}

impl Write for BorrowedSocket {
    type Error = TransportError;

    fn write(&self, buf: &[u8]) -> Result<usize, Self::Error> { sys_write(self.0, buf.as_ptr(), buf.len(), 0).map_err(TransportError) }
}

impl Read for ServiceTransport {
    type Error = TransportError;

    fn read(&self, buf: &mut [u8]) -> Result<usize, Self::Error> { BorrowedSocket(self.0).read(buf) }
}

impl Write for ServiceTransport {
    type Error = TransportError;

    fn write(&self, buf: &[u8]) -> Result<usize, Self::Error> { BorrowedSocket(self.0).write(buf) }
}

impl Drop for ServiceTransport {
    fn drop(&mut self) { let _ = sys_close(self.0); }
}

pub struct TransportError(pub(super) SysError);

impl From<IoError> for TransportError {
    fn from(error: IoError) -> Self {
        Self(match error {
            IoError::InvalidUtf8 { .. } => SysError::InvalidEncoding,
            IoError::UnexpectedEof { .. } | IoError::WriteZero { .. } => SysError::Io,
        })
    }
}

impl From<vpacket::Error> for TransportError {
    fn from(error: vpacket::Error) -> Self {
        Self(match error.kind {
            vpacket::ErrorKind::InvalidArgument => SysError::InvalidArgument,
            vpacket::ErrorKind::InvalidEncoding => SysError::InvalidEncoding,
        })
    }
}

/// sessions are blocking. serialize calls and close on each session
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vespertine_service_open(path: *const c_char, capability: usize, out: *mut *mut ServiceSession) -> Status {
    if path.is_null() || out.is_null() || !out.is_aligned() {
        return SysError::InvalidPointer as u32;
    };

    let path = match unsafe { CStr::from_ptr(path) }.to_str() {
        Ok(path) if !path.is_empty() => path,
        _ => return SysError::InvalidArgument as u32,
    };

    let handle = match init_package()
        .and_then(|package| connect_service(package, path, CapabilityID(capability), AccessRights::READ | AccessRights::WRITE))
    {
        Ok(handle) => handle,
        Err(error) => return error as u32,
    };

    let client = ServiceClient::from_transport(ServiceTransport(handle));
    let session = Box::new(ServiceSession { client: Rc::new(RefCell::new(client)) });
    unsafe { out.write(Box::into_raw(session)) };
    SysError::Success as u32
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vespertine_service_close(session: *mut ServiceSession) {
    if !session.is_null() {
        drop(unsafe { Box::from_raw(session) })
    };
}

/// NULL, 0 => no argument
/// when VESPERTINE_OK is returned, *out owns the reply including a possible remote error.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vespertine_service_call(
    session: *mut ServiceSession,
    operation: u32,
    argument: *const u8,
    argument_len: usize,
    out: *mut *mut ServiceResult,
) -> Status {
    if session.is_null() || !session.is_aligned() || out.is_null() || !out.is_aligned() || (argument_len != 0 && argument.is_null()) {
        return SysError::InvalidPointer as u32;
    }
    if argument_len > MAX_ENVELOPE_BODY {
        return SysError::InvalidArgument as u32;
    }

    let argument = if argument_len == 0 { None } else { Some(unsafe { slice::from_raw_parts(argument, argument_len) }) };
    let session = unsafe { &*session };
    let reply = session.client.borrow_mut().call(operation, argument);
    let result = match reply {
        Ok(value) => ServiceResult::Success(value),
        Err(CallError::Remote { code, message }) => ServiceResult::Remote { status: code.get(), message },
        Err(CallError::Io(TransportError(error))) => return error as u32,
        Err(CallError::Protocol(error)) => return TransportError::from(error).0 as u32,
        Err(CallError::Closed) => return SysError::InvalidHandle as u32,
    };

    unsafe { out.write(Box::into_raw(Box::new(result))) };
    SysError::Success as u32
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vespertine_service_call_stream(
    session: *mut ServiceSession,
    operation: u32,
    argument: *const u8,
    argument_len: usize,
    out: *mut *mut ServiceStream,
) -> Status {
    if session.is_null() || !session.is_aligned() || out.is_null() || !out.is_aligned() || (argument_len != 0 && argument.is_null()) {
        return SysError::InvalidPointer as u32;
    }
    unsafe { out.write(ptr::null_mut()) };
    if argument_len > MAX_ENVELOPE_BODY {
        return SysError::InvalidArgument as u32;
    };

    let argument = (argument_len != 0).then(|| unsafe { slice::from_raw_parts(argument, argument_len) });
    let client = Rc::clone(&unsafe { &*session }.client);
    let reader = match client.borrow_mut().begin_reply_stream(operation, argument) {
        Ok(reader) => reader,
        Err(CallError::Io(TransportError(error))) => return error as u32,
        Err(CallError::Protocol(error)) => return TransportError::from(error).0 as u32,
        Err(CallError::Closed) => return SysError::InvalidHandle as u32,
        Err(CallError::Remote { .. }) => return SysError::InvalidEncoding as u32,
    };

    let stream = Box::new(ServiceStream { reader, session: Some(client) });
    unsafe { out.write(Box::into_raw(stream)) };
    SysError::Success as u32
}

/// four outcomes:
/// VESPERTINE_OK, *out = result with remote status 0        => one item
/// VESPERTINE_OK, *out = NULL                               => end of stream
/// VESPERTINE_OK, *out = result with nonzero remote status  => producer terminal failure
/// Nonzero return value, *out = NULL                        => transport/packet error
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vespertine_stream_next(stream: *mut ServiceStream, out: *mut *mut ServiceResult) -> Status {
    if stream.is_null() || !stream.is_aligned() || out.is_null() || !out.is_aligned() {
        return SysError::InvalidPointer as u32;
    }
    unsafe { out.write(ptr::null_mut()) };

    match unsafe { &mut *stream }.next() {
        Ok(Some(result)) => {
            unsafe { out.write(Box::into_raw(Box::new(result))) };
            SysError::Success as u32
        },
        Ok(None) => SysError::Success as u32,
        Err(error) => error as u32,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vespertine_stream_close(stream: *mut ServiceStream) {
    if !stream.is_null() {
        drop(unsafe { Box::from_raw(stream) })
    };
}

/// zero remote status = success
/// nonzero remote status = utf-8 encoded error text, no NUL terminator
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vespertine_result_view(
    result: *const ServiceResult,
    remote_status: *mut u32,
    bytes: *mut *const u8,
    length: *mut usize,
) -> Status {
    if result.is_null() ||
        !result.is_aligned() ||
        remote_status.is_null() ||
        !remote_status.is_aligned() ||
        bytes.is_null() ||
        !bytes.is_aligned() ||
        length.is_null() ||
        !length.is_aligned()
    {
        return SysError::InvalidPointer as u32;
    }

    let (status, data) = match unsafe { &*result } {
        ServiceResult::Success(value) => (0, value.bytes()),
        ServiceResult::Remote { status, message } => (*status, message.as_bytes()),
    };

    unsafe {
        remote_status.write(status);
        bytes.write(if data.is_empty() { ptr::null() } else { data.as_ptr() });
        length.write(data.len());
    }
    SysError::Success as u32
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vespertine_result_as_u64(result: *const ServiceResult, out: *mut u64) -> Status {
    if result.is_null() || !result.is_aligned() || out.is_null() || !out.is_aligned() {
        return SysError::InvalidPointer as u32;
    }

    let ServiceResult::Success(value) = (unsafe { &*result }) else {
        return SysError::InvalidArgument as u32;
    };
    match value.as_u64() {
        Ok(value) => {
            unsafe { out.write(value) };
            SysError::Success as u32
        },
        Err(error) => TransportError::from(error).0 as u32,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vespertine_result_destroy(result: *mut ServiceResult) {
    if !result.is_null() {
        drop(unsafe { Box::from_raw(result) })
    };
}

impl ServiceStream {
    fn next(&mut self) -> Result<Option<ServiceResult>, SysError> {
        let result = self.reader.next_item();
        if let Some(session) = &self.session {
            session.borrow_mut().reclaim_reply_stream(&mut self.reader);
        }

        match result {
            Ok(item) => Ok(item.map(ServiceResult::Success)),
            Err(CallError::Remote { code, message }) => Ok(Some(ServiceResult::Remote { status: code.get(), message })),
            Err(CallError::Io(TransportError(error))) => Err(error),
            Err(CallError::Protocol(error)) => Err(TransportError::from(error).0),
            Err(CallError::Closed) => Err(SysError::InvalidHandle),
        }
    }
}
