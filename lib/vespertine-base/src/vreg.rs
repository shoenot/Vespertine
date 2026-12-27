use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use vespertine_abi::AccessRights;
use vespertine_abi::app::vreg::*;
use vespertine_abi::packet::TYPE_FIRST_RECORD;
use vespertine_abi::tag::CAP_VREG_CONNECT;
use vpacket::packet::record::{
    Field,
    TEXT,
    decode_fields,
    encode_record,
};
use vpacket::packet::types::datetime::DateTimeValue;
use vpacket::packet::types::string::encode_text;
use vpacket::packet::{
    CallError,
    CallResult,
    RecordDescriptor,
    ServiceClient,
};

use crate::launcher::Failure;
use crate::{
    Error,
    ServiceDescriptor,
    Socket,
};

pub const MAX_APP_NAME: usize = 256;
pub const MAX_APP_ID: usize = 256;
const MAX_VERSION: usize = 256;
const MAX_DISPLAY_NAME: usize = 256;
const MAX_BUNDLE_PATH: usize = 4096;
pub const MAX_ENTRYPOINT: usize = 256;
const MAX_BINARY_NAME: usize = 256;
const MAX_TIMESTAMP: usize = 64;

pub const APPLICATION_RECORD: RecordDescriptor = RecordDescriptor {
    id: TYPE_FIRST_RECORD,
    name: "vespertine.vreg.ResolvedApplication",
    version: 1,
    fields: &[
        ("command", TEXT),
        ("app_id", TEXT),
        ("version", TEXT),
        ("bundle", TEXT),
        ("entrypoint", TEXT),
        ("binary", TEXT),
        ("display_name", TEXT),
        ("installed_ts", TEXT),
        ("updated_ts", TEXT),
    ],
};

pub const APP_QUERY: RecordDescriptor = RecordDescriptor {
    id: TYPE_FIRST_RECORD,
    name: "vespertine.vreg.ApplicationQuery",
    version: 1,
    fields: &[("id", TEXT), ("entrypoint", TEXT)],
};

#[derive(Debug, Clone)]
pub struct ResolvedApplication {
    pub command: String,
    pub app_id: String,
    pub version: String,
    pub bundle: String,
    pub entrypoint: String,
    pub binary: String,
    pub display_name: String,
    pub installed_ts: DateTimeValue,
    pub updated_ts: DateTimeValue,
}

impl ResolvedApplication {
    pub fn encode(&self) -> Result<Vec<u8>, Error> {
        let installed = self.installed_ts.as_iso_string();
        let updated = self.updated_ts.as_iso_string();
        let values = [
            Field::Text(&self.command),
            Field::Text(&self.app_id),
            Field::Text(&self.version),
            Field::Text(&self.bundle),
            Field::Text(&self.entrypoint),
            Field::Text(&self.binary),
            Field::Text(&self.display_name),
            Field::Text(&installed),
            Field::Text(&updated),
        ];

        validate_lengths(&values)?;
        encode_record(APPLICATION_RECORD, &values).map_err(Error::from)
    }

    pub fn decode(value: &CallResult) -> Result<Self, Error> {
        let schema = value.schema().ok_or_else(|| vpacket::Error::invalid_encoding("expected application record".into()))?;
        if !APPLICATION_RECORD.matches(schema) {
            return Err(vpacket::Error::invalid_encoding("unexpected application schema".into()).into());
        }

        let values = decode_fields(schema, value.bytes())?;
        validate_lengths(&values)?;

        let [
            Field::Text(command),
            Field::Text(app_id),
            Field::Text(version),
            Field::Text(bundle),
            Field::Text(entrypoint),
            Field::Text(binary),
            Field::Text(display_name),
            Field::Text(installed),
            Field::Text(updated),
        ] = values.as_slice()
        else {
            return Err(vpacket::Error::invalid_encoding("invalid application fields".into()).into());
        };

        Ok(Self {
            command: (*command).into(),
            app_id: (*app_id).into(),
            version: (*version).into(),
            bundle: (*bundle).into(),
            entrypoint: (*entrypoint).into(),
            binary: (*binary).into(),
            display_name: (*display_name).into(),
            installed_ts: DateTimeValue::from_iso_string(installed).unwrap_or(DateTimeValue::EMPTY),
            updated_ts: DateTimeValue::from_iso_string(updated).unwrap_or(DateTimeValue::EMPTY),
        })
    }

    pub fn target(&self) -> LaunchTarget { LaunchTarget { application: self.app_id.clone(), entrypoint: self.entrypoint.clone() } }

    pub fn into_target(self) -> LaunchTarget { LaunchTarget { application: self.app_id, entrypoint: self.entrypoint } }
}

fn validate_lengths(values: &[Field<'_>]) -> Result<(), Error> {
    let limits = [
        MAX_APP_NAME,
        MAX_APP_ID,
        MAX_VERSION,
        MAX_BUNDLE_PATH,
        MAX_ENTRYPOINT,
        MAX_BINARY_NAME,
        MAX_DISPLAY_NAME,
        MAX_TIMESTAMP,
        MAX_TIMESTAMP,
    ];

    for (value, limit) in values.iter().zip(limits) {
        if let Field::Text(text) = value &&
            text.len() > limit
        {
            return Err(vsys::SysError::NameTooLong.into());
        }
    }
    Ok(())
}

pub const VREG_SERVICE: ServiceDescriptor =
    ServiceDescriptor { path: "/Services/VRegistry", capability: CAP_VREG_CONNECT, rights: AccessRights::READ.union(AccessRights::WRITE) };

pub fn resolve(session: &mut ServiceClient<Socket>, name: &str) -> Result<ResolvedApplication, Failure> {
    let argument = encode_text(name, MAX_APP_NAME)?;
    let value = session.call(VREG_RESOLVE_REQUEST, Some(&argument)).map_err(call_error)?;
    Ok(ResolvedApplication::decode(&value)?)
}

pub fn call_error(error: CallError<Error>) -> Failure {
    match error {
        CallError::Io(error) => error.into(),
        CallError::Protocol(error) => error.into(),
        CallError::Closed => Error::Disconnected.into(),
        CallError::Remote { code, message } => {
            let detail = format!("VReg error {code}: {message}");
            match code.get() {
                VREG_STATUS_NOT_FOUND => Failure::NotFound(detail),
                VREG_STATUS_INVALID_REQUEST => Failure::InvalidRequest(detail),
                _ => Failure::Other(detail),
            }
        },
    }
}

#[derive(Debug, Clone)]
pub struct LaunchTarget {
    application: String,
    entrypoint: String,
}

impl LaunchTarget {
    pub(crate) fn into_parts(self) -> (String, String) { (self.application, self.entrypoint) }
}
