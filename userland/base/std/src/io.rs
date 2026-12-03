use vespertine_abi::HandleID;
pub use vespertine_io::{
    Read,
    Write,
};
use vsys::{
    sys_read,
    sys_write,
};

use crate::Error;

#[derive(Debug, Clone, Copy)]
pub struct HandleReader {
    handle: HandleID,
}

impl HandleReader {
    pub fn new(handle: HandleID) -> Self { Self { handle } }
}

impl Read for HandleReader {
    type Error = Error;

    fn read(&self, buf: &mut [u8]) -> Result<usize, Error> {
        sys_read(self.handle, buf.as_mut_ptr(), buf.len(), usize::MAX).map_err(Error::from)
    }
}

#[derive(Debug, Clone, Copy)]
pub struct HandleWriter {
    handle: HandleID,
}

impl HandleWriter {
    pub fn new(handle: HandleID) -> Self { Self { handle } }

    pub fn handle(&self) -> HandleID { self.handle }
}

impl Write for HandleWriter {
    type Error = Error;

    fn write(&self, buf: &[u8]) -> Result<usize, Error> { sys_write(self.handle, buf.as_ptr(), buf.len(), usize::MAX).map_err(Error::from) }
}
