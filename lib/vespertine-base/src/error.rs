use core::fmt;

use vpacket::io::IoError;
use vsys::SysError;
use crate::net::protocol::Failure;

#[derive(Debug)]
pub enum Error {
    Sys(SysError),
    /// the other side sent something malformed
    Packet(vpacket::Error),
    /// the stream ended or stopped accepting data partway through
    Stream(IoError),
    /// what the network service reported
    Network(Failure),
    /// the service on the other end of a session went away
    Disconnected,
}

impl From<Failure> for Error {
    fn from(failure: Failure) -> Self { Self::Network(failure) }
}

impl From<SysError> for Error {
    fn from(error: SysError) -> Self { Self::Sys(error) }
}

impl From<vpacket::Error> for Error {
    fn from(error: vpacket::Error) -> Self { Self::Packet(error) }
}

impl From<IoError> for Error {
    fn from(error: IoError) -> Self { Self::Stream(error) }
}

impl Error {
    pub fn is_would_block(&self) -> bool { matches!(self, Self::Sys(SysError::WouldBlock)) }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Sys(error) => error.fmt(f),
            Self::Packet(error) => error.fmt(f),
            Self::Stream(error) => error.fmt(f),
            Self::Network(failure) => failure.fmt(f),
            Self::Disconnected => f.write_str("the service disconnected"),
        }
    }
}
