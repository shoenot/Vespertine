use alloc::vec::Vec;
use core::net::IpAddr;

use vpacket::packet::ServiceClient;

use super::protocol::{
    NETWORK_SERVICE,
    OP_RESOLVE,
    Resolve,
    Resolved,
    check_host,
};
use super::session::rpc_error;
use crate::Error;
use crate::fs::PathBase;

/// goes thru a session of its own so a slow lookup can't hold up any streams
pub fn lookup(base: PathBase, host: &str) -> Result<Vec<IpAddr>, Error> {
    check_host(host)?;
    let mut client = ServiceClient::from_transport(NETWORK_SERVICE.connect(base)?);
    let request = Resolve { host: host.into() }.encode()?;
    let reply = client.call(OP_RESOLVE, Some(&request)).map_err(rpc_error)?;
    Ok(Resolved::decode(reply.bytes())?.addresses)
}
