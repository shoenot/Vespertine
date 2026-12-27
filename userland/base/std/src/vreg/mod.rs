use vespertine_abi::app::vreg::*;
use vespertine_base::fs::PathBase;
use vespertine_base::vreg::{
    self,
    MAX_APP_ID,
    MAX_ENTRYPOINT,
};
pub use vespertine_base::vreg::{
    APP_QUERY,
    APPLICATION_RECORD,
    LaunchTarget,
    MAX_APP_NAME,
    ResolvedApplication,
    VREG_SERVICE,
};
use vpacket::packet::ServiceClient;

use crate::packet::record::{
    Field,
    encode_record,
};
use crate::socket::Socket;
use crate::{
    Error,
    ErrorKind,
    env,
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

pub struct VRegistryClient {
    session: ServiceClient<Socket>,
}

impl VRegistryClient {
    pub fn connect() -> Result<Self, Error> { Self::connect_from(env::root(), env::cwd()) }

    pub fn connect_from(root: vespertine_abi::HandleID, cwd: vespertine_abi::HandleID) -> Result<Self, Error> {
        let socket = VREG_SERVICE
            .connect(PathBase { root, cwd })
            .map_err(|error| Error::from(error).context(format_args!("cannot connect to '{}'", VREG_SERVICE.path)))?;
        Ok(Self { session: ServiceClient::from_transport(socket) })
    }

    pub fn resolve(&mut self, name: &str) -> Result<ResolvedApplication, Error> { Ok(vreg::resolve(&mut self.session, name)?) }

    pub fn list(&mut self) -> Result<Vec<ResolvedApplication>, Error> {
        let mut stream = self.session.call_stream(VREG_LIST_REQUEST, None).map_err(vreg::call_error)?;
        let mut apps = Vec::new();

        while let Some(value) = stream.next_item().map_err(vreg::call_error)? {
            apps.push(ResolvedApplication::decode(&value)?);
        }
        Ok(apps)
    }

    pub fn count(&mut self) -> Result<u64, Error> {
        self.session.call(VREG_COUNT_REQUEST, None).map_err(vreg::call_error)?.as_u64().map_err(Error::from)
    }

    pub fn reload(&mut self) -> Result<(), Error> {
        let reply = self.session.call(VREG_RELOAD_REQUEST, None).map_err(vreg::call_error)?;
        if !reply.bytes().is_empty() {
            return Err(Error::invalid_encoding("unexpected reload result".into()));
        }
        Ok(())
    }

    pub fn resolve_app(&mut self, id: &str, entry: Option<&str>) -> Result<ResolvedApplication, Error> {
        if entry == Some("") {
            return Err(Error::invalid_argument("empty entrypoint".into()));
        };
        let argument = encode_record(APP_QUERY, &[Field::Text(id), Field::Text(entry.unwrap_or_default())])?;
        let value = self.session.call(VREG_RESOLVE_APP_REQUEST, Some(&argument)).map_err(vreg::call_error)?;
        Ok(ResolvedApplication::decode(&value)?)
    }
}

pub fn status_from_error(error: &Error) -> u32 {
    match error.kind {
        ErrorKind::NotFound => VREG_STATUS_NOT_FOUND,
        ErrorKind::InvalidArgument | ErrorKind::InvalidEncoding | ErrorKind::NameTooLong => VREG_STATUS_INVALID_REQUEST,
        _ => VREG_STATUS_INTERNAL_ERROR,
    }
}
