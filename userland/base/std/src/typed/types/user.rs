pub use vpacket::packet::types::user::*;

use crate::Error;

pub fn named_user_value(id: u32, name: &str, display_name: &str, first_name: &str, last_name: &str) -> Result<UserValue, Error> {
    UserValue::new(id, name, display_name, first_name, last_name).map_err(|error| Error::name_too_long(error.message.into()))
}
