extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;

use vespertine_abi::app::hesper::*;
use vespertine_abi::packet::TYPE_FIRST_RECORD;
use vespertine_abi::tag::CAP_LAUNCHER_CONNECT;
use vespertine_abi::{
    AccessRights,
    CapabilityGrant,
    CapabilityID,
    HandleID,
};
use vpacket::packet::record::{
    FieldType,
    NUMBER,
    TEXT,
};

use crate::packet::record::Field::*;
use crate::packet::record::encode_record;
use crate::packet::types::string::encode_text;
use crate::packet::{
    CallError,
    CallResult,
    RecordDescriptor,
    ServiceClient,
    ServiceDescriptor,
};
use crate::portal::{
    PortalOfferId,
    accept_handle,
    offer_handle,
    revoke_offer,
};
use crate::socket::Socket;
use crate::{
    Error,
    Process,
    env,
};

const MAX_CAPABILITY_OFFERS: usize = 32;
pub const MAX_APP_NAME: usize = 256;
const MAX_ARGUMENTS: usize = 128;
const MAX_ARGUMENT_LENGTH: usize = 4096;

#[derive(Debug)]
pub struct AppMetadataResponse {
    pub status: u32,
    pub app_id: String,
    pub display_name: String,
}

#[derive(Debug)]
pub struct ExecuteRequest {
    pub app_name: String,
    pub arguments: Vec<String>,

    pub source_offer: PortalOfferId,
    pub sink_offer: PortalOfferId,
    pub cwd_offer: PortalOfferId,

    pub capability_offers: Vec<CapabilityOffer>,
}

#[derive(Debug)]
pub struct ExecuteResponse {
    pub status: u32,
    pub process_offer: Option<PortalOfferId>,
    pub message: String,
}

#[derive(Debug, Clone, Copy)]
pub struct CapabilityOffer {
    pub capability: CapabilityID,
    pub offer_id: PortalOfferId,
}

pub const LAUNCHER_SERVICE: ServiceDescriptor = ServiceDescriptor {
    path: "/System/Services/Launcher",
    capability: CAP_LAUNCHER_CONNECT,
    rights: AccessRights::READ.union(AccessRights::WRITE),
};
pub const METADATA_RECORD: RecordDescriptor = RecordDescriptor {
    id: TYPE_FIRST_RECORD,
    name: "vespertine.hesper.AppMetadata",
    version: 1,
    fields: &[("app_id", TEXT), ("display_name", TEXT)],
};
pub const EXECUTE_RECORD: RecordDescriptor = RecordDescriptor {
    id: TYPE_FIRST_RECORD + 1,
    name: "vespertine.hesper.Execute",
    version: 1,
    fields: &[
        ("app_name", TEXT),
        ("arguments", FieldType::list(TEXT)),
        ("source_offer", NUMBER),
        ("sink_offer", NUMBER),
        ("cwd_offer", NUMBER),
        ("capabilities", FieldType::list(NUMBER)),
        ("offers", FieldType::list(NUMBER)),
    ],
};

fn byte(value: u64) -> Result<u8, Error> { u8::try_from(value).map_err(|_| Error::invalid_encoding("mode exceeds u8".into())) }
fn positive(value: u64) -> Result<usize, Error> {
    usize::try_from(value).ok().filter(|&n| n != 0).ok_or_else(|| Error::invalid_argument("invalid capability or offer ID".into()))
}

