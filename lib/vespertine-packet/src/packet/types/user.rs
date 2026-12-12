use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

use vespertine_abi::packet::TYPE_USER;

use crate::Error;
use crate::packet::format_record_field;
use crate::packet::record::Field;
use crate::payload::{
    PayloadReader,
    write_string,
    write_u16,
    write_u32,
};

pub const USER_NAME_MAX: usize = 64;
pub const USER_DISPLAY_NAME_MAX: usize = 255;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserValue {
    pub id: u16,
    name: String,
    display_name: String,
    first_name: String,
    last_name: String,
}

impl UserValue {
    pub fn name(&self) -> &str { &self.name }
    pub fn display_name(&self) -> &str { &self.display_name }
    pub fn first_name(&self) -> &str { &self.first_name }
    pub fn last_name(&self) -> &str { &self.last_name }

    pub fn new(id: u16, name: &str, display_name: &str, first_name: &str, last_name: &str) -> Result<Self, Error> {
        for (text, limit, field) in [
            (name, USER_NAME_MAX, "user name"),
            (display_name, USER_DISPLAY_NAME_MAX, "display name"),
            (first_name, USER_DISPLAY_NAME_MAX, "first name"),
            (last_name, USER_DISPLAY_NAME_MAX, "last name"),
        ] {
            if text.len() > limit {
                return Err(Error::invalid_argument(format!("{field} is too long")));
            }
        }

        Ok(Self { id, name: name.into(), display_name: display_name.into(), first_name: first_name.into(), last_name: last_name.into() })
    }
}

pub fn user_value(id: u16) -> UserValue {
    UserValue { id, name: String::new(), display_name: String::new(), first_name: String::new(), last_name: String::new() }
}

pub fn encode_user_value(value: &UserValue) -> Result<Vec<u8>, Error> {
    let mut bytes = Vec::new();
    write_u32(&mut bytes, TYPE_USER);
    encode_user_body(&mut bytes, value)?;
    Ok(bytes)
}

pub fn decode_user_value(bytes: &[u8]) -> Result<UserValue, Error> {
    let mut reader = PayloadReader::new(bytes);
    if reader.read_u32()? != TYPE_USER {
        return Err(Error::invalid_encoding("expected user value".into()));
    }

    let value = decode_user_body(&mut reader)?;
    reader.finish()?;
    Ok(value)
}

pub(crate) fn user_body_len(value: &UserValue) -> usize {
    20 + value.name.len() + value.display_name.len() + value.first_name.len() + value.last_name.len()
}

pub(crate) fn encode_user_body(bytes: &mut Vec<u8>, value: &UserValue) -> Result<(), Error> {
    write_u16(bytes, value.id);
    write_string(bytes, value.name(), USER_NAME_MAX, "user name")?;
    write_string(bytes, value.display_name(), USER_DISPLAY_NAME_MAX, "display name")?;
    write_string(bytes, value.first_name(), USER_DISPLAY_NAME_MAX, "first name")?;
    write_string(bytes, value.last_name(), USER_DISPLAY_NAME_MAX, "last name")
}

pub(crate) fn decode_user_body(reader: &mut PayloadReader<'_>) -> Result<UserValue, Error> {
    Ok(UserValue {
        id: reader.read_u16()?,
        name: reader.read_string(USER_NAME_MAX, "user name")?,
        display_name: reader.read_string(USER_DISPLAY_NAME_MAX, "display name")?,
        first_name: reader.read_string(USER_DISPLAY_NAME_MAX, "first name")?,
        last_name: reader.read_string(USER_DISPLAY_NAME_MAX, "last name")?,
    })
}

#[derive(Debug, Clone, Copy, Default)]
pub enum UserDisplayStyle {
    #[default]
    DisplayName,
    Username,
}

pub struct UserDisplay<'a> {
    value: &'a UserValue,
    style: UserDisplayStyle,
}

pub fn user_display(value: &UserValue) -> UserDisplay<'_> { UserDisplay { value, style: UserDisplayStyle::default() } }

impl UserDisplay<'_> {
    pub fn style(mut self, style: UserDisplayStyle) -> Self {
        self.style = style;
        self
    }
}

impl fmt::Display for UserDisplay<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = match self.style {
            UserDisplayStyle::DisplayName => self.value.display_name(),
            UserDisplayStyle::Username => self.value.name(),
        };
        if text.is_empty() { write!(f, "{}", self.value.id) } else { f.write_str(text) }
    }
}

pub fn format_user(user: &UserValue) -> String {
    let mut display = String::new();
    format_record_field(&mut display, "uid", &Field::Number(u64::from(user.id)));

    for (name, value) in [
        ("username", user.name()),
        ("display_name", user.display_name()),
        ("first_name", user.first_name()),
        ("last_name", user.last_name()),
    ] {
        if !value.is_empty() {
            format_record_field(&mut display, name, &Field::Text(value));
        }
    }

    display
}
