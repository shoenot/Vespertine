use alloc::string::ToString;
use alloc::vec::Vec;

use vespertine_abi::PartitionGuid;
use vespertine_abi::packet::TYPE_FIRST_RECORD;

use crate::Error;
use crate::packet::RecordDescriptor;
use crate::packet::record::{
    Field,
    NUMBER,
    TEXT,
    encode_record,
};

pub const VOLUME_INFO_RECORD: RecordDescriptor = RecordDescriptor {
    id: TYPE_FIRST_RECORD,
    name: "vespertine.storage.VolumeInfo",
    version: 1,
    fields: &[("attachment", NUMBER), ("unique_guid", TEXT), ("type_guid", TEXT), ("start_sector", NUMBER), ("total_sectors", NUMBER)],
};

// Type ID, three u64 fields, and two length-prefixed UUID strings.
pub const VOLUME_INFO_SIZE: usize = 4 + 3 * 8 + 2 * (4 + 36);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct VolumeInfo {
    pub attachment: u64,
    pub unique_guid: PartitionGuid,
    pub type_guid: PartitionGuid,
    pub start_sector: u64,
    pub total_sectors: u64,
}

impl VolumeInfo {
    pub fn encode(&self) -> Result<Vec<u8>, Error> {
        let unique = self.unique_guid.to_string();
        let kind = self.type_guid.to_string();
        encode_record(
            VOLUME_INFO_RECORD,
            &[
                Field::Number(self.attachment),
                Field::Text(&unique),
                Field::Text(&kind),
                Field::Number(self.start_sector),
                Field::Number(self.total_sectors),
            ],
        )
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() != VOLUME_INFO_SIZE {
            return Err(Error::invalid_encoding("invalid VolumeInfo v1 size".into()));
        }
        let fields = VOLUME_INFO_RECORD.decode_argument(bytes)?;
        let [Field::Number(attachment), Field::Text(unique), Field::Text(kind), Field::Number(start_sector), Field::Number(total_sectors)] =
            fields.as_slice()
        else {
            return Err(Error::invalid_encoding("invalid VolumeInfo fields".into()));
        };
        let guid = |s| PartitionGuid::parse_uuid(s).ok_or_else(|| Error::invalid_encoding("invalid GPT partition GUID".into()));
        Ok(Self {
            attachment: *attachment,
            unique_guid: guid(unique)?,
            type_guid: guid(kind)?,
            start_sector: *start_sector,
            total_sectors: *total_sectors,
        })
    }
}
