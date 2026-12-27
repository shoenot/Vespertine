use vespertine_abi::{
    AccessRights,
    HandleID,
    Invocation,
    ProcOp,
};
pub use vespertine_base::wait::{
    Waiter,
    wait_for,
    wait_until,
};
use vsys::sys_invoke;

use crate::Error;

use std::process::ExitCode;

use vespertine_abi::packet::KIND_ERROR;

use crate::packet::{
    PacketOutput,
    PacketRef,
};

pub fn push_handle(target: HandleID, handle: HandleID, rights: AccessRights) -> Result<HandleID, Error> {
    push_handle_with_descendants(target, handle, rights, AccessRights::new())
}

pub fn push_handle_with_descendants(
    target: HandleID,
    handle: HandleID,
    rights: AccessRights,
    descendant_rights: AccessRights,
) -> Result<HandleID, Error> {
    let op = ProcOp::InsertHandle { source_handle: handle, rights, descendant_rights };
    let id = sys_invoke(target, &Invocation::Proc(op)).map_err(Error::from)?;
    Ok(HandleID(id))
}

/// turn a program's result into its exit code, sending any error to the report channel
pub fn finish(result: Result<(), Error>) -> ExitCode {
    let Err(error) = result else { return ExitCode::SUCCESS };
    let _ = PacketOutput::report().send(PacketRef::new(KIND_ERROR, error.to_string().as_bytes()));
    ExitCode::FAILURE
}
