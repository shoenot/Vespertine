use vespertine_abi::tag::CAP_SERVICE_SERVE;
use vespertine_abi::{AccessRights, CapabilityID};
use vsys::sys_close;

use crate::socket::Socket;
use crate::{Error, env, portal};

/// serve the portal this provider was launched for
pub fn serve(capability: CapabilityID, max_rights: AccessRights) -> Result<Socket, Error> {
    let grant = env::capability(CAP_SERVICE_SERVE)
        .ok_or_else(|| Error::access_denied("launched without a service portal".into()))?;
    let accept = portal::serve(grant.id, capability, max_rights)?;
    let _ = sys_close(grant.id);
    Ok(accept)
}
