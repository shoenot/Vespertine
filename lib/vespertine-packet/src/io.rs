extern crate alloc;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IoError {
    InvalidUtf8 { valid_up_to: usize },
    UnexpectedEof { expected: usize, received: usize },
    WriteZero { expected: usize, written: usize },
}

impl fmt::Display for IoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidUtf8 { valid_up_to } => write!(f, "invalid UTF-8 at byte {valid_up_to}"),
            Self::UnexpectedEof { expected, received } => write!(f, "truncated read: received {received} of {expected} bytes"),
            Self::WriteZero { expected, written } => write!(f, "write stopped after {written} of {expected} bytes"),
        }
    }
}

pub trait Read {
    type Error;

    fn read(&self, buf: &mut [u8]) -> Result<usize, Self::Error>;

    fn read_to_end(&self) -> Result<Vec<u8>, Self::Error> {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 512];
        loop {
            match self.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
                Err(e) => return Err(e),
            }
        }
        Ok(buf)
    }

    fn read_to_string(&self) -> Result<String, Self::Error>
    where
        Self::Error: From<IoError>,
    {
        let bytes = self.read_to_end()?;
        String::from_utf8(bytes).map_err(|error| IoError::InvalidUtf8 { valid_up_to: error.utf8_error().valid_up_to() }.into())
    }

    fn read_exact(&self, buf: &mut [u8]) -> Result<(), Self::Error>
    where
        Self::Error: From<IoError>,
    {
        if self.read_exact_or_eof(buf)? { Ok(()) } else { Err(IoError::UnexpectedEof { expected: buf.len(), received: 0 }.into()) }
    }

    fn read_exact_or_eof(&self, mut buf: &mut [u8]) -> Result<bool, Self::Error>
    where
        Self::Error: From<IoError>,
    {
        let expected = buf.len();
        while !buf.is_empty() {
            match self.read(buf)? {
                0 if buf.len() == expected => return Ok(false),
                0 => {
                    let received = expected - buf.len();
                    return Err(IoError::UnexpectedEof { expected, received }.into());
                },
                count => buf = &mut buf[count..],
            }
        }
        Ok(true)
    }
}

pub trait Write {
    type Error;

    fn write(&self, buf: &[u8]) -> Result<usize, Self::Error>;

    fn write_all(&self, buf: &[u8]) -> Result<(), Self::Error>
    where
        Self::Error: From<IoError>,
    {
        let mut total = 0;
        while total < buf.len() {
            match self.write(&buf[total..]) {
                Ok(0) => {
                    return Err(IoError::WriteZero { expected: buf.len(), written: total }.into());
                },
                Ok(n) => total += n,
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    fn write_string(&self, s: String) -> Result<(), Self::Error>
    where
        Self::Error: From<IoError>,
    {
        let bytes = s.as_bytes();
        self.write_all(bytes)
    }
}

impl<T: Read + ?Sized> Read for Arc<T> {
    type Error = T::Error;

    fn read(&self, buf: &mut [u8]) -> Result<usize, T::Error> { T::read(self, buf) }
}

impl<T: Write + ?Sized> Write for Arc<T> {
    type Error = T::Error;

    fn write(&self, buf: &[u8]) -> Result<usize, T::Error> { T::write(self, buf) }
}
