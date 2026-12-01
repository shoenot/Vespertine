extern crate alloc;
use alloc::string::String;

use vespertine_abi::{
    AccessRights,
    CapabilityID,
};
use vpacket::packet::ServiceClient as PacketClient;
pub use vpacket::packet::*;

use crate::broker::Broker;
use crate::fs::{
    Path,
    resolve,
};
use crate::socket::Socket;
use crate::{
    Error,
    Read,
    Write,
};

pub type CallError = vpacket::packet::CallError<Error>;

pub struct ServiceClient<T>(PacketClient<T>);

impl<T: Read<Error = Error> + Write<Error = Error>> ServiceClient<T> {
    pub fn from_transport(transport: T) -> Self { Self(PacketClient::from_transport(transport)) }

    pub fn call(&mut self, operation: u32, argument: Option<&[u8]>) -> Result<CallResult, CallError> { self.0.call(operation, argument) }

    pub fn call_stream(&mut self, operation: u32, argument: Option<&[u8]>) -> Result<ReplyStream<'_, T>, CallError> {
        self.0.call_stream(operation, argument)
    }
}

pub struct ServiceDescriptor {
    pub path: &'static str,
    pub capability: CapabilityID,
    pub rights: AccessRights,
}

impl ServiceDescriptor {
    fn open_socket(self) -> Result<Socket, Error> {
        let broker_handle = resolve(&Path::new(self.path), AccessRights::READ)?;
        let broker = Broker::from_handle(broker_handle);
        let endpoint = broker.request(self.capability, self.rights)?;
        Ok(Socket::from_handle(endpoint))
    }
}

impl ServiceClient<Socket> {
    pub fn session_handle(&self) -> Result<vespertine_abi::HandleID, Error> {
        self.0.transport().map(Socket::handle).ok_or_else(|| Error::end_of_stream("service session is closed".into()))
    }

    pub fn connect(service: ServiceDescriptor) -> Result<Self, Error> { Ok(Self::from_transport(service.open_socket()?)) }
}

impl From<CallError> for Error {
    fn from(error: CallError) -> Self {
        match error {
            CallError::Io(e) => e,
            CallError::Protocol(e) => e.into(),
            CallError::Closed => Error::end_of_stream("service session is closed".into()),
            CallError::Remote { message, .. } => Error::application(message),
        }
    }
}

pub(crate) fn kernel_reply_error(error: CallError) -> Error {
    match error {
        CallError::Remote { code, message } => Error::from(vsys::SysError::from_raw(code.get() as usize)).context(message),
        error => error.into(),
    }
}

pub struct ServiceSender(Option<Socket>);

impl ServiceSender {
    pub fn connect(service: ServiceDescriptor) -> Result<Self, Error> { Ok(Self(Some(service.open_socket()?))) }

    pub fn from_handle(handle: vespertine_abi::HandleID) -> Self { Self(Some(Socket::from_handle(handle))) }

    pub fn handle(&self) -> Option<vespertine_abi::HandleID> { self.0.as_ref().map(Socket::handle) }

    pub fn send(&mut self, kind: u16, payload: &[u8]) -> Result<(), Error> {
        let socket = self.0.as_ref().ok_or_else(|| Error::end_of_stream("service connection closed".into()))?;

        let result = write_packet(socket, PacketRef::new(kind, payload));
        if result.is_err() {
            self.0 = None
        }; // a partial frame may already have reached
        result
    }
}

#[derive(Clone, Copy)]
pub enum Presentation {
    Preserve,
    Strip,
}

pub struct PacketOutput<W> {
    sink: W,
    presentation: Presentation,
    failed: bool,
}

impl<W: Write<Error = Error>> PacketOutput<W> {
    pub fn new(sink: W, presentation: Presentation) -> Self { Self { sink, presentation, failed: false } }

    pub fn send(&mut self, mut packet: PacketRef<'_>) -> Result<(), Error> {
        if self.failed {
            return Err(Error::end_of_stream("packet output has failed".into()));
        }
        if matches!(self.presentation, Presentation::Strip) {
            packet.display = None;
        }

        let result = vpacket::packet::write_packet(&self.sink, packet);
        if result.is_err() {
            self.failed = true;
        }
        result
    }

    pub fn emit_value(&mut self, payload: &[u8], display: impl FnOnce() -> Option<String>) -> Result<(), Error> {
        let display = match self.presentation {
            Presentation::Preserve => display(),
            Presentation::Strip => None,
        };

        self.send(PacketRef { kind: vespertine_abi::packet::KIND_VALUE, payload, display: display.as_deref() })
    }
}

pub struct RecordRows<'a, W> {
    output: &'a mut PacketOutput<W>,
    descriptor: RecordDescriptor,
}

impl<W: Write<Error = Error>> PacketOutput<W> {
    pub fn records(&mut self, descriptor: RecordDescriptor) -> Result<RecordRows<'_, W>, Error> {
        let payload = record::encode_description(descriptor.id, descriptor.name, descriptor.version, descriptor.fields)?;

        self.send(PacketRef::new(vespertine_abi::packet::KIND_TYPE_DESCRIPTION, &payload))?;

        Ok(RecordRows { output: self, descriptor })
    }

    pub fn emit_text(&mut self, text: &str) -> Result<(), Error> {
        let payload = record::encode_text(text, u32::MAX as usize)?;
        self.emit_value(&payload, || None)
    }
}

impl<W: Write<Error = Error>> RecordRows<'_, W> {
    pub fn row(&mut self, fields: &[record::Field<'_>], display: impl FnOnce() -> Option<String>) -> Result<(), Error> {
        let payload = record::encode_record(self.descriptor, fields)?;
        self.output.emit_value(&payload, display)
    }
}