impl AppMetadataResponse {
    fn validate(&self) -> Result<(), Error> {
        if self.app_id.len() > MAX_APP_NAME || self.display_name.len() > MAX_APP_NAME {
            return Err(Error::invalid_argument("application metadata exceeds name limit".into()));
        }
        Ok(())
    }
    pub fn encode(&self) -> Result<Vec<u8>, Error> {
        self.validate()?;
        Ok(encode_record(METADATA_RECORD, &[Text(&self.app_id), Text(&self.display_name)])?)
    }
    pub fn decode(value: &CallResult) -> Result<Self, Error> {
        let fields = METADATA_RECORD.decode_result(value)?;
        let [Text(id), Text(name)] = fields.as_slice() else {
            return Err(Error::invalid_encoding("invalid metadata fields".into()));
        };
        let result = Self { status: HESPER_STATUS_OK, app_id: (*id).into(), display_name: (*name).into() };
        result.validate()?;
        Ok(result)
    }
}
impl ExecuteRequest {
    fn validate(&self) -> Result<(), Error> {
        if self.app_name.len() > MAX_APP_NAME ||
            self.arguments.len() > MAX_ARGUMENTS ||
            self.arguments.iter().any(|arg| arg.len() > MAX_ARGUMENT_LENGTH) ||
            self.capability_offers.len() > MAX_CAPABILITY_OFFERS
        {
            return Err(Error::invalid_argument("launch request exceeds service limits".into()));
        }
        for offer in [self.source_offer, self.sink_offer, self.cwd_offer] {
            positive(offer as u64)?;
        }
        for (index, offer) in self.capability_offers.iter().enumerate() {
            positive(offer.offer_id as u64)?;
            positive(offer.capability.0 as u64)?;
            if self.capability_offers[..index].iter().any(|previous| previous.capability == offer.capability) {
                return Err(Error::invalid_argument("duplicate capability offer".into()));
            }
        }
        Ok(())
    }

    pub fn encode(&self) -> Result<Vec<u8>, Error> {
        self.validate()?;

        let arguments = self.arguments.iter().map(|arg| Text(arg.as_str())).collect();

        let (ids, offers) =
            self.capability_offers.iter().map(|entry| (Number(entry.capability.0 as u64), Number(entry.offer_id as u64))).unzip();

        Ok(encode_record(
            EXECUTE_RECORD,
            &[
                Text(&self.app_name),
                List(arguments),
                Number(self.source_offer as u64),
                Number(self.sink_offer as u64),
                Number(self.cwd_offer as u64),
                List(ids),
                List(offers),
            ],
        )?)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        let fields = EXECUTE_RECORD.decode_argument(bytes)?;
        let [Text(name), List(args), Number(source), Number(sink), Number(cwd), List(ids), List(offers)] = fields.as_slice() else {
            return Err(Error::invalid_encoding("invalid execute fields".into()));
        };

        if args.len() > MAX_ARGUMENTS || ids.len() != offers.len() || ids.len() > MAX_CAPABILITY_OFFERS {
            return Err(Error::invalid_argument("invalid launch list lengths".into()));
        }

        let mut arguments = Vec::with_capacity(args.len());
        for arg in args {
            let Text(arg) = arg else {
                return Err(Error::invalid_encoding("invalid launch argument".into()));
            };
            if arg.len() > MAX_ARGUMENT_LENGTH {
                return Err(Error::invalid_argument("launch argument too long".into()));
            }
            arguments.push(String::from(*arg));
        }

        let mut capability_offers = Vec::with_capacity(ids.len());
        for (id, offer) in ids.iter().zip(offers) {
            let (Number(id), Number(offer)) = (id, offer) else {
                return Err(Error::invalid_encoding("invalid capability offer fields".into()));
            };
            capability_offers.push(CapabilityOffer { capability: CapabilityID(positive(*id)?), offer_id: positive(*offer)? });
        }

        let request = Self {
            app_name: (*name).into(),
            arguments,
            source_offer: positive(*source)?,
            sink_offer: positive(*sink)?,
            cwd_offer: positive(*cwd)?,
            capability_offers,
        };
        request.validate()?;
        Ok(request)
    }
}
pub struct Launcher {
    session: ServiceClient<Socket>,
}
impl Launcher {
    pub fn connect() -> Result<Self, Error> { Ok(Self { session: ServiceClient::connect(LAUNCHER_SERVICE)? }) }
    pub fn metadata(&mut self, app_name: &str) -> Result<AppMetadataResponse, Error> {
        let argument = encode_text(app_name, MAX_APP_NAME)?;
        match self.session.call(HESPER_APP_METADATA_REQUEST, Some(&argument)) {
            Ok(result) => AppMetadataResponse::decode(&result),
            Err(CallError::Remote { code, .. }) => {
                Ok(AppMetadataResponse { status: code.get(), app_id: String::new(), display_name: String::new() })
            },
            Err(e) => Err(e.into()),
        }
    }
    pub fn execute(
        &mut self, app_name: &str, arguments: &[String], source_offer: PortalOfferId, sink_offer: PortalOfferId, cwd_offer: PortalOfferId,
        capability_offers: &[CapabilityOffer],
    ) -> Result<ExecuteResponse, Error> {
        let argument = ExecuteRequest {
            app_name: app_name.into(),
            arguments: arguments.to_vec(),
            source_offer,
            sink_offer,
            cwd_offer,
            capability_offers: capability_offers.to_vec(),
        }
        .encode()?;
        match self.session.call(HESPER_EXECUTE_REQUEST, Some(&argument)) {
            Ok(result) => {
                Ok(ExecuteResponse { status: HESPER_STATUS_OK, process_offer: Some(positive(result.as_u64()?)?), message: String::new() })
            },
            Err(CallError::Remote { code, message }) => Ok(ExecuteResponse { status: code.get(), process_offer: None, message }),
            Err(e) => Err(e.into()),
        }
    }
    pub fn offer(&self, handle: HandleID, max_rights: AccessRights) -> Result<PortalOfferId, Error> {
        offer_handle(self.session.session_handle()?, handle, max_rights)
    }

