extern crate alloc;

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use vespertine_abi::packet::{
    KIND_TYPE_DESCRIPTION, MAX_SERVICE_PAYLOAD, TYPE_BYTES, TYPE_ENUM, TYPE_FIRST_RECORD, TYPE_LIST, TYPE_STRING, TYPE_U64,
};
use crate::packet::types::enumtype::EnumValue;
use crate::Error;
use crate::io::{
    IoError,
    Write,
};
use crate::packet::types::LeafType;
use crate::packet::types::datetime::DateTimeValue;
use crate::packet::types::filesize::FileSizeValue;
use crate::packet::types::user::UserValue;
use crate::packet::{
    PacketRef,
    RecordDescriptor,
    write_packet,
};
use crate::payload::{
    PayloadReader,
    write_string,
    write_u32,
    write_u64,
};

const MAX_NAME: usize = 128;
const MAX_FIELDS: usize = 64;
const MAX_LIST_ELEMENTS: usize = 4096;
const MAX_LIST_DEPTH: u8 = 16;
pub(crate) const RECORD_LIMIT: usize = MAX_SERVICE_PAYLOAD as usize;
pub const MAX_SCHEMAS: usize = 64;
pub const TEXT: FieldType = FieldType::named(TYPE_STRING);
pub const BYTES: FieldType = FieldType::named(TYPE_BYTES);
pub const NUMBER: FieldType = FieldType::named(TYPE_U64);
pub const ENUM: FieldType = FieldType::named(TYPE_ENUM);
pub const DATETIME: FieldType = FieldType::of::<DateTimeValue>();
pub const FILESIZE: FieldType = FieldType::of::<FileSizeValue>();
pub const USER: FieldType = FieldType::of::<UserValue>();

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FieldType {
    leaf: u32,
    lists: u8,
}

impl FieldType {
    pub const fn named(id: u32) -> Self { Self { leaf: id, lists: 0 } }

    pub const fn list(element: Self) -> Self {
        assert!(element.lists < MAX_LIST_DEPTH);
        Self { leaf: element.leaf, lists: element.lists + 1 }
    }

    pub const fn element(self) -> Option<Self> {
        if self.lists == 0 { None } else { Some(Self { leaf: self.leaf, lists: self.lists - 1 }) }
    }

    pub const fn of<T: LeafType>() -> Self { Self::named(T::ID) }
}

macro_rules! leaf_types {
    ($($variant:ident($value:ty)),+ $(,)?) => {
        pub enum Field<'a> {
            Text(&'a str),
            Bytes(&'a [u8]),
            Number(u64),
            Enum(EnumValue<'a>),
            List(Vec<Field<'a>>),
            $($variant($value),)+
        }

        fn min_len(id: u32) -> Option<usize> {
            match id {
                TYPE_STRING | TYPE_BYTES => Some(4),
                TYPE_U64 | TYPE_ENUM => Some(8),
                $(<$value as LeafType>::ID => Some(<$value as LeafType>::MIN_LEN),)+
                _ => None,
            }
        }

        fn encode_leaf(bytes: &mut Vec<u8>, id: u32, value: &Field<'_>) -> Result<(), Error> {
            match (id, value) {
                $((<$value as LeafType>::ID, Field::$variant(value)) => value.encode_body(bytes),)+
                _ => Err(invalid("field does not match its declared type")),
            }
        }

        fn decode_leaf<'a>(reader: &mut PayloadReader<'a>, id: u32) -> Result<Field<'a>, Error> {
            match id {
                $(<$value as LeafType>::ID => <$value as LeafType>::decode_body(reader).map(Field::$variant),)+
                _ => Err(invalid("unsupported record field type")),
            }
        }

        impl Field<'_> {
            pub(crate) fn format_leaf(&self, out: &mut String) {
                match self {
                    $(Self::$variant(value) => value.format(out),)+
                    Self::Text(_) | Self::Bytes(_) | Self::Number(_) | Self::Enum(_) | Self::List(_) => {
                        unreachable!("format_field handles these")
                    },
                }
            }
        }
    };
}

leaf_types! {
    DateTime(DateTimeValue),
    FileSize(FileSizeValue),
    User(UserValue),
}

fn validate_field_type(ty: FieldType) -> Result<(), Error> {
    if ty.lists > MAX_LIST_DEPTH {
        return Err(invalid("field type exceeds maximum list depth"));
    }
    min_len(ty.leaf).map(|_| ()).ok_or_else(|| invalid("unsupported record field type"))
}

pub(crate) fn write_field_type(bytes: &mut Vec<u8>, ty: FieldType) -> Result<(), Error> {
    validate_field_type(ty)?;
    for _ in 0..ty.lists {
        write_u32(bytes, TYPE_LIST);
    }
    write_u32(bytes, ty.leaf);
    Ok(())
}

