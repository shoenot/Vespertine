use alloc::sync::Arc;

use crate::{StdResult, net::{TcpStream, session::Session}};



#[derive(Clone)]
pub struct Network {
    session: Arc<Session>,
}

impl Network {
    pub fn connect() -> StdResult<Self> {
        Self::with_memory_limit(8 * 1024 * 1024)
    }

    pub fn with_memory_limit(bytes: usize) -> StdResult<Self> {
        Ok(Self { session: Session::connect(bytes)? })
    }

    pub fn open(&self, host: &str, port: u16) -> StdResult<TcpStream> {
        let (lease, event, region) = self.session.open(host, port)?;
        TcpStream::establish(lease, event, region)
    }
}
