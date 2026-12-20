extern crate alloc;

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::num::NonZeroU32;

use vespertine_abi::packet::{
    KIND_ITEM,
    KIND_REPLY,
    KIND_TYPE_DESCRIPTION,
};

use super::{
    ReplyBody,
    Request,
    decode_reply,
    decode_u64_value,
    write_request,
};
use crate::packet::record::{
    RecordSchema,
    SchemaTable,
};
use crate::packet::{
    Packet,
    ServicePacketReader,
    decode_item,
    rpc,
};
use crate::{
    Error,
};

use crate::io::{
    IoError,
    Read,
    Write,
};

#[derive(Debug)]
pub enum CallError<E> {
    Io(E),
    Protocol(Error),
    Remote { code: NonZeroU32, message: String },
    Closed,
}

pub struct CallResult {
    payload: Vec<u8>,
    value_offset: usize,
    schema: Option<Arc<RecordSchema>>,
}

impl CallResult {
    pub fn bytes(&self) -> &[u8] { &self.payload[self.value_offset..] }

    pub fn as_u64(&self) -> Result<u64, Error> { decode_u64_value(self.bytes()) }

    pub fn schema(&self) -> Option<&RecordSchema> { self.schema.as_deref() }
}

struct Connection<T> {
    io: T,
    reader: ServicePacketReader,
}

impl<T> Connection<T> {
    fn new(io: T) -> Self { Self { io, reader: ServicePacketReader::service() } }
}

pub struct ServiceClient<T> {
    transport: Option<Connection<T>>,
    next_id: u32,
    schemas: SchemaTable,
}

impl<T, E> ServiceClient<T>
where
    T: Read<Error = E> + Write<Error = E>,
    E: From<Error> + From<IoError>,
{
    pub fn from_transport(transport: T) -> Self {
        Self { transport: Some(Connection::new(transport)), next_id: 1, schemas: SchemaTable::default() }
    }

    pub fn transport(&self) -> Option<&T> { self.transport.as_ref().map(|c| &c.io) }

    fn start_request(&mut self, operation: u32, argument: Option<&[u8]>) -> Result<(Connection<T>, u32), CallError<E>> {
        let arguments = argument.unwrap_or_default();
        if arguments.len() > rpc::MAX_ENVELOPE_BODY {
            return Err(CallError::Protocol(Error::invalid_argument("request arguments exceed packet limit".into())));
        }
        let transport = self.transport.take().ok_or(CallError::Closed)?;
        let id = self.allocate_request_id();
        write_request(&transport.io, Request { id, operation, arguments }).map_err(CallError::Io)?;
        Ok((transport, id))
    }

    pub fn call(&mut self, operation: u32, argument: Option<&[u8]>) -> Result<CallResult, CallError<E>> {
        let (mut transport, id) = self.start_request(operation, argument)?;
        let packet = next_packet(&mut transport, &mut self.schemas)?;
        let reply = decode_reply(packet.as_ref()).map_err(CallError::Protocol)?;

        if reply.id != id {
            return Err(CallError::Protocol(Error::invalid_encoding("service reply ID does not match request ID".into())));
        }

        match reply.body {
            ReplyBody::Success(value) => {
                let value_offset = packet.payload.len() - value.len();
                let schema = self.schemas.lookup(value).map_err(CallError::Protocol)?;
                self.transport = Some(transport);
                Ok(CallResult { payload: packet.payload, value_offset, schema })
            },
            ReplyBody::Failure { code, message } => {
                self.transport = Some(transport);
                Err(CallError::Remote { code, message: String::from(message) })
            },
        }
    }

    fn allocate_request_id(&mut self) -> u32 {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1).max(1);
        id
    }

    pub fn begin_reply_stream(&mut self, operation: u32, argument: Option<&[u8]>) -> Result<ReplyReader<T>, CallError<E>> {
        let (transport, id) = self.start_request(operation, argument)?;
        let mut reader = ReplyReader::from_connection(transport, id);
        reader.schemas = core::mem::take(&mut self.schemas);
        Ok(reader)
    }

    pub fn call_stream(&mut self, operation: u32, argument: Option<&[u8]>) -> Result<ReplyStream<'_, T>, CallError<E>> {
        let reader = self.begin_reply_stream(operation, argument)?;
        Ok(ReplyStream { session: self, reader })
    }
}

