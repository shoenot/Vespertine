use alloc::format;
use alloc::vec::Vec;

use crate::Error;
use crate::payload::{
    PayloadReader,
    write_string,
};

const MAX_ENUM_NAME: usize = 128;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EnumValue<'a> {
    pub ty: &'a str,
    pub variant: &'a str,
}

impl<'a> EnumValue<'a> {
    pub(crate) fn encode_body(self, out: &mut Vec<u8>) -> Result<(), Error> {
        write_string(out, self.ty, MAX_ENUM_NAME, "enum type name")?;
        write_string(out, self.variant, MAX_ENUM_NAME, "enum variant name")
    }

    pub(crate) fn decode_body(reader: &mut PayloadReader<'a>) -> Result<Self, Error> {
        Ok(Self {
            ty: reader.read_str(MAX_ENUM_NAME, "enum type name")?,
            variant: reader.read_str(MAX_ENUM_NAME, "enum variant name")?,
        })
    }
}

pub fn unexpected_enum(expected: &str) -> Error { Error::invalid_encoding(format!("expected a {expected} value")) }

#[macro_export]
macro_rules! packet_enum {
    ($vis:vis enum $name:ident: $ty:literal { $($variant:ident = $text:literal),+ $(,)? }) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        $vis enum $name { $($variant),+ }

        impl $name {
            pub const TYPE_NAME: &'static str = $ty;

            pub const fn as_str(self) -> &'static str {
                match self { $(Self::$variant => $text),+ }
            }

            pub const fn field(self) -> $crate::packet::record::Field<'static> {
                $crate::packet::record::Field::Enum($crate::packet::types::enumtype::EnumValue {
                    ty: Self::TYPE_NAME,
                    variant: self.as_str(),
                })
            }

            pub fn from_field(field: &$crate::packet::record::Field<'_>) -> Result<Self, $crate::Error> {
                match field {
                    $crate::packet::record::Field::Enum(value) if value.ty == Self::TYPE_NAME => match value.variant {
                        $($text => Ok(Self::$variant),)+
                        _ => Err($crate::packet::types::enumtype::unexpected_enum(Self::TYPE_NAME)),
                    },
                    _ => Err($crate::packet::types::enumtype::unexpected_enum(Self::TYPE_NAME)),
                }
            }
        }
    };
}
