extern crate alloc;
use alloc::format;
use alloc::vec::Vec;

pub use vpacket::payload::*;

use crate::Error;
use crate::portal::PortalOfferId;

pub trait PortalPayloadReader {
    fn read_offer_id(&mut self, description: &str) -> Result<PortalOfferId, Error>;
}

impl PortalPayloadReader for PayloadReader<'_> {
    fn read_offer_id(&mut self, description: &str) -> Result<PortalOfferId, Error> {
        let raw = self.read_u64().map_err(Error::from)?;
        if raw == 0 {
            return Err(Error::invalid_argument(format!("{} is missing", description)));
        }
        usize::try_from(raw).map_err(|_| Error::invalid_argument(format!("{} is out of range", description)))
    }
}

pub fn write_offer_id(output: &mut Vec<u8>, offer_id: PortalOfferId, description: &str) -> Result<(), Error> {
    if offer_id == 0 {
        return Err(Error::invalid_argument(format!("{} is missing", description)));
    }
    let raw = u64::try_from(offer_id).map_err(|_| Error::invalid_argument(format!("{} is out of range", description)))?;
    write_u64(output, raw);
    Ok(())
}
