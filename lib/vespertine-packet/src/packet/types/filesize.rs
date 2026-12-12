use alloc::format;
use alloc::string::String;

use vespertine_abi::packet::TYPE_FILESIZE;

use crate::Error;
use crate::payload::PayloadReader;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileSizeValue {
    pub bytes: i128,
}

pub fn encode_filesize_value(value: FileSizeValue) -> [u8; 20] {
    let mut payload = [0; 20];
    payload[..4].copy_from_slice(&TYPE_FILESIZE.to_le_bytes());
    payload[4..].copy_from_slice(&encode_filesize_body(value));
    payload
}

pub fn decode_filesize_value(bytes: &[u8]) -> Result<FileSizeValue, Error> {
    let mut reader = PayloadReader::new(bytes);
    if reader.read_u32()? != TYPE_FILESIZE {
        return Err(Error::invalid_encoding("expected filesize value".into()));
    }

    let value = decode_filesize_body(&mut reader)?;
    reader.finish()?;
    Ok(value)
}

pub(crate) fn encode_filesize_body(value: FileSizeValue) -> [u8; 16] { value.bytes.to_le_bytes() }

pub(crate) fn decode_filesize_body(reader: &mut PayloadReader<'_>) -> Result<FileSizeValue, Error> {
    let bytes = reader.take(16)?;
    Ok(FileSizeValue { bytes: i128::from_le_bytes(bytes.try_into().unwrap()) })
}

#[derive(Debug, Clone, Copy)]
pub enum FileSizeStyle {
    Bytes,
    Iec,
    Si,
}

#[derive(Debug, Clone, Copy)]
pub struct FileSizeDisplayOptions {
    pub style: FileSizeStyle,
    pub precision: usize,
}

impl Default for FileSizeDisplayOptions {
    fn default() -> Self { Self { style: FileSizeStyle::Iec, precision: 1 } }
}

pub fn format_filesize(value: FileSizeValue, options: FileSizeDisplayOptions) -> String {
    let bytes = value.bytes.unsigned_abs();
    // Keep the scaled remainder within u128 for every supported unit.
    let precision = options.precision.min(18);
    let text = match options.style {
        FileSizeStyle::Bytes => return format!("{} B", value.bytes),
        FileSizeStyle::Iec => format_scaled(bytes, 1024, &["B", "KiB", "MiB", "GiB", "TiB", "PiB"], precision),
        FileSizeStyle::Si => format_scaled(bytes, 1000, &["B", "KB", "MB", "GB", "TB", "PB"], precision),
    };

    if value.bytes < 0 { format!("-{text}") } else { text }
}

fn format_scaled(bytes: u128, base: u128, units: &[&str], precision: usize) -> String {
    let mut unit = 0usize;
    let mut scale = 1u128;

    while unit + 1 < units.len() && bytes >= scale * base {
        scale *= base;
        unit += 1;
    }

    if unit == 0 {
        return format!("{} {}", bytes, units[unit]);
    }

    let whole = bytes / scale;
    let rem = bytes % scale;

    if precision == 0 {
        return format!("{} {}", whole, units[unit]);
    }

    let factor = 10u128.pow(precision as u32);
    let frac = (rem * factor) / scale;

    format!("{}.{:0width$} {}", whole, frac, units[unit], width = precision)
}
