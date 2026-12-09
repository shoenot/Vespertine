extern crate alloc;
use core::cell::RefCell;

use alloc::string::String;

use vespertine_abi::packet::{KIND_BYTES, KIND_TYPE_DESCRIPTION, KIND_VALUE, MAX_PIPE_PACKET_CONTENT};
use vespertine_abi::{
    AccessRights,
    CapabilityID, HandleID,
};
use vpacket::packet::ServiceClient as PacketClient;
pub use vpacket::packet::*;

use crate::fs::{
    Path,
    resolve_from,
};
use crate::socket::Socket;
use crate::{
    Error, ErrorKind, HandleReader, HandleWriter, Read, Write, env, portal
};

const BYTE_CHUNK_SIZE: usize = 32 * 1024;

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
    fn open_socket(self, root: HandleID, cwd: HandleID) -> Result<Socket, Error> {
        let portal = resolve_from(&Path::new(self.path), root, cwd, AccessRights::READ)?;
        let session = portal::connect(portal, self.capability, self.rights);
        let _ = vsys::sys_close(portal);
        Ok(Socket::from_handle(session?))
    }
}

impl ServiceClient<Socket> {
    pub fn session_handle(&self) -> Result<vespertine_abi::HandleID, Error> {
        self.0.transport().map(Socket::handle).ok_or_else(|| Error::end_of_stream("service session is closed".into()))
    }

    pub fn connect_from(service: ServiceDescriptor, root: HandleID, cwd: HandleID) -> Result<Self, Error> {
        Ok(Self::from_transport(service.open_socket(root, cwd)?))
    }

    pub fn connect(service: ServiceDescriptor) -> Result<Self, Error> {
        Self::connect_from(service, env::root(), env::cwd())
    }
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
    pub fn connect(service: ServiceDescriptor) -> Result<Self, Error> { Ok(Self(Some(service.open_socket(env::root(), env::cwd())?))) }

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

pub trait PacketSink {
    fn send_item(&self, packet: PacketRef<'_>) -> Result<(), Error>;
}

fn send_handle_item<W: Write<Error = Error>>(writer: &W, handle: HandleID, packet: PacketRef<'_>) -> Result<(), Error> {
    match Socket::borrow_handle(handle).publish_packet(packet, false) {
        Err(e) if e.kind == ErrorKind::UnsupportedOperation => write_packet(writer, packet),
        res => res
    }
}

impl PacketSink for Socket {
    fn send_item(&self, packet: PacketRef<'_>) -> Result<(), Error> {
        send_handle_item(self, self.handle(), packet)
    }
}

impl PacketSink for HandleWriter {
    fn send_item(&self, packet: PacketRef<'_>) -> Result<(), Error> {
        send_handle_item(self, self.handle(), packet)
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

impl<W: Write<Error = Error>> PacketOutput<W>
where 
    W: PacketSink {
    pub fn new(sink: W, presentation: Presentation) -> Self { Self { sink, presentation, failed: false } }

    pub fn send(&mut self, mut packet: PacketRef<'_>) -> Result<(), Error> {
        if self.failed {
            return Err(Error::end_of_stream("packet output has failed".into()));
        }
        if matches!(self.presentation, Presentation::Strip) {
            packet.display = None;
        }

        let result = self.sink.send_item(packet);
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

        self.send(PacketRef { kind: KIND_VALUE, payload, display: display.as_deref() })
    }
}

pub struct RecordRows<'a, W> {
    output: &'a mut PacketOutput<W>,
    descriptor: RecordDescriptor,
}

impl<W: Write<Error = Error>> PacketOutput<W>
where
    W: PacketSink {
    pub fn records(&mut self, descriptor: RecordDescriptor) -> Result<RecordRows<'_, W>, Error> {
        let payload = record::encode_description(descriptor.id, descriptor.name, descriptor.version, descriptor.fields)?;

        self.send(PacketRef::new(KIND_TYPE_DESCRIPTION, &payload))?;

        Ok(RecordRows { output: self, descriptor })
    }

    pub fn emit_text(&mut self, text: &str) -> Result<(), Error> {
        let payload = types::string::encode_text(text, u32::MAX as usize)?;
        self.emit_value(&payload, || None)
    }

    pub fn write_bytes(&mut self, bytes: &[u8]) -> Result<(), Error> {
        for chunk in bytes.chunks(BYTE_CHUNK_SIZE) {
            self.send(PacketRef::new(KIND_BYTES, chunk))?;
        }

        Ok(())
    }
}

impl<W: Write<Error = Error>> RecordRows<'_, W>
where
    W: PacketSink {
    pub fn row(&mut self, fields: &[record::Field<'_>], display: impl FnOnce() -> Option<String>) -> Result<(), Error> {
        let payload = record::encode_record(self.descriptor, fields)?;
        self.output.emit_value(&payload, display)
    }
}

impl PacketOutput<Socket> {
    pub fn stdout() -> Self {
        Self::new(
            Socket::borrow_handle(env::sink()),
            Presentation::Preserve,
        )
    }

    pub fn report() -> Self {
        let handle = if env::report() != HandleID::NONE { env::report() } else { env::sink() };
        Self::new(
            Socket::borrow_handle(handle),
            Presentation::Preserve,
        )
    }
}

pub struct PacketByteReader<R> {
    source: R,
    reader: RefCell<PipelineReader>,
}

impl<R> PacketByteReader<R> {
    pub fn new(source: R, packet_limit: usize) -> Self {
        Self {
            source,
            reader: RefCell::new(PipelineReader::new(packet_limit)),
        }
    }
}

impl PacketByteReader<HandleReader> {
    pub fn stdin() -> Self {
        Self::new(
            HandleReader::new(crate::env::source()),
            MAX_PIPE_PACKET_CONTENT,
        )
    }
}

impl<R: Read<Error = Error>> Read for PacketByteReader<R> {
    type Error = Error;

    fn read(&self, bytes: &mut [u8]) -> Result<usize, Error> {
        self.reader
            .borrow_mut()
            .read_bytes(&self.source, bytes)
            .map_err(|error| match error {
                PipelineReadError::Transport(error) => error,
                PipelineReadError::Projection(error) => error.into(),
                PipelineReadError::Upstream(message) => Error::application(message),
                PipelineReadError::MidItem => {
                    Error::invalid_encoding("packet reader is mid-item".into())
                },
            })
    }
}

