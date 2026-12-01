use alloc::boxed::Box;
use core::ptr;

use vespertine_abi::tag::CAP_SOCKFAC;
use vespertine_abi::{
    AccessRights,
    DirectoryOp,
    HandleID,
    Invocation,
};
use vpacket::packet::ReplyReader;
use vsys::{
    SysError,
    sys_create_socket,
    sys_invoke,
};

use crate::service::{
    ServiceStream,
    ServiceTransport,
    with_service,
};

fn directory_list(directory: HandleID, offset: usize) -> Result<ServiceStream, SysError> {
    let (source, sink) = with_service("/System/Services/Socket", CAP_SOCKFAC, AccessRights::CREATE, sys_create_socket)?;
    let source = ServiceTransport(source);
    let sink = ServiceTransport(sink);

    // This invocation has a fresh socket pair.
    let request_id = 1;
    let operation = Invocation::Directory(DirectoryOp::List { offset, sink: sink.0, request_id });
    sys_invoke(directory, &operation)?;
    drop(sink);

    Ok(ServiceStream { reader: ReplyReader::new(source, request_id), session: None })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vespertine_directory_list(directory: usize, offset: usize, out: *mut *mut ServiceStream) -> u32 {
    if out.is_null() || !out.is_aligned() {
        return SysError::InvalidPointer as u32;
    }
    unsafe { out.write(ptr::null_mut()) };

    match directory_list(HandleID(directory), offset) {
        Ok(stream) => {
            unsafe { out.write(Box::into_raw(Box::new(stream))) };
            SysError::Success as u32
        },
        Err(error) => error as u32,
    }
}
