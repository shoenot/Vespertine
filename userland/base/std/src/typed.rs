use std::time::{
    SystemTime,
    UNIX_EPOCH,
};

pub use vpacket::packet::types::datetime::*;
pub use vpacket::packet::types::filesize::*;
pub use vpacket::packet::types::user::*;

use crate::Error;

/// `time` as a UTC packet value
pub fn datetime_value(time: SystemTime) -> Result<DateTimeValue, Error> {
    let invalid = || Error::invalid_argument("time is out of range".into());
    let since_epoch = time.duration_since(UNIX_EPOCH).map_err(|_| invalid())?;
    let seconds = i64::try_from(since_epoch.as_secs()).map_err(|_| invalid())?;
    Ok(DateTimeValue::from_utc(seconds, since_epoch.subsec_nanos())?)
}

pub fn named_user_value(id: u16, name: &str, display_name: &str, first_name: &str, last_name: &str) -> Result<UserValue, Error> {
    UserValue::new(id, name, display_name, first_name, last_name).map_err(|error| Error::name_too_long(error.message.into()))
}
