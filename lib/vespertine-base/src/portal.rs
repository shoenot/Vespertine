use vespertine_abi::{
    AccessRights,
    CapabilityID,
    HandleID,
    Invocation,
    PortalOp,
};
use vsys::{
    SyscallResult, sys_create_portal, sys_create_service_portal, sys_invoke,
};

use crate::{
    Error,
    Handle,
    Socket,
};

pub type PortalOfferId = usize;

/// (portal, accept)
pub fn create_portal(capability: CapabilityID, max_rights: AccessRights) -> Result<(Socket, Socket), Error> {
    let (portal, accept) = sys_create_portal(capability, max_rights)?;
    Ok((Socket::from_handle(portal), Socket::from_handle(accept)))
}

pub fn connect(portal: HandleID, capability: CapabilityID, requested_rights: AccessRights) -> Result<Handle, Error> {
    Ok(owned(invoke(portal, PortalOp::Connect { capability, requested_rights })?))
}

/// fails with WouldBlock rather than waiting
pub fn try_connect(portal: HandleID, capability: CapabilityID, requested_rights: AccessRights) -> Result<Handle, Error> {
    Ok(owned(invoke(portal, PortalOp::TryConnect { capability, requested_rights })?))
}

pub fn offer_handle(session: HandleID, handle: HandleID, max_rights: AccessRights) -> Result<PortalOfferId, Error> {
    Ok(invoke(session, PortalOp::Offer { handle, max_rights })?)
}

pub fn offer_handle_with_descendants(
    session: HandleID,
    handle: HandleID,
    max_rights: AccessRights,
    max_descendant_rights: AccessRights,
) -> Result<PortalOfferId, Error> {
    Ok(invoke(session, PortalOp::OfferWithDescendants { handle, max_rights, max_descendant_rights })?)
}

/// none if the handle is not inheritable
pub fn offer_inherited(session: HandleID, handle: HandleID, max_rights: AccessRights) -> Result<Option<PortalOfferId>, Error> {
    offer_inherited_with_descendants(session, handle, max_rights, AccessRights::new())
}

pub fn offer_inherited_with_descendants(
    session: HandleID,
    handle: HandleID,
    max_rights: AccessRights,
    max_descendant_rights: AccessRights,
) -> Result<Option<PortalOfferId>, Error> {
    let id = invoke(session, PortalOp::OfferInherited { handle, max_rights, max_descendant_rights })?;
    Ok((id != 0).then_some(id))
}

pub fn accept_handle(session: HandleID, offer_id: PortalOfferId, requested_rights: AccessRights) -> Result<Handle, Error> {
    Ok(owned(invoke(session, PortalOp::Accept { offer_id, requested_rights })?))
}

pub fn accept_handle_with_descendants(
    session: HandleID,
    offer_id: PortalOfferId,
    requested_rights: AccessRights,
    requested_descendant_rights: AccessRights,
) -> Result<Handle, Error> {
    Ok(owned(invoke(session, PortalOp::AcceptWithDescendants { offer_id, requested_rights, requested_descendant_rights })?))
}

pub fn revoke_offer(session: HandleID, offer_id: PortalOfferId) -> Result<(), Error> {
    invoke(session, PortalOp::Revoke { offer_id })?;
    Ok(())
}

fn invoke(target: HandleID, op: PortalOp) -> SyscallResult<usize> { sys_invoke(target, &Invocation::Portal(op)) }

fn owned(id: usize) -> Handle { Handle::from_id(HandleID(id)) }

pub fn create_service_portal() -> Result<Handle, Error> { Ok(Handle::from_id(sys_create_service_portal()?)) }

/// become the server behind the portal
pub fn serve(portal: HandleID, capability: CapabilityID, max_rights: AccessRights) -> Result<Socket, Error> {
    Ok(Socket::from_handle(HandleID(invoke(portal, PortalOp::Serve { capability, max_rights })?)))
}

pub fn set_activatable(portal: HandleID, activatable: bool) -> Result<(), Error> {
    invoke(portal, PortalOp::SetActivatable { activatable })?;
    Ok(())
}