impl<T> ServiceClient<T> {
    /// `reader` must come from begin_reply_stream
    pub fn reclaim_reply_stream(&mut self, reader: &mut ReplyReader<T>) {
        if self.transport.is_none() &&
            reader.finished &&
            let Some(transport) = reader.source.take()
        {
            self.transport = Some(transport);
            self.schemas = core::mem::take(&mut reader.schemas);
        }
    }
}

struct ReplyInput<'a, R>(&'a R);

impl<E> From<Error> for CallError<E> {
    fn from(error: Error) -> Self { Self::Protocol(error) }
}

impl<E: From<IoError>> From<IoError> for CallError<E> {
    fn from(error: IoError) -> Self { Self::Io(error.into()) }
}

impl<R: Read> Read for ReplyInput<'_, R> {
    type Error = CallError<R::Error>;

    fn read(&self, bytes: &mut [u8]) -> Result<usize, Self::Error> { self.0.read(bytes).map_err(CallError::Io) }
}

fn next_packet<R: Read>(connection: &mut Connection<R>, schemas: &mut SchemaTable) -> Result<Packet, CallError<R::Error>>
where
    R::Error: From<IoError>,
{
    loop {
        let packet = connection
            .reader
            .read_packet(&ReplyInput(&connection.io))?
            .ok_or_else(|| CallError::from(IoError::UnexpectedEof { expected: vespertine_abi::packet::HEADER_LEN, received: 0 }))?;
        if packet.kind != KIND_TYPE_DESCRIPTION {
            return Ok(packet);
        }
        schemas.declare(&packet.payload).map_err(CallError::Protocol)?;
    }
}

/// Receives the reply stream for an already-started request.
pub struct ReplyReader<R> {
    source: Option<Connection<R>>,
    schemas: SchemaTable,
    id: u32,
    finished: bool,
}

impl<R: Read> ReplyReader<R>
where
    R::Error: From<IoError>,
{
    pub fn new(source: R, id: u32) -> Self { Self::from_connection(Connection::new(source), id) }

    fn from_connection(source: Connection<R>, id: u32) -> Self {
        Self { source: Some(source), schemas: SchemaTable::default(), id, finished: false }
    }

    /// Returns items until the terminal reply. An error ends the stream.
    pub fn next_item(&mut self) -> Result<Option<CallResult>, CallError<R::Error>> {
        if self.finished {
            return Ok(None);
        }

        let result = self.read_item();
        match result {
            Ok(Some(_)) => {},
            Ok(None) | Err(CallError::Remote { .. }) => self.finished = true,
            Err(_) => {
                self.finished = true;
                self.source = None;
            },
        }
        result
    }

    fn read_item(&mut self) -> Result<Option<CallResult>, CallError<R::Error>> {
        let source = self.source.as_mut().ok_or(CallError::Closed)?;
        let packet = next_packet(source, &mut self.schemas)?;
        match packet.kind {
            KIND_ITEM => {
                let item = decode_item(packet.as_ref()).map_err(CallError::Protocol)?;
                if item.id != self.id {
                    return Err(CallError::Protocol(Error::invalid_encoding("stream item request ID mismatch".into())));
                }

                let value_offset = packet.payload.len() - item.value.len();
                let schema = self.schemas.lookup(item.value).map_err(CallError::Protocol)?;
                Ok(Some(CallResult { payload: packet.payload, value_offset, schema }))
            },
            KIND_REPLY => {
                let reply = decode_reply(packet.as_ref()).map_err(CallError::Protocol)?;
                if reply.id != self.id {
                    return Err(CallError::Protocol(Error::invalid_encoding("terminal reply request ID mismatch".into())));
                }

                match reply.body {
                    ReplyBody::Success([]) => Ok(None),
                    ReplyBody::Success(_) => {
                        Err(CallError::Protocol(Error::invalid_encoding("successful stream terminator carried a value".into())))
                    },
                    ReplyBody::Failure { code, message } => Err(CallError::Remote { code, message: String::from(message) }),
                }
            },
            _ => Err(CallError::Protocol(Error::invalid_encoding("unexpected packet in reply stream".into()))),
        }
    }
}

pub struct ReplyStream<'a, T> {
    session: &'a mut ServiceClient<T>,
    reader: ReplyReader<T>,
}

impl<T: Read> ReplyStream<'_, T>
where
    T::Error: From<IoError>,
{
    pub fn next_item(&mut self) -> Result<Option<CallResult>, CallError<T::Error>> {
        let result = self.reader.next_item();
        self.session.reclaim_reply_stream(&mut self.reader);
        result
    }
}
