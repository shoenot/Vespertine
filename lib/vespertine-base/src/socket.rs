use vespertine_abi::HandleID;
use vpacket::io::{
    Read,
    Write,
};
use vsys::{
    sys_create_socket,
    sys_read,
    sys_write,
};

use crate::{
    Error, Handle
};

#[derive(Debug)]
pub struct Socket(Handle);

impl Socket {
    pub fn pair() -> Result<(Self, Self), Error> {
        let (a, b) = sys_create_socket()?;
        Ok((Self(Handle::from_id(a)), Self(Handle::from_id(b))))
    }

    pub fn from_handle(handle: Handle) -> Self { Self(handle) }

    pub fn into_handle(self) -> Handle { self.0 }

    pub fn id(&self) -> HandleID { self.0.id() }
}

impl Read for Socket {
    type Error = Error;

    fn read(&self, buf: &mut [u8]) -> Result<usize, Error> { Ok(sys_read(self.id(), buf.as_mut_ptr(), buf.len(), 0)?) }
}

impl Write for Socket {
    type Error = Error;

    fn write(&self, buf: &[u8]) -> Result<usize, Error> { Ok(sys_write(self.id(), buf.as_ptr(), buf.len(), 0)?) }
}
