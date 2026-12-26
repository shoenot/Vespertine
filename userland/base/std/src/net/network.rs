use std::net::IpAddr;
use std::sync::Arc;

use vespertine_base::fs::PathBase;
use vespertine_base::net::{
    Access,
    Session,
};
use vsys::NO_DEADLINE;

use crate::net::TcpStream;
use crate::{
    StdResult,
    env,
};

#[derive(Clone)]
pub struct Network {
    session: Arc<Session>,
}

impl Network {
    pub fn connect() -> StdResult<Self> { Self::with_memory_limit(8 * 1024 * 1024) }

    pub fn with_memory_limit(bytes: usize) -> StdResult<Self> {
        let access = Access {
            base: PathBase { root: env::root(), cwd: env::cwd() },
            memory_pool: env::memory_pool(),
            process: env::self_handle(),
        };
        Ok(Self { session: Session::connect(access, bytes)? })
    }

    pub fn open(&self, host: &str, port: u16) -> StdResult<TcpStream> { self.open_until(host, port, NO_DEADLINE) }

    /// times out if connection isn't up by deadline
    pub fn open_until(&self, host: &str, port: u16, deadline_ns: u64) -> StdResult<TcpStream> {
        Ok(TcpStream::open(&self.session, host, port, deadline_ns)?)
    }
}

pub fn lookup(host: &str) -> StdResult<Vec<IpAddr>> {
    Ok(vespertine_base::net::lookup(PathBase { root: env::root(), cwd: env::cwd() }, host)?)
}
