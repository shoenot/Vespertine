extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use vespertine_abi::AccessRights;
use vespertine_abi::app::vreg::*;
use vespertine_abi::packet::TYPE_FIRST_RECORD;
use vespertine_abi::tag::CAP_VREG_CONNECT;
use vpacket::packet::record::TEXT;

use crate::packet::record::{
    Field,
    decode_fields,
    encode_record,
};
use crate::packet::types::string::encode_text;
use crate::packet::{
    CallError,
    CallResult,
    RecordDescriptor,
    ServiceClient,
    ServiceDescriptor,
};
use crate::socket::Socket;
use crate::typed::DateTimeValue;
use crate::{
    Error,
    ErrorKind,
};

pub const MAX_APP_NAME: usize = 256;
const MAX_APP_ID: usize = 256;
const MAX_VERSION: usize = 256;
const MAX_DISPLAY_NAME: usize = 256;
const MAX_BUNDLE_PATH: usize = 4096;
const MAX_ENTRYPOINT: usize = 256;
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
    fields: &[
        ("id", TEXT),
        ("entrypoint", TEXT),
    ],
};

pub fn decode_app_query(bytes: &[u8]) -> Result<(&str, Option<&str>), Error> {
    let fields = APP_QUERY.decode_argument(bytes)?;
    let [Field::Text(id), Field::Text(entry)] = fields.as_slice() else {
        return Err(Error::invalid_argument("invalid application query".into()));
    };
    if id.is_empty() || id.len() > MAX_APP_ID || entry.len() > MAX_ENTRYPOINT || id.contains('\0') || entry.contains('\0') {
        return Err(Error::invalid_argument("invalid application ID or entrypoint".into()));
    }
    Ok((*id, (!entry.is_empty()).then_some(*entry)))
}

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

    fn decode(value: &CallResult) -> Result<Self, Error> {
        let schema = value.schema().ok_or_else(|| Error::invalid_encoding("expected application record".into()))?;
        if !APPLICATION_RECORD.matches(schema) {
            return Err(Error::invalid_encoding("unexpected application schema".into()));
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
            return Err(Error::invalid_encoding("invalid application fields".into()));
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


    pub fn target(&self) -> LaunchTarget {
        LaunchTarget {
            application: self.app_id.clone(),
            entrypoint: self.entrypoint.clone(),
        }
    }

    pub fn into_target(self) -> LaunchTarget {
        LaunchTarget {
            application: self.app_id,
            entrypoint: self.entrypoint,
        }
    }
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
            return Err(Error::name_too_long("application field exceeds limit".into()));
        }
    }
    Ok(())
}

pub const VREG_SERVICE: ServiceDescriptor =
    ServiceDescriptor { path: "/Services/VRegistry", capability: CAP_VREG_CONNECT, rights: AccessRights::READ.union(AccessRights::WRITE) };

pub struct VRegistryClient {
    session: ServiceClient<Socket>,
}

impl VRegistryClient {
    pub fn connect() -> Result<Self, Error> { Ok(Self { session: ServiceClient::connect(VREG_SERVICE)? }) }

    pub fn connect_from(root: vespertine_abi::HandleID, cwd: vespertine_abi::HandleID) -> Result<Self, Error> {
        Ok(Self { session: ServiceClient::connect_from(VREG_SERVICE, root, cwd)? })
    }

    pub fn resolve(&mut self, name: &str) -> Result<ResolvedApplication, Error> {
        let argument = encode_text(name, MAX_APP_NAME)?;
        let value = self.session.call(VREG_RESOLVE_REQUEST, Some(&argument)).map_err(vreg_call_error)?;
        ResolvedApplication::decode(&value)
    }

    pub fn list(&mut self) -> Result<Vec<ResolvedApplication>, Error> {
        let mut stream = self.session.call_stream(VREG_LIST_REQUEST, None).map_err(vreg_call_error)?;
        let mut apps = Vec::new();

        while let Some(value) = stream.next_item().map_err(vreg_call_error)? {
            apps.push(ResolvedApplication::decode(&value)?);
        }
        Ok(apps)
    }

    pub fn count(&mut self) -> Result<u64, Error> {
        self.session.call(VREG_COUNT_REQUEST, None).map_err(vreg_call_error)?.as_u64().map_err(Error::from)
    }

    pub fn reload(&mut self) -> Result<(), Error> {
        let reply = self.session.call(VREG_RELOAD_REQUEST, None).map_err(vreg_call_error)?;
        if !reply.bytes().is_empty() {
            return Err(Error::invalid_encoding("unexpected reload result".into()));
        }
        Ok(())
    }

    pub fn resolve_app(&mut self, id: &str, entry: Option<&str>) -> Result<ResolvedApplication, Error> {
        if entry == Some("") { return Err(Error::invalid_argument("empty entrypoint".into())) };
        let argument = encode_record(APP_QUERY, &[Field::Text(id), Field::Text(entry.unwrap_or_default())])?;
        let value = self.session.call(VREG_RESOLVE_APP_REQUEST, Some(&argument)).map_err(vreg_call_error)?;
        ResolvedApplication::decode(&value)
    }
}

pub fn status_from_error(error: &Error) -> u32 {
    match error.kind {
        ErrorKind::NotFound => VREG_STATUS_NOT_FOUND,
        ErrorKind::InvalidArgument | ErrorKind::InvalidEncoding | ErrorKind::NameTooLong => VREG_STATUS_INVALID_REQUEST,
        _ => VREG_STATUS_INTERNAL_ERROR,
    }
}

fn vreg_call_error(error: CallError) -> Error {
    match error {
        CallError::Io(error) => error,
        CallError::Protocol(error) => error.into(),
        CallError::Closed => Error::end_of_stream("VReg session is closed".into()),
        CallError::Remote { code, message } => {
            let detail = format!("VReg error {code}: {message}");
            match code.get() {
                VREG_STATUS_NOT_FOUND => Error::not_found(detail),
                VREG_STATUS_INVALID_REQUEST => Error::invalid_argument(detail),
                _ => Error::unknown(detail),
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
    pub(crate) fn into_parts(self) -> (String, String) {
        (self.application, self.entrypoint)
    }
}

