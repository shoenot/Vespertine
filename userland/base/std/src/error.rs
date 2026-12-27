use std::fmt::Display;

use vpacket::io::IoError;
use vsys::SysError;
use vespertine_base::net::protocol::Failure;

#[derive(Debug, Clone)]
pub struct Error {
    pub kind: ErrorKind,
    pub message: String,
}

#[derive(Debug, PartialEq, Clone)]
pub enum ErrorKind {
    NotFound,
    AccessDenied,
    NotExecutable,
    InvalidArgument,
    InvalidHandle,
    InvalidPointer,
    OutOfMemory,
    BrokenSocket,
    WouldBlock,
    BufferFull,
    PoolExhausted,
    NameTooLong,
    InvalidEncoding,
    NotMapped,
    UnsupportedOperation,
    Unknown,
    EndOfStream,
    Application,
    WriteZero,
    Io,
    NoSpace,
    IsDirectory,
    DirectoryNotEmpty,
    TypeMismatch,
    ResourceBusy,
    ConnectionRefused,
    ConnectionReset,
    NetworkUnreachable,
    TimedOut,
    AlreadyExists,
    NotDirectory,
    SymlinkLoop,
}

impl From<SysError> for Error {
    fn from(e: SysError) -> Self {
        let kind = match e {
            SysError::InvalidPointer | SysError::BadAddress => ErrorKind::InvalidPointer,
            SysError::InvalidHandle => ErrorKind::InvalidHandle,
            SysError::SymlinkLoop => ErrorKind::SymlinkLoop,
            SysError::NotFound => ErrorKind::NotFound,
            SysError::Io => ErrorKind::Io,
            SysError::NotExecutable => ErrorKind::NotExecutable,
            SysError::AccessDenied => ErrorKind::AccessDenied,
            SysError::InvalidArgument => ErrorKind::InvalidArgument,
            SysError::OutOfMemory => ErrorKind::OutOfMemory,
            SysError::UnsupportedOperation => ErrorKind::UnsupportedOperation,
            SysError::WouldBlock => ErrorKind::WouldBlock,
            SysError::BufferFull => ErrorKind::BufferFull,
            SysError::PoolExhausted => ErrorKind::PoolExhausted,
            SysError::NameTooLong => ErrorKind::NameTooLong,
            SysError::InvalidEncoding => ErrorKind::InvalidEncoding,
            SysError::NotMapped => ErrorKind::NotMapped,
            SysError::BrokenPipe => ErrorKind::BrokenSocket,
            SysError::IsDirectory => ErrorKind::IsDirectory,
            SysError::DirectoryNotEmpty => ErrorKind::DirectoryNotEmpty,
            SysError::TypeMismatch => ErrorKind::TypeMismatch,
            SysError::ResourceBusy => ErrorKind::ResourceBusy,
            SysError::TimedOut => ErrorKind::TimedOut,
            SysError::AlreadyExists => ErrorKind::AlreadyExists,
            SysError::NotDirectory => ErrorKind::NotDirectory,
            SysError::NoSpace => return Error::no_space("no space left on filesystem".into()),
            _ => ErrorKind::Unknown,
        };
        Error { kind, message: "".into() }
    }
}

impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Self {
        use std::io::ErrorKind as Io;

        if let Some(code) = error.raw_os_error().and_then(|code| usize::try_from(code).ok()) {
            return SysError::from_raw(code).into();
        }
        let kind = match error.kind() {
            Io::NotFound => ErrorKind::NotFound,
            Io::InvalidInput | Io::InvalidFilename => ErrorKind::InvalidArgument,
            Io::InvalidData => ErrorKind::InvalidEncoding,
            Io::Unsupported => ErrorKind::UnsupportedOperation,
            Io::UnexpectedEof => ErrorKind::EndOfStream,
            Io::WriteZero => ErrorKind::WriteZero,
            Io::Other => ErrorKind::Application,
            _ => ErrorKind::Unknown,
        };
        Self::new(kind, error.to_string())
    }
}