    pub fn accept(&self, offer_id: PortalOfferId, requested_rights: AccessRights) -> Result<HandleID, Error> {
        accept_handle(self.session.session_handle()?, offer_id, requested_rights)
    }

    pub fn revoke(&self, offer_id: PortalOfferId) -> Result<(), Error> { revoke_offer(self.session.session_handle()?, offer_id) }

    pub fn launch_with_capabilities(
        &mut self, app_name: &str, arguments: &[String], source: HandleID, sink: HandleID, cwd: HandleID, capabilities: &[CapabilityGrant],
    ) -> Result<Process, Error> {
        let mut pending_offers = Vec::new();

        let response_result = (|| {
            let source_offer = self.offer(source, AccessRights::READ)?;
            pending_offers.push(source_offer);

            let sink_offer = self.offer(sink, AccessRights::WRITE)?;
            pending_offers.push(sink_offer);

            let cwd_offer = self.offer(cwd, AccessRights::TRAVERSE | AccessRights::LIST)?;
            pending_offers.push(cwd_offer);

            if capabilities.len() > MAX_CAPABILITY_OFFERS {
                return Err(Error::invalid_argument("too many capabilities".into()));
            }

            let mut capability_offers = Vec::with_capacity(capabilities.len());

            for grant in capabilities {
                if capability_offers.iter().any(|offer: &CapabilityOffer| offer.capability == grant.capability) {
                    return Err(Error::invalid_argument("duplicate capability".into()));
                }

                let offer_id = self.offer(grant.id, grant.rights)?;

                pending_offers.push(offer_id);

                capability_offers.push(CapabilityOffer { capability: grant.capability, offer_id });
            }

            self.execute(app_name, arguments, source_offer, sink_offer, cwd_offer, &capability_offers)
        })();

        for offer_id in pending_offers {
            let _ = self.revoke(offer_id);
        }

        let response = response_result?;

        if response.status != HESPER_STATUS_OK {
            return Err(match response.status {
                HESPER_STATUS_NOT_FOUND => Error::not_found(response.message),

                HESPER_STATUS_INVALID_REQUEST => Error::invalid_argument(response.message),

                HESPER_STATUS_LAUNCH_FAILED => Error::unknown(response.message),

                _ => Error::unknown("Hesper returned an unknown status".into()),
            });
        }

        let process_offer = response
            .process_offer
            .ok_or_else(|| Error::invalid_argument("successful launch response omitted process capability".into()))?;

        let process_handle = self.accept(process_offer, AccessRights::READ | AccessRights::WRITE)?;

        Ok(Process::from_handle(process_handle))
    }

    pub fn launch(
        &mut self, app_name: &str, arguments: &[String], source: HandleID, sink: HandleID, cwd: HandleID,
    ) -> Result<Process, Error> {
        self.launch_with_capabilities(app_name, arguments, source, sink, cwd, env::capabilities())
    }
}
