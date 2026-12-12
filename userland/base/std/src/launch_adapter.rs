extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;

use vespertine_abi::Signal;
use vespertine_abi::packet::TYPE_FIRST_RECORD;
use vpacket::packet::record::{
    FieldType,
    TEXT,
};

use crate::packet::record::{
    Field,
    encode_record,
};
use crate::packet::types::string::encode_text;
use crate::packet::{
    CallResult,
    RecordDescriptor,
    ServiceClient,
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
pub const MAX_APP_ID: usize = 256;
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

struct AdapterSocket<'a> {
    socket: &'a Socket,
    deadline_ns: usize,
}

impl Read for AdapterSocket<'_> {
    type Error = Error;

    fn read(&self, buf: &mut [u8]) -> Result<usize, Error> {
        if buf.is_empty() {
            return Ok(0);
        }
        let reader = self.socket.try_reader();
        while get_monotonic_time()? < self.deadline_ns {
            match reader.read(buf) {
                Ok(count) => return Ok(count),
                Err(error) if error.kind == ErrorKind::WouldBlock => {},
                Err(error) => return Err(error),
            }
            let ready = wait_until(self.socket.handle(), Signal::READABLE, self.deadline_ns)?;
            if ready == Signal(0) {
                break;
            }
        }
        Err(Error::unknown("launch adapter reply timed out".into()))
    }
}

impl Write for AdapterSocket<'_> {
    type Error = Error;

    fn write(&self, buf: &[u8]) -> Result<usize, Error> { self.socket.write(buf) }
}

pub fn environment(socket: &Socket, app_id: &str) -> Result<Vec<(String, String)>, Error> {
    let arg = encode_text(app_id, MAX_APP_ID)?;
    let deadline_ns = get_monotonic_time()?.saturating_add(REPLY_TIMEOUT_NS);
    let mut session = ServiceClient::from_transport(AdapterSocket { socket, deadline_ns });
    let result = session.call(ENVIRONMENT_REQUEST, Some(&arg)).map_err(Error::from)?;
    Ok(Environment::decode(&result)?.0)
}