impl From<IoError> for Error {
    fn from(error: IoError) -> Self {
        let kind = match error {
            IoError::InvalidUtf8 { .. } => ErrorKind::InvalidEncoding,
            IoError::UnexpectedEof { .. } => ErrorKind::EndOfStream,
            IoError::WriteZero { .. } => ErrorKind::WriteZero,
        };
        Self::new(kind, error.to_string())
    }
}

impl From<vespertine_base::Error> for Error {
    fn from(error: vespertine_base::Error) -> Self {
        match error {
            vespertine_base::Error::Sys(error) => error.into(),
            vespertine_base::Error::Packet(error) => error.into(),
            vespertine_base::Error::Stream(error) => error.into(),
            vespertine_base::Error::Network(failure) => failure.into(),
            vespertine_base::Error::Disconnected => Self::broken_socket(error.to_string()),
        }
    }
}

impl From<Failure> for Error {
    fn from(failure: Failure) -> Self {
        let kind = match failure {
            Failure::Internal => ErrorKind::Io,
            Failure::InvalidRequest => ErrorKind::InvalidArgument,
            Failure::VersionMismatch => ErrorKind::UnsupportedOperation,
            Failure::TooManyConnections | Failure::ResourceExhausted => ErrorKind::PoolExhausted,
            Failure::HostNotFound => ErrorKind::NotFound,
            Failure::Unreachable => ErrorKind::NetworkUnreachable,
            Failure::Refused => ErrorKind::ConnectionRefused,
            Failure::Reset => ErrorKind::ConnectionReset,
            Failure::TimedOut => ErrorKind::TimedOut,
        };
        Self::new(kind, failure.to_string())
    }
}

impl Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        if self.message.is_empty() { write!(f, "{:?}", self.kind) } else { f.write_str(&self.message) }
    }
}

impl Error {
    pub fn new(kind: ErrorKind, message: String) -> Self { Self { kind, message } }

    pub fn context(mut self, context: impl Display) -> Self {
        self.message = format!("{context}: {self}");
        self
    }
}

macro_rules! error_constructors {
    (
        $(
            $fn_name:ident => $kind:ident
        ),* $(,)?
    ) => {

        impl Error {
            $(

                pub fn $fn_name(message: String) -> Self {
                    Self { kind: ErrorKind::$kind, message }
                }
            )*
        }
    };
}

error_constructors! {
    not_found => NotFound,
    access_denied => AccessDenied,
    invalid_argument => InvalidArgument,
    invalid_handle => InvalidHandle,
    invalid_pointer => InvalidPointer,
    out_of_memory => OutOfMemory,
    broken_socket => BrokenSocket,
    would_block => WouldBlock,
    buffer_full => BufferFull,
    pool_exhausted => PoolExhausted,
    name_too_long => NameTooLong,
    invalid_encoding => InvalidEncoding,
    not_mapped => NotMapped,
    unsupported_operation => UnsupportedOperation,
    end_of_stream => EndOfStream,
    application => Application,
    write_zero => WriteZero,
    unknown => Unknown,
    no_space => NoSpace,
    is_directory => IsDirectory,
    directory_not_empty => DirectoryNotEmpty,
    io => Io,
    resource_busy => ResourceBusy,
    connection_refused => ConnectionRefused,
    connection_reset => ConnectionReset,
    network_unreachable => NetworkUnreachable,
    timeout => TimedOut,
    already_exists => AlreadyExists,
    not_directory => NotDirectory,
}

impl From<vpacket::Error> for Error {
    fn from(error: vpacket::Error) -> Self {
        match error.kind {
            vpacket::ErrorKind::InvalidArgument => Self::invalid_argument(error.message),
            vpacket::ErrorKind::InvalidEncoding => Self::invalid_encoding(error.message),
        }
    }
}
