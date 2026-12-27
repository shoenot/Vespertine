use alloc::string::String;
use alloc::vec::Vec;

use vespertine_abi::packet::TYPE_FIRST_RECORD;
use vespertine_abi::{
    AccessRights,
    CapabilityID,
    EXEC_PATH_MAX,
    ProcSignalSet,
    STARTUP_MAX,
};

use crate::Error;
use crate::packet::RecordDescriptor;
use crate::packet::record::Field::*;
use crate::packet::record::{
    BYTES,
    FieldType,
    NUMBER,
    TEXT,
    encode_record,
};

type PortalOfferId = usize;
pub const NULL_SOURCE: u8 = 1;
pub const NULL_SINK: u8 = 2;
pub const NULL_REPORT: u8 = 4;
pub const MAX_CAPABILITY_OFFERS: usize = 288;
pub const MAX_APP_NAME: usize = 256;
pub const MAX_ARGUMENTS: usize = 4096;
const MAX_ARGUMENT_LENGTH: usize = 4096;
pub const MAX_DESIGNATED: usize = 32;
const MAX_DESIGNATED_PATH: usize = 4096;
const DESIGNATED_CREATABLE: u64 = 1 << 0;
const DESIGNATED_EXPLICIT: u64 = 1 << 1;

#[derive(Debug)]
pub struct ExecuteRequest {
    pub app_name: String,
    pub entrypoint: Option<String>,
    pub arguments: Vec<String>,

    pub null_channels: u8,
    pub source_offer: PortalOfferId,
    pub sink_offer: PortalOfferId,
    pub executable_offer: Option<PortalOfferId>,
    pub report_offer: Option<PortalOfferId>,

    pub root: PlaceOffer,
    pub cwd: PlaceOffer,
    pub designated: Vec<DesignatedOffer>,

    pub capability_offers: Vec<CapabilityOffer>,
    pub task_group_offer: Option<PortalOfferId>,

    pub invocation_name: Option<String>,
    /// where a spawned executable was found, canonical in the caller's root
    pub exec_path: Option<String>,
    pub adapter_data: Vec<u8>,
    pub startup: Vec<u8>,
    pub bundle_only: bool,
    pub runtime: String,
    pub caught: ProcSignalSet,
}

#[derive(Debug)]
pub struct ExecuteResponse {
    pub status: u32,
    pub process_offer: Option<PortalOfferId>,
    pub message: String,
}

#[derive(Debug, Clone)]
pub struct CapabilityOffer {
    pub capability: CapabilityID,
    pub offer_id: PortalOfferId,
    pub below: AccessRights,
    pub rights: AccessRights,
}

#[derive(Debug, Clone)]
pub struct DesignatedOffer {
    pub path: String,
    pub place: PlaceOffer,
    pub creatable: bool,
    pub explicit: bool,
}

pub const EXECUTE_RECORD: RecordDescriptor = RecordDescriptor {
    id: TYPE_FIRST_RECORD,
    name: "vespertine.launcher.Execute",
    version: 2,
    fields: &[
        ("app_name", TEXT),
        ("arguments", FieldType::list(TEXT)),
        ("source_offer", NUMBER),
        ("sink_offer", NUMBER),
        ("executable_offer", NUMBER),
        ("report_offer", NUMBER),
        ("root_offer", NUMBER),
        ("root_rights", NUMBER),
        ("root_below", NUMBER),
        ("cwd_offer", NUMBER),
        ("cwd_rights", NUMBER),
        ("cwd_below", NUMBER),
        ("designated_paths", FieldType::list(TEXT)),
        ("designated_offers", FieldType::list(NUMBER)),
        ("designated_rights", FieldType::list(NUMBER)),
        ("designated_below", FieldType::list(NUMBER)),
        ("designated_flags", FieldType::list(NUMBER)),
        ("capabilities", FieldType::list(NUMBER)),
        ("offers", FieldType::list(NUMBER)),
        ("task_group_offer", NUMBER),
        ("capability_rights", FieldType::list(NUMBER)),
        ("invocation_name", FieldType::list(TEXT)),
        ("adapter_data", BYTES),
        ("startup", BYTES),
        ("bundle_only", NUMBER),
        ("runtime", TEXT),
        ("caught", NUMBER),
        ("entrypoint", FieldType::list(TEXT)),
        ("capability_below", FieldType::list(NUMBER)),
        ("null_channels", NUMBER),
        ("exec_path", FieldType::list(TEXT)),
    ],
};

fn optional(value: u64) -> Result<Option<usize>, Error> { if value == 0 { Ok(None) } else { positive(value).map(Some) } }

pub fn positive(value: u64) -> Result<usize, Error> {
    usize::try_from(value).ok().filter(|&n| n != 0).ok_or_else(|| Error::invalid_argument("invalid capability or offer ID".into()))
}