pub(crate) fn read_field_type(reader: &mut PayloadReader<'_>) -> Result<FieldType, Error> {
    let mut lists = 0;

    loop {
        let tag = reader.read_u32()?;
        if tag != TYPE_LIST {
            let ty = FieldType { leaf: tag, lists };
            validate_field_type(ty)?;
            return Ok(ty);
        }
        if lists == MAX_LIST_DEPTH {
            return Err(invalid("field type exceeds maximum list depth"));
        }
        lists += 1;
    }
}

fn invalid(message: &str) -> Error { Error::invalid_encoding(message.into()) }

#[derive(Debug)]
pub struct RecordSchema {
    pub id: u32,
    pub name: String,
    pub version: u32,
    pub fields: Vec<(String, FieldType)>,
}

#[derive(Default)]
pub struct SchemaTable(BTreeMap<u32, Arc<RecordSchema>>);

impl SchemaTable {
    pub fn declare(&mut self, payload: &[u8]) -> Result<(), Error> {
        let mut reader = PayloadReader::new(payload);
        let id = reader.read_u32()?;

        if id < TYPE_FIRST_RECORD || self.0.contains_key(&id) || self.0.len() >= MAX_SCHEMAS {
            return Err(invalid("invalid or repeated record type ID"));
        }

        let version = reader.read_u32()?;
        let name = reader.read_string(MAX_NAME, "schema name")?;
        let count = reader.read_u32()? as usize;
        if name.is_empty() || count > MAX_FIELDS {
            return Err(invalid("invalid record description"));
        };

        let mut fields = Vec::with_capacity(count);
        for _ in 0..count {
            let key = reader.read_string(MAX_NAME, "field name")?;
            if key.is_empty() || fields.iter().any(|(previous, _)| previous == &key) {
                return Err(invalid("invalid or duplicate record field name"));
            }
            let ty = read_field_type(&mut reader)?;
            fields.push((key, ty));
        }

        reader.finish()?;
        self.0.insert(id, Arc::new(RecordSchema { id, name, version, fields }));
        Ok(())
    }

    pub fn lookup(&self, value: &[u8]) -> Result<Option<Arc<RecordSchema>>, Error> {
        if value.is_empty() {
            return Ok(None);
        };
        let tag = PayloadReader::new(value).read_u32()?;
        if tag < TYPE_FIRST_RECORD {
            return Ok(None);
        };
        self.0.get(&tag).cloned().map(Some).ok_or_else(|| invalid("undeclared record type"))
    }
}

pub fn encode_description(id: u32, name: &str, version: u32, fields: &[(&str, FieldType)]) -> Result<Vec<u8>, Error> {
    if fields.len() > MAX_FIELDS {
        return Err(invalid("too many fields").into());
    };
    let mut bytes = Vec::new();
    write_u32(&mut bytes, id);
    write_u32(&mut bytes, version);
    write_string(&mut bytes, name, MAX_NAME, "schema name")?;
    write_u32(&mut bytes, fields.len() as u32);

    for &(key, ty) in fields {
        write_string(&mut bytes, key, MAX_NAME, "field name")?;
        write_field_type(&mut bytes, ty)?;
    }
    Ok(bytes)
}

pub fn write_description<W: Write>(sink: &W, id: u32, name: &str, version: u32, fields: &[(&str, FieldType)]) -> Result<(), W::Error>
where
    W::Error: From<Error> + From<IoError>,
{
    let payload = encode_description(id, name, version, fields)?;
    write_packet(sink, PacketRef::new(KIND_TYPE_DESCRIPTION, &payload))
}

fn ensure_room(bytes: &[u8], additional: usize) -> Result<(), Error> {
    if bytes.len().saturating_add(additional) > RECORD_LIMIT {
        return Err(invalid("record too large"));
    }
    Ok(())
}

