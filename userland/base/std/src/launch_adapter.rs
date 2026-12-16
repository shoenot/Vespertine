extern crate alloc;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use core::cell::Cell;

use vespertine_abi::Signal;
use vespertine_abi::packet::TYPE_FIRST_RECORD;
use vpacket::packet::record::{
    BYTES,
    FieldType,
    TEXT,
};

use crate::packet::record::{
    Field,
    encode_record,
};
use crate::packet::{
    CallResult,
    RecordDescriptor,
};
use crate::proc::wait_until;
use crate::socket::Socket;
use crate::time::get_monotonic_time;
use crate::{
    Error,
    ErrorKind,
    Read,
    Write,
};

const REPLY_TIMEOUT_NS: usize = 2_000_000_000;
const MAX_ENTRIES: usize = 32;
const MAX_NAME: usize = 128;
const MAX_VALUE: usize = 1024;
const MAX_ENVIRONMENT_BYTES: usize = 4096;

pub const ENVIRONMENT_REQUEST: u32 = 1;
pub const PREPARE_RECORD: RecordDescriptor = RecordDescriptor {
    id: TYPE_FIRST_RECORD + 1,
    name: "vespertine.launch_adapter.Prepare",
    version: 2,
    fields: &[("application", TEXT), ("user", TEXT), ("home", TEXT), ("data", BYTES)],
};
pub const ENVIRONMENT_RECORD: RecordDescriptor = RecordDescriptor {
    id: TYPE_FIRST_RECORD,
    name: "vespertine.launch_adapter.Environment",
    version: 1,
    fields: &[("names", FieldType::list(TEXT)), ("values", FieldType::list(TEXT))],
};

pub struct Environment(pub Vec<(String, String)>);

impl Environment {
    fn validate(&self) -> Result<(), Error> {
        if self.0.len() > MAX_ENTRIES ||
            self.0.iter().any(|(name, value)| name.len() > MAX_NAME || value.len() > MAX_VALUE) ||
            4 + self.0.iter().map(|(n, v)| 8 + n.len() + v.len()).sum::<usize>() > MAX_ENVIRONMENT_BYTES
        {
            return Err(Error::invalid_argument("launch environment exceeds service limits".into()));
        }
        Ok(())
    }

    pub fn encode(&self) -> Result<Vec<u8>, Error> {
        self.validate()?;

        let (names, values) = self.0.iter().map(|(name, value)| (Field::Text(name.as_str()), Field::Text(value.as_str()))).unzip();

        Ok(encode_record(ENVIRONMENT_RECORD, &[Field::List(names), Field::List(values)])?)
    }

    pub fn decode(result: &CallResult) -> Result<Self, Error> {
        let fields = ENVIRONMENT_RECORD.decode_result(result)?;
        let [Field::List(names), Field::List(values)] = fields.as_slice() else {
            return Err(Error::invalid_encoding("invalid environment fields".into()));
        };

        if names.len() != values.len() || names.len() > MAX_ENTRIES {
            return Err(Error::invalid_encoding("invalid environment entry count".into()));
        }

        let mut entries = Vec::with_capacity(names.len());
        for (name, value) in names.iter().zip(values) {
            let (Field::Text(name), Field::Text(value)) = (name, value) else {
                return Err(Error::invalid_encoding("invalid environment entry".into()));
            };
            entries.push((String::from(*name), String::from(*value)));
        }

        let environment = Self(entries);
        environment.validate()?;
        Ok(environment)
    }
}

struct AdapterSocket {
    socket: Socket,
    deadline_ns: Cell<usize>,
}

impl Read for AdapterSocket {
    type Error = Error;

    fn read(&self, buf: &mut [u8]) -> Result<usize, Error> {
        if buf.is_empty() {
            return Ok(0);
        }
        let reader = self.socket.try_reader();
        let deadline = self.deadline_ns.get();
        while get_monotonic_time()? < deadline {
            match reader.read(buf) {
                Ok(count) => return Ok(count),
                Err(error) if error.kind == ErrorKind::WouldBlock => {},
                Err(error) => return Err(error),
            }
            let ready = wait_until(self.socket.handle(), Signal::READABLE, deadline)?;
            if ready == Signal(0) {
                break;
            }
        }
        Err(Error::unknown("launch adapter reply timed out".into()))
    }
}

impl Write for AdapterSocket {
    type Error = Error;

    fn write(&self, buf: &[u8]) -> Result<usize, Error> {
        if buf.is_empty() {
            return Ok(0);
        }
        let ready = wait_until(self.socket.handle(), Signal::WRITABLE | Signal::PEER_CLOSED, self.deadline_ns.get())?;
        if ready.contains(Signal::PEER_CLOSED) {
            return Err(Error::end_of_stream("launch adapter exited".into()));
        }
        if !ready.contains(Signal::WRITABLE) {
            return Err(Error::unknown("launch adapter request timed out".into()));
        }
        self.socket.write(buf)
    }
}

/// the schema table, frame reader, and request ids live for the entire session
pub struct AdapterClient(vpacket::packet::ServiceClient<AdapterSocket>);

impl AdapterClient {
    pub fn new(socket: Socket) -> Self {
        Self(vpacket::packet::ServiceClient::from_transport(AdapterSocket { socket, deadline_ns: Cell::new(0) }))
    }

    pub fn prepare(&mut self, app_id: &str, user: &str, home: &str, data: &[u8]) -> Result<Vec<u8>, Error> {
        let arg = encode_record(PREPARE_RECORD, &[Field::Text(app_id), Field::Text(user), Field::Text(home), Field::Bytes(data)])?;
        let transport = self.0.transport().ok_or_else(|| Error::end_of_stream("launch adapter session closed".into()))?;
        transport.deadline_ns.set(get_monotonic_time()?.saturating_add(REPLY_TIMEOUT_NS));
        let result = self.0.call(ENVIRONMENT_REQUEST, Some(&arg)).map_err(Error::from)?;
        encode_env(&Environment::decode(&result)?.0)
    }
}

fn encode_env(env: &[(String, String)]) -> Result<Vec<u8>, Error> {
    let mut bytes = Vec::new();
    for (name, value) in env {
        if name.is_empty() || name.contains('=') || name.contains('\0') || value.contains('\0') {
            return Err(Error::invalid_argument(format!("invalid environment entry '{name}'")));
        }
        bytes.extend_from_slice(name.as_bytes());
        bytes.push(b'=');
        bytes.extend_from_slice(value.as_bytes());
        bytes.push(0);
    }

    Ok(bytes)
}
