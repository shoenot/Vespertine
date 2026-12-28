use vespertine_abi_derive::Wire;

use crate::{
    PROC_NAME_LEN_MAX,
    UserID,
};

pub const MAX_LOG_MESSAGE_BYTES: usize = 2048;

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Wire)]
pub enum LogLevel {
    Info = 0,
    Warn = 1,
    Error = 2,
    Debug = 3,
}

impl LogLevel {
    pub const fn as_str(self) -> &'static str {
        match self {
            LogLevel::Debug => "DEBUG",
            LogLevel::Info => "INFO",
            LogLevel::Warn => "WARN",
            LogLevel::Error => "ERROR",
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct LogHeader {
    /// records lost before this one
    pub dropped: u64,
    pub uptime_ns: u64,
    pub pid: u64,
    pub user: UserID,
    pub level: LogLevel,
    pub reserved: u8,
    pub name_len: u16,
    pub message_len: u16,
}

impl LogHeader {
    pub fn text_len(&self) -> usize { usize::from(self.name_len) + usize::from(self.message_len) }
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct LogRecord {
    pub header: LogHeader,
    pub name: [u8; PROC_NAME_LEN_MAX],
    pub message: [u8; MAX_LOG_MESSAGE_BYTES],
}

const _: () = assert!(size_of::<LogHeader>() == 32);
const _: () = assert!(size_of::<LogRecord>() == 32 + PROC_NAME_LEN_MAX + MAX_LOG_MESSAGE_BYTES);

impl LogRecord {
    pub const fn zeroed() -> Self {
        Self {
            header: LogHeader {
                dropped: 0,
                uptime_ns: 0,
                pid: 0,
                user: UserID(0),
                level: LogLevel::Info,
                reserved: 0,
                name_len: 0,
                message_len: 0,
            },
            name: [0; PROC_NAME_LEN_MAX],
            message: [0; MAX_LOG_MESSAGE_BYTES],
        }
    }

    pub fn name(&self) -> &[u8] { &self.name[..usize::from(self.header.name_len)] }

    pub fn message(&self) -> &[u8] { &self.message[..usize::from(self.header.message_len)] }
}
