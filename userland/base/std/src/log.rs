use vespertine_abi::packet::KIND_LOG;
use vespertine_abi::tag::CAP_LOGGER;
use vespertine_abi::{
    AccessRights,
    HandleID,
    LogLevel,
    MAX_LOG_MESSAGE_BYTES,
    MAX_LOG_PAYLOAD_BYTES,
    MIN_LOG_PAYLOAD_BYTES,
};
use vrt::mutex::Mutex;

use crate::packet::{
    ServiceDescriptor,
    ServiceSender,
};
use crate::{
    Error,
    Write,
};

pub struct SystemLog(Mutex<ServiceSender>);

pub const LOG_SERVICE: ServiceDescriptor =
    ServiceDescriptor { path: "/System/Services/Log", capability: CAP_LOGGER, rights: AccessRights::WRITE };

pub struct LogMessage<'a> {
    pub level: LogLevel,
    pub message: &'a [u8],
}

impl<'a> LogMessage<'a> {
    fn encode(self, out: &mut [u8; MAX_LOG_PAYLOAD_BYTES]) -> Result<&[u8], Error> {
        if !(1..=MAX_LOG_MESSAGE_BYTES).contains(&self.message.len()) {
            return Err(Error::invalid_argument("invalid log message length".into()));
        }

        let len = 1 + self.message.len();
        out[0] = self.level as u8;
        out[1..len].copy_from_slice(self.message);
        Ok(&out[..len])
    }

    pub fn decode(kind: u16, payload: &'a [u8]) -> Result<Self, Error> {
        if kind != KIND_LOG || !(MIN_LOG_PAYLOAD_BYTES..=MAX_LOG_PAYLOAD_BYTES).contains(&payload.len()) {
            return Err(Error::invalid_encoding("invalid log packet".into()));
        }

        Ok(Self { level: LogLevel::from_raw(payload[0]), message: &payload[1..] })
    }
}

impl SystemLog {
    pub fn try_connect() -> Result<Self, Error> { Ok(Self(Mutex::new(ServiceSender::connect(LOG_SERVICE)?))) }

    pub fn connect() -> Self { Self::try_connect().expect("Could not find logger") }

    pub fn from_handle(handle: HandleID) -> Self { Self(Mutex::new(ServiceSender::from_handle(handle))) }

    pub fn handle(&self) -> HandleID { self.0.lock().handle().expect("Log connection closed") }

    pub fn info(&self, message: &str) -> Result<(), Error> { self.log(LogLevel::Info, message.as_bytes()) }

    pub fn warn(&self, message: &str) -> Result<(), Error> { self.log(LogLevel::Warn, message.as_bytes()) }

    pub fn error(&self, message: &str) -> Result<(), Error> { self.log(LogLevel::Error, message.as_bytes()) }

    pub fn debug(&self, message: &str) -> Result<(), Error> { self.log(LogLevel::Debug, message.as_bytes()) }

    pub fn log(&self, level: LogLevel, message: &[u8]) -> Result<(), Error> {
        if message.is_empty() {
            return Ok(());
        };
        let mut buffer = [0; MAX_LOG_PAYLOAD_BYTES];
        let payload = LogMessage { level, message }.encode(&mut buffer)?;
        self.0.lock().send(KIND_LOG, payload)
    }
}

impl Write for SystemLog {
    type Error = Error;

    fn write(&self, buf: &[u8]) -> Result<usize, Error> {
        self.log(LogLevel::Info, buf)?;
        Ok(buf.len())
    }
}