pub fn encode_record(descriptor: RecordDescriptor, values: &[Field<'_>]) -> Result<Vec<u8>, Error> {
    if descriptor.id < TYPE_FIRST_RECORD {
        return Err(invalid("invalid record type ID"));
    }
    if values.len() != descriptor.fields.len() || values.len() > MAX_FIELDS {
        return Err(invalid("incorrect record field count"));
    }

    let mut bytes = Vec::new();
    write_u32(&mut bytes, descriptor.id);

    for (&(_, ty), value) in descriptor.fields.iter().zip(values) {
        validate_field_type(ty)?;
        encode_field(&mut bytes, ty, value)?;
    }

    Ok(bytes)
}

pub fn encode_field_value(ty: FieldType, field: &Field<'_>) -> Result<Vec<u8>, Error> {
    let mut bytes = Vec::new();
    write_field_type(&mut bytes, ty)?;
    encode_field(&mut bytes, ty, field)?;
    Ok(bytes)
}

pub(crate) fn encode_field(bytes: &mut Vec<u8>, ty: FieldType, value: &Field<'_>) -> Result<(), Error> {
    if let Some(element_type) = ty.element() {
        let Field::List(items) = value else {
            return Err(invalid("expected list field"));
        };
        if items.len() > MAX_LIST_ELEMENTS {
            return Err(invalid("too many list elements"));
        }

        ensure_room(bytes, 4)?;
        write_u32(bytes, items.len() as u32);
        for item in items {
            encode_field(bytes, element_type, item)?;
        }
        return Ok(());
    }

    match (ty.leaf, value) {
        (TYPE_STRING, Field::Text(text)) => {
            ensure_room(bytes, 4)?;
            let available = RECORD_LIMIT - bytes.len() - 4;
            write_string(bytes, text, available, "record string")?;
        },
        (TYPE_BYTES, Field::Bytes(data)) => {
            ensure_room(bytes, 4usize.saturating_add(data.len()))?;
            write_u32(bytes, data.len() as u32);
            bytes.extend_from_slice(data);
        },
        (TYPE_U64, Field::Number(number)) => {
            ensure_room(bytes, 8)?;
            write_u64(bytes, *number);
        },
        (TYPE_ENUM, Field::Enum(value)) => value.encode_body(bytes)?,
        (id, value) => encode_leaf(bytes, id, value)?,
    }
    ensure_room(bytes, 0)
}

pub fn decode_fields<'a>(schema: &RecordSchema, bytes: &'a [u8]) -> Result<Vec<Field<'a>>, Error> {
    decode_record_fields(schema.id, schema.fields.iter().map(|(_, ty)| *ty), bytes)
}

pub(crate) fn decode_record_fields<'a>(
    expected_id: u32,
    types: impl ExactSizeIterator<Item = FieldType>,
    bytes: &'a [u8],
) -> Result<Vec<Field<'a>>, Error> {
    if bytes.len() > RECORD_LIMIT {
        return Err(invalid("record too large"));
    }
    if types.len() > MAX_FIELDS {
        return Err(invalid("too many record fields"));
    }

    let mut reader = PayloadReader::new(bytes);
    let id = reader.read_u32()?;
    if id < TYPE_FIRST_RECORD || id != expected_id {
        return Err(invalid("unexpected record type ID"));
    }

    // every supported field body uses at least four bytes
    let mut remaining_items = (bytes.len() - reader.offset) / 4;
    let mut fields = Vec::with_capacity(types.len());

    for ty in types {
        validate_field_type(ty)?;
        fields.push(decode_field(&mut reader, ty, &mut remaining_items)?);
    }

    reader.finish()?;
    Ok(fields)
}

pub(crate) fn decode_field<'a>(reader: &mut PayloadReader<'a>, ty: FieldType, remaining_items: &mut usize) -> Result<Field<'a>, Error> {
    if let Some(element_type) = ty.element() {
        let count = reader.read_u32()? as usize;
        if count > MAX_LIST_ELEMENTS {
            return Err(invalid("too many list elements"));
        }

        // reject an impossible count before allocating from it
        let min_item_bytes = if element_type.lists == 0 { min_len(element_type.leaf).unwrap_or(4) } else { 4 };
        let available = reader.bytes.len() - reader.offset;
        if count > available / min_item_bytes || count > *remaining_items {
            return Err(invalid("list count exceeds record payload"));
        }
        *remaining_items -= count;

        let mut items = Vec::with_capacity(count);
        for _ in 0..count {
            items.push(decode_field(reader, element_type, remaining_items)?);
        }
        return Ok(Field::List(items));
    }

    match ty.leaf {
        TYPE_STRING => Ok(Field::Text(reader.read_str(RECORD_LIMIT, "record string")?)),
        TYPE_BYTES => {
            let len = reader.read_u32()? as usize;
            Ok(Field::Bytes(reader.take(len)?))
        },
        TYPE_U64 => Ok(Field::Number(reader.read_u64()?)),
        TYPE_ENUM => Ok(Field::Enum(EnumValue::decode_body(reader)?)),
        id => decode_leaf(reader, id),
    }
}

pub(crate) fn decode_field_value(bytes: &[u8]) -> Result<Field<'_>, Error> {
    let mut reader = PayloadReader::new(bytes);
    let ty = read_field_type(&mut reader)?;
    let mut remaining_items = (bytes.len() - reader.offset) / 4;
    let value = decode_field(&mut reader, ty, &mut remaining_items)?;
    reader.finish()?;
    Ok(value)
}
