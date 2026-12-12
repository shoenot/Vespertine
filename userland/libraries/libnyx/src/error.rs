use alloc::format;
use alloc::string::String;
use core::fmt;

use vconfig::ConfigError;

#[derive(Debug)]
pub enum Error {
    Io { path: String, message: String },
    Invalid(String),
    NotFound(String),
    Conflict(String),
}

pub type Result<T> = core::result::Result<T, Error>;

impl Error {
    pub fn io(path: &str, error: impl fmt::Display) -> Self {
        Error::Io { path: path.into(), message: format!("{error}") }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io { path, message } => write!(f, "{path}: {message}"),
            Error::Invalid(m) | Error::NotFound(m) | Error::Conflict(m) => f.write_str(m),
        }
    }
}

impl From<ConfigError> for Error {
    fn from(error: ConfigError) -> Self {
        match error {
            ConfigError::NotFound(m) => Error::NotFound(m),
            ConfigError::Invalid(m) | ConfigError::Parse(m) => Error::Invalid(m),
        }
    }
}

pub(crate) fn text<'a>(path: &str, bytes: &'a [u8]) -> Result<&'a str> {
    core::str::from_utf8(bytes).map_err(|_| Error::Invalid(format!("{path} is not UTF-8")))
}
