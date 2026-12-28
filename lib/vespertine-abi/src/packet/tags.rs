/// PACKET KINDS
pub const KIND_VALUE: u16 = 1;
pub const KIND_REQUEST: u16 = 2;
pub const KIND_REPLY: u16 = 3;
pub const KIND_ITEM: u16 = 4;
pub const KIND_TYPE_DESCRIPTION: u16 = 5;
pub const KIND_STREAM_END: u16 = 6;
pub const KIND_LOG: u16 = 7;
pub const KIND_ERROR: u16 = 8;
pub const KIND_BYTES: u16 = 9;

/// PACKET TYPES
pub const TYPE_U64: u32 = 1;
pub const TYPE_STRING: u32 = 2;
pub const TYPE_LIST: u32 = 3;
pub const TYPE_DATETIME: u32 = 4;
pub const TYPE_FILESIZE: u32 = 5;
pub const TYPE_USER: u32 = 6;
/// Length-prefixed binary value, distinct from a raw KIND_BYTES packet.
pub const TYPE_BYTES: u32 = 7;
pub const TYPE_ENUM: u32 = 8;
pub const TYPE_FIRST_RECORD: u32 = 256;
