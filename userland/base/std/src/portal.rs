use vespertine_abi::{
    AccessRights,
    CapabilityID,
    HandleID,
};
use vespertine_base::portal;
pub use vespertine_base::portal::{
    PortalOfferId,
    create_portal,
    offer_handle,
    offer_handle_with_descendants,
    offer_inherited,
    revoke_offer,
};

use crate::Error;

// these hand the caller a raw handle to close

pub fn connect(portal: HandleID, capability: CapabilityID, requested_rights: AccessRights) -> Result<HandleID, Error> {
    Ok(portal::connect(portal, capability, requested_rights)?.into_id())
}

pub fn accept_handle(session: HandleID, offer_id: PortalOfferId, requested_rights: AccessRights) -> Result<HandleID, Error> {
    Ok(portal::accept_handle(session, offer_id, requested_rights)?.into_id())
}

pub fn accept_handle_with_descendants(
    session: HandleID,
    offer_id: PortalOfferId,
    requested_rights: AccessRights,
    requested_descendant_rights: AccessRights,
) -> Result<HandleID, Error> {
    Ok(portal::accept_handle_with_descendants(session, offer_id, requested_rights, requested_descendant_rights)?.into_id())
}
