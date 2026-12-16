use vespertine_abi::{
    AccessRights,
    CapabilityID,
    HandleID,
    Invocation,
    PortalOp,
};
use vsys::{
    sys_create_portal,
    sys_invoke,
};

use crate::Error;
use crate::socket::Socket;

pub fn connect(portal: HandleID, capability: CapabilityID, requested_rights: AccessRights) -> Result<HandleID, Error> {
    let op = PortalOp::Connect { capability, requested_rights };
    let id = sys_invoke(portal, &Invocation::Portal(op))?;
    Ok(HandleID(id))
}

pub fn create_portal(capability: CapabilityID, max_rights: AccessRights) -> Result<(Socket, Socket), Error> {
    let (p, a) = sys_create_portal(capability, max_rights)?;
    Ok((Socket::from_handle(p), Socket::from_handle(a)))
}

pub type PortalOfferId = usize;

pub fn offer_inherited(session: HandleID, handle: HandleID, max_rights: AccessRights) -> Result<Option<PortalOfferId>, Error> {
    let op = PortalOp::OfferInherited { handle, max_rights, max_descendant_rights: AccessRights::new() };
    let id = sys_invoke(session, &Invocation::Portal(op)).map_err(Error::from)?;
    Ok((id != 0).then_some(id))
}

pub fn offer_handle(session: HandleID, handle: HandleID, max_rights: AccessRights) -> Result<PortalOfferId, Error> {
    sys_invoke(session, &Invocation::Portal(PortalOp::Offer { handle, max_rights })).map_err(Error::from)
}

pub fn accept_handle(session: HandleID, offer_id: PortalOfferId, requested_rights: AccessRights) -> Result<HandleID, Error> {
    let handle = sys_invoke(session, &Invocation::Portal(PortalOp::Accept { offer_id, requested_rights })).map_err(Error::from)?;
    Ok(HandleID(handle))
}

pub fn offer_handle_with_descendants(
    session: HandleID,
    handle: HandleID,
    max_rights: AccessRights,
    max_descendant_rights: AccessRights,
) -> Result<PortalOfferId, Error> {
    let op = PortalOp::OfferWithDescendants { handle, max_rights, max_descendant_rights };
    sys_invoke(session, &Invocation::Portal(op)).map_err(Error::from)
}

pub fn accept_handle_with_descendants(
    session: HandleID,
    offer_id: PortalOfferId,
    requested_rights: AccessRights,
    requested_descendant_rights: AccessRights,
) -> Result<HandleID, Error> {
    let op = PortalOp::AcceptWithDescendants { offer_id, requested_rights, requested_descendant_rights };
    sys_invoke(session, &Invocation::Portal(op)).map(HandleID).map_err(Error::from)
}

pub fn revoke_offer(session: HandleID, offer_id: PortalOfferId) -> Result<(), Error> {
    sys_invoke(session, &Invocation::Portal(PortalOp::Revoke { offer_id })).map(|_| ()).map_err(Error::from)
}