impl ExecuteRequest {
    pub fn validate(&self) -> Result<(), Error> {
        let invalid = || Error::invalid_argument("invalid launch options".into());
        if self.null_channels & !(NULL_SOURCE | NULL_SINK | NULL_REPORT) != 0 ||
            (self.null_channels & NULL_SOURCE != 0 && self.source_offer != 0) ||
            (self.null_channels & NULL_SINK != 0 && self.sink_offer != 0) ||
            (self.null_channels & NULL_REPORT != 0 && self.report_offer.is_some())
        {
            return Err(invalid());
        }
        if self.adapter_data.len() > 4096 || self.startup.len() > STARTUP_MAX || (self.bundle_only && self.executable_offer.is_none()) {
            return Err(invalid());
        }
        if let Some(entry) = &self.entrypoint {
            if self.executable_offer.is_some() || entry.is_empty() || entry.len() > MAX_APP_NAME || entry.contains('\0') {
                return Err(invalid());
            }
        }
        if let Some(name) = &self.invocation_name {
            if name.len() > MAX_ARGUMENT_LENGTH || name.contains('\0') {
                return Err(invalid());
            }
        }
        if let Some(path) = &self.exec_path {
            if self.executable_offer.is_none() || !path.starts_with('/') || path.len() > EXEC_PATH_MAX || path.contains('\0') {
                return Err(invalid());
            }
        }
        if self.arguments.iter().any(|arg| arg.contains('\0')) {
            return Err(invalid());
        }
        if self.app_name.is_empty() ||
            self.app_name.contains('\0') ||
            self.app_name.len() > MAX_APP_NAME ||
            self.arguments.len() > MAX_ARGUMENTS ||
            self.arguments.iter().any(|arg| arg.len() > MAX_ARGUMENT_LENGTH) ||
            self.capability_offers.len() > MAX_CAPABILITY_OFFERS
        {
            return Err(Error::invalid_argument("launch request exceeds service limits".into()));
        }
        if self.designated.len() > MAX_DESIGNATED || self.designated.iter().any(|d| d.path.len() > MAX_DESIGNATED_PATH) {
            return Err(Error::invalid_argument("too many or too long designated paths".into()));
        }
        if self.executable_offer == Some(0) || self.report_offer == Some(0) || self.task_group_offer == Some(0) {
            return Err(Error::invalid_argument("invalid optional offer".into()));
        }
        for designated in &self.designated {
            positive(designated.place.offer as u64)?;
        }
        for offer in [self.root.offer, self.cwd.offer] {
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
        let designated_paths = self.designated.iter().map(|d| Text(d.path.as_str())).collect();
        let designated_offers = self.designated.iter().map(|d| Number(d.place.offer as u64)).collect();
        let designated_rights = self.designated.iter().map(|d| Number(d.place.rights.bits() as u64)).collect();
        let designated_below = self.designated.iter().map(|d| Number(d.place.below.bits() as u64)).collect();
        let designated_flags = self
            .designated
            .iter()
            .map(|d| Number(if d.creatable { DESIGNATED_CREATABLE } else { 0 } | if d.explicit { DESIGNATED_EXPLICIT } else { 0 }))
            .collect();

        let (ids, offers) =
            self.capability_offers.iter().map(|entry| (Number(entry.capability.0 as u64), Number(entry.offer_id as u64))).unzip();

        Ok(encode_record(
            EXECUTE_RECORD,
            &[
                Text(&self.app_name),
                List(arguments),
                Number(self.source_offer as u64),
                Number(self.sink_offer as u64),
                Number(self.executable_offer.unwrap_or(0) as u64),
                Number(self.report_offer.unwrap_or(0) as u64),
                Number(self.root.offer as u64),
                Number(self.root.rights.bits() as u64),
                Number(self.root.below.bits() as u64),
                Number(self.cwd.offer as u64),
                Number(self.cwd.rights.bits() as u64),
                Number(self.cwd.below.bits() as u64),
                List(designated_paths),
                List(designated_offers),
                List(designated_rights),
                List(designated_below),
                List(designated_flags),
                List(ids),
                List(offers),
                Number(self.task_group_offer.unwrap_or(0) as u64),
                List(self.capability_offers.iter().map(|item| Number(item.rights.bits() as u64)).collect()),
                List(self.invocation_name.iter().map(|s| Text(s)).collect()),
                Bytes(&self.adapter_data),
                Bytes(&self.startup),
                Number(self.bundle_only as u64),
                Text(&self.runtime),
                Number(self.caught.bits()),
                List(self.entrypoint.iter().map(|s| Text(s)).collect()),
                List(self.capability_offers.iter().map(|item| Number(item.below.bits() as u64)).collect()),
                Number(self.null_channels.into()),
                List(self.exec_path.iter().map(|s| Text(s)).collect()),
            ],
        )?)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        let fields = EXECUTE_RECORD.decode_argument(bytes)?;
        let [
            Text(name),
            List(args),
            Number(source),
            Number(sink),
            Number(executable),
            Number(report),
            Number(root_offer),
            Number(root_rights),
            Number(root_below),
            Number(cwd_offer),
            Number(cwd_rights),
            Number(cwd_below),
            List(designated_paths),
            List(designated_offers),
            List(designated_rights),
            List(designated_below),
            List(designated_flags),
            List(ids),
            List(offers),
            Number(task_group),
            List(masks),
            List(invocation),
            Bytes(adapter_data),
            Bytes(startup),
            Number(bundle_only),
            Text(runtime),
            Number(caught),
            List(entries),
            List(below),
            Number(null_channels),
            List(exec_paths),
        ] = fields.as_slice()
        else {
            return Err(Error::invalid_encoding("invalid execute fields".into()));
        };

        let bad = || Error::invalid_encoding("invalid Execute fields".into());

        if *caught & !ProcSignalSet::ALL.bits() != 0 ||
            *bundle_only > 1 ||
            masks.len() != ids.len() ||
            below.len() != ids.len() ||
            adapter_data.len() > 4096 ||
            startup.len() > STARTUP_MAX
        {
            return Err(bad());
        }

        let invocation_name = match invocation.as_slice() {
            [] => None,
            [Text(name)] => Some(String::from(*name)),
            _ => return Err(bad()),
        };

        let entrypoint = match entries.as_slice() {
            [] => None,
            [Text(name)] => Some(String::from(*name)),
            _ => return Err(bad()),
        };

        let exec_path = match exec_paths.as_slice() {
            [] => None,
            [Text(path)] => Some(String::from(*path)),
            _ => return Err(bad()),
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
        for (((id, offer), mask), descendants) in ids.iter().zip(offers).zip(masks).zip(below) {
            let Number(descendants) = descendants else { return Err(bad()) };
            let Number(mask) = mask else { return Err(bad()) };
            let (Number(id), Number(offer)) = (id, offer) else {
                return Err(Error::invalid_encoding("invalid capability offer fields".into()));
            };
            capability_offers.push(CapabilityOffer {
                capability: CapabilityID(positive(*id)?),
                offer_id: positive(*offer)?,
                rights: decode_rights(*mask)?,
                below: decode_rights(*descendants)?,
            });
        }

        let count = designated_paths.len();
        if count > MAX_DESIGNATED ||
            [designated_offers.len(), designated_rights.len(), designated_below.len(), designated_flags.len()]
                .iter()
                .any(|&len| len != count)
        {
            return Err(Error::invalid_argument("invalid designated path lists".into()));
        }
        let mut designated = Vec::with_capacity(count);
        for index in 0..count {
            let (Text(path), Number(offer), Number(rights), Number(below)) =
                (&designated_paths[index], &designated_offers[index], &designated_rights[index], &designated_below[index])
            else {
                return Err(Error::invalid_encoding("invalid designated path fields".into()));
            };
            let Number(flags) = designated_flags[index] else {
                return Err(Error::invalid_encoding("invalid designated flags".into()));
            };
            if flags & !(DESIGNATED_CREATABLE | DESIGNATED_EXPLICIT) != 0 {
                return Err(Error::invalid_encoding("unknown designated flags".into()));
            }
            designated.push(DesignatedOffer {
                path: (*path).into(),
                place: PlaceOffer { offer: positive(*offer)?, rights: decode_rights(*rights)?, below: decode_rights(*below)? },
                creatable: flags & DESIGNATED_CREATABLE != 0,
                explicit: flags & DESIGNATED_EXPLICIT != 0,
            });
        }

        let request = Self {
            app_name: (*name).into(),
            entrypoint,
            arguments,
            null_channels: u8::try_from(*null_channels).map_err(|_| bad())?,
            source_offer: *source as usize,
            sink_offer: *sink as usize,
            executable_offer: optional(*executable)?,
            report_offer: optional(*report)?,
            root: PlaceOffer { offer: positive(*root_offer)?, rights: decode_rights(*root_rights)?, below: decode_rights(*root_below)? },
            cwd: PlaceOffer { offer: positive(*cwd_offer)?, rights: decode_rights(*cwd_rights)?, below: decode_rights(*cwd_below)? },
            designated,
            capability_offers,
            task_group_offer: optional(*task_group)?,
            invocation_name,
            exec_path,
            adapter_data: adapter_data.to_vec(),
            startup: startup.to_vec(),
            bundle_only: *bundle_only == 1,
            runtime: (*runtime).into(),
            caught: ProcSignalSet::from_bits_truncate(*caught),
        };
        request.validate()?;
        Ok(request)
    }
}

#[derive(Debug, Clone, Copy)]
pub struct PlaceOffer {
    pub offer: PortalOfferId,
    pub rights: AccessRights,
    pub below: AccessRights,
}

fn decode_rights(value: u64) -> Result<AccessRights, Error> {
    u8::try_from(value).map(AccessRights::from).map_err(|_| Error::invalid_encoding("invalid rights".into()))
}
