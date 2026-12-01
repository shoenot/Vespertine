extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use vespertine_abi::app::auth::*;
use vespertine_abi::packet::TYPE_FIRST_RECORD;
use vespertine_abi::tag::CAP_AUTH_CONNECT;
use vespertine_abi::typed::{
    USER_NAME_MAX,
    UserValue,
};
use vespertine_abi::{
    AccessRights,
    UserID,
};
use vpacket::packet::record::{
    FieldType,
    NUMBER,
    TEXT,
};

use crate::packet::record::{
    Field,
    encode_record,
    encode_text,
};
use crate::packet::{
    CallError,
    CallResult,
    RecordDescriptor,
    ServiceClient,
    ServiceDescriptor,
    encode_u64_value,
};
use crate::socket::Socket;
use crate::typed::named_user_value;
use crate::{
    Error,
    ErrorKind,
};

pub const MAX_USER_NAME: usize = USER_NAME_MAX;
const MAX_USER_ROOT_PATH: usize = 4096;
const MAX_ROLE: usize = 64;
const MAX_ROLES: usize = 32;

pub const ACCOUNT_RECORD: RecordDescriptor = RecordDescriptor {
    id: TYPE_FIRST_RECORD,
    name: "vespertine.auth.AccountInfo",
    version: 1,
    fields: &[
        ("id", NUMBER),
        ("name", TEXT),
        ("display_name", TEXT),
        ("first_name", TEXT),
        ("last_name", TEXT),
        ("user_root", TEXT),
        ("roles", FieldType::list(TEXT)),
    ],
};

pub const AUTH_SERVICE: ServiceDescriptor = ServiceDescriptor {
    path: "/System/Services/Auth",
    capability: CAP_AUTH_CONNECT,
    rights: AccessRights::READ.union(AccessRights::WRITE),
};

#[derive(Debug, Clone)]
pub struct AccountInfo {
    pub user: UserValue,
    pub user_root: String,
    pub roles: Vec<String>,
}

impl AccountInfo {
    pub fn home(&self) -> String {
        if self.user_root == "/System" {
            return self.user_root.clone();
        };
        format!("{}/Home", self.user_root)
    }

    pub fn encode(&self) -> Result<Vec<u8>, Error> {
        let roles: Vec<&str> = self.roles.iter().map(String::as_str).collect();
        validate_account_fields(&self.user_root, &roles)?;
        encode_record(
            ACCOUNT_RECORD,
            &[
                Field::Number(u64::from(self.user.id)),
                Field::Text(user_text(&self.user.name, self.user.name_len)?),
                Field::Text(user_text(&self.user.display_name, self.user.display_name_len)?),
                Field::Text(user_text(&self.user.first_name, self.user.first_name_len)?),
                Field::Text(user_text(&self.user.last_name, self.user.last_name_len)?),
                Field::Text(&self.user_root),
                Field::List(roles.into_iter().map(Field::Text).collect()),
            ],
        )
        .map_err(Error::from)
    }

    fn decode(value: &CallResult) -> Result<Self, Error> {
        let fields = ACCOUNT_RECORD.decode_result(value)?;
        let [
            Field::Number(id),
            Field::Text(name),
            Field::Text(display),
            Field::Text(first),
            Field::Text(last),
            Field::Text(root),
            Field::List(items),
        ] = fields.as_slice()
        else {
            return Err(Error::invalid_encoding("invalid Auth account fields".into()));
        };

        if items.len() > MAX_ROLES {
            return Err(Error::invalid_encoding("too many Auth roles".into()));
        }

        let mut roles = Vec::with_capacity(items.len());
        for item in items {
            let Field::Text(role) = item else {
                return Err(Error::invalid_encoding("invalid Auth role".into()));
            };
            roles.push(*role);
        }

        validate_account_fields(root, &roles)?;
        let id = u32::try_from(*id).map_err(|_| Error::invalid_encoding("Auth account ID exceeds u32".into()))?;

        Ok(Self {
            user: named_user_value(id, name, display, first, last)?,
            user_root: (*root).into(),
            roles: roles.into_iter().map(String::from).collect(),
        })
    }
}

fn user_text(bytes: &[u8], len: u8) -> Result<&str, Error> {
    bytes
        .get(..usize::from(len))
        .and_then(|bytes| core::str::from_utf8(bytes).ok())
        .ok_or_else(|| Error::invalid_encoding("invalid account name bytes".into()))
}

fn validate_account_fields(root: &str, roles: &[&str]) -> Result<(), Error> {
    if root.len() > MAX_USER_ROOT_PATH || roles.len() > MAX_ROLES || roles.iter().any(|role| role.len() > MAX_ROLE) {
        return Err(Error::invalid_argument("account root or roles exceed Auth limits".into()));
    }
    Ok(())
}

pub struct AuthClient {
    session: ServiceClient<Socket>,
}

impl AuthClient {
    pub fn connect() -> Result<Self, Error> { Ok(Self { session: ServiceClient::connect(AUTH_SERVICE)? }) }

    pub fn default_user(&mut self) -> Result<AccountInfo, Error> { self.account(AUTH_DEFAULT_USER_REQUEST, None) }

    pub fn lookup_id(&mut self, user: UserID) -> Result<AccountInfo, Error> {
        let argument = encode_u64_value(u64::from(user.0));
        self.account(AUTH_LOOKUP_ID_REQUEST, Some(&argument))
    }

    pub fn lookup_name(&mut self, name: &str) -> Result<AccountInfo, Error> {
        let argument = encode_text(name, MAX_USER_NAME)?;
        self.account(AUTH_LOOKUP_NAME_REQUEST, Some(&argument))
    }

    fn account(&mut self, operation: u32, argument: Option<&[u8]>) -> Result<AccountInfo, Error> {
        let value = self.session.call(operation, argument).map_err(call_error)?;
        AccountInfo::decode(&value)
    }
}

fn call_error(error: CallError) -> Error {
    match error {
        CallError::Io(error) => error,
        CallError::Protocol(error) => error.into(),
        CallError::Closed => Error::end_of_stream("Auth session is closed".into()),
        CallError::Remote { code, message } => {
            let detail = format!("Auth error {code}: {message}");
            match code.get() {
                AUTH_STATUS_NOT_FOUND => Error::not_found(detail),
                AUTH_STATUS_INVALID_REQUEST => Error::invalid_argument(detail),
                _ => Error::unknown(detail),
            }
        },
    }
}

pub fn status_from_error(error: &Error) -> u32 {
    match error.kind {
        ErrorKind::NotFound => AUTH_STATUS_NOT_FOUND,
        ErrorKind::InvalidArgument | ErrorKind::InvalidEncoding | ErrorKind::NameTooLong => AUTH_STATUS_INVALID_REQUEST,
        _ => AUTH_STATUS_INTERNAL_ERROR,
    }
}
