use vespertine_abi::{
    AccessRights,
    HandleID,
    LogLevel,
};
use vsys::sys_log_append;

use crate::fs::resolve;
use crate::{
    Error,
    Handle,
    Write,
};

const LOG_PATH: &str = "/Services/Log";

pub struct SystemLog(Handle);

impl SystemLog {
    pub fn try_connect() -> Result<Self, Error> { Ok(Self::from_handle(resolve(LOG_PATH, AccessRights::WRITE)?)) }

    pub fn connect() -> Self { Self::try_connect().expect("Could not find logger") }

    pub fn from_handle(handle: HandleID) -> Self { Self(Handle::from_id(handle)) }

    pub fn info(&self, message: &str) -> Result<(), Error> { self.log(LogLevel::Info, message.as_bytes()) }

    pub fn warn(&self, message: &str) -> Result<(), Error> { self.log(LogLevel::Warn, message.as_bytes()) }

    pub fn error(&self, message: &str) -> Result<(), Error> { self.log(LogLevel::Error, message.as_bytes()) }

    pub fn debug(&self, message: &str) -> Result<(), Error> { self.log(LogLevel::Debug, message.as_bytes()) }

    pub fn log(&self, level: LogLevel, message: &[u8]) -> Result<(), Error> {
        if message.is_empty() {
            return Ok(());
        };
        sys_log_append(self.0.id(), level, message)?;
        Ok(())
    }
}

impl Write for SystemLog {
    type Error = Error;

    fn write(&self, buf: &[u8]) -> Result<usize, Error> {
        self.log(LogLevel::Info, buf)?;
        Ok(buf.len())
    }
}
