extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;

use vespertine_abi::packet::TYPE_FIRST_RECORD;
use vpacket::packet::record::{
    FieldType,
    TEXT,
};

use crate::packet::record::{
    Field,
    encode_record,
    encode_text,
};
use crate::packet::{
    CallResult,
    RecordDescriptor,
    ServiceClient,
};
use crate::socket::Socket;
use crate::{
    Error,
    Read,
    Write,
};

const READ_TIMEOUT_DS: usize = 20;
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

struct AdapterSocket<'a>(&'a Socket);

impl Read for AdapterSocket<'_> {
    type Error = Error;
    fn read(&self, buf: &mut [u8]) -> Result<usize, Error> { self.0.read_timeout(buf, READ_TIMEOUT_DS) }
}

impl Write for AdapterSocket<'_> {
    type Error = Error;
    fn write(&self, buf: &[u8]) -> Result<usize, Error> { self.0.write(buf) }
}

pub fn environment(socket: &Socket, app_id: &str) -> Result<Vec<(String, String)>, Error> {
    let mut session = ServiceClient::from_transport(AdapterSocket(socket));
    let arg = encode_text(app_id, MAX_APP_ID)?;
    let result = session.call(ENVIRONMENT_REQUEST, Some(&arg)).map_err(Error::from)?;
    Ok(Environment::decode(&result)?.0)
}
