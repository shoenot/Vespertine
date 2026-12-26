pub mod dns;
mod sys;
pub mod tcp;

mod pbuf;
pub use pbuf::Pbuf;

use crate::interface::{
    as_ipv4,
    as_ipv6,
};
use std::net::IpAddr;

#[derive(Clone, Copy, Debug)]
pub enum TransportError {
    Refused,
    Reset,
    TimedOut,
    Unreachable,
    Exhausted,
    HostNotFound,
    InvalidHost,
    Internal,
}
type LwIPResult<T> = Result<T, TransportError>;
#[allow(non_camel_case_types, non_upper_case_globals, non_snake_case, dead_code)]
pub mod raw {
    include!(concat!(env!("OUT_DIR"), "/lwip.rs"));
}

pub const OK: raw::err_t = raw::ERR_OK as raw::err_t;
pub const ERR_MEM: raw::err_t = raw::ERR_MEM as raw::err_t;
pub const ERR_IF: raw::err_t = raw::ERR_IF as raw::err_t;

pub fn init() { unsafe { raw::lwip_init() }; }

/// runs every lwIP timer that is due
pub fn check_timeouts() { unsafe { raw::sys_check_timeouts() }; }

pub fn next_timeout_ms() -> u32 { unsafe { raw::sys_timeouts_sleeptime() } }

pub fn ip_address(address: &raw::ip_addr_t) -> Option<IpAddr> {
    as_ipv4(address).map(IpAddr::V4).or_else(|| as_ipv6(address).map(IpAddr::V6))
}
