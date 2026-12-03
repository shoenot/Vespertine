use alloc::{format, string::String};
use core::fmt;
use vespertine_common::datetime::{DateTime, datetime_to_epoch, epoch_to_datetime};
use vespertine_abi::packet::TYPE_DATETIME;

use crate::{Error, payload::PayloadReader};

pub const DATETIME_HAS_OFFSET: u32 = 1 << 0;
pub const DATETIME_EMPTY: u32 = 1 << 3;

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DateValue {
    pub year: i32,
    pub month: u8,
    pub day: u8,
    pub calendar: u16,
    pub flags: u32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TimeValue {
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
    pub reserved: u8,
    pub nanos: u32,
    pub offset_minutes: i32,
    pub flags: u32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DateTimeValue {
    pub unix_seconds: i64,
    pub nanos: u32,
    pub offset_minutes: i32,
    pub flags: u32,
    pub calendar: u16,
    pub reserved: u16,
}

pub fn encode_datetime_value(value: DateTimeValue) -> [u8; 28] {
    let mut bytes = [0; 28];

    bytes[0..4].copy_from_slice(&TYPE_DATETIME.to_le_bytes());
    bytes[4..].copy_from_slice(&encode_body(value));
    bytes
}

fn encode_body(value: DateTimeValue) -> [u8; 24] {
    let mut bytes = [0; 24];
    bytes[..8].copy_from_slice(&value.unix_seconds.to_le_bytes());
    bytes[8..12].copy_from_slice(&value.nanos.to_le_bytes());
    bytes[12..16].copy_from_slice(&value.offset_minutes.to_le_bytes());
    bytes[16..20].copy_from_slice(&value.flags.to_le_bytes());
    bytes[20..22].copy_from_slice(&value.calendar.to_le_bytes());
    bytes
}

pub(crate) fn encode_datetime_body(value: DateTimeValue) -> Result<[u8; 24], Error> {
    validate(value)?;
    Ok(encode_body(value))
}

pub fn decode_datetime_value(bytes: &[u8]) -> Result<DateTimeValue, Error> {
    let mut reader = PayloadReader::new(bytes);
    let type_id = reader.read_u32()?;
    if type_id != TYPE_DATETIME {
        return Err(Error::invalid_encoding(format!("expected datetime value, got type {type_id}")));
    }

    let value = decode_datetime_body(&mut reader)?;
    reader.finish()?;
    Ok(value)
}

pub(crate) fn decode_datetime_body(reader: &mut PayloadReader<'_>) -> Result<DateTimeValue, Error> {
    let value = DateTimeValue {
        unix_seconds: reader.read_u64()? as i64,
        nanos: reader.read_u32()?,
        offset_minutes: reader.read_u32()? as i32,
        flags: reader.read_u32()?,
        calendar: reader.read_u16()?,
        reserved: reader.read_u16()?,
    };

    validate(value)?;
    Ok(value)
}

fn validate(value: DateTimeValue) -> Result<(), Error> {
    if value.nanos >= 1_000_000_000 {
        return Err(Error::invalid_encoding("invalid datetime nanoseconds".into()));
    }
    if value.reserved != 0 {
        return Err(Error::invalid_encoding("nonzero reserved datetime field".into()));
    }

    Ok(())
}

impl DateTimeValue {
    pub const EMPTY: Self = Self {
        unix_seconds: 0,
        nanos: 0,
        offset_minutes: 0,
        flags: DATETIME_EMPTY,
        calendar: 0,
        reserved: 0,
    };

    pub fn from_utc(unix_seconds: i64, nanos: u32) -> Result<Self, Error> {
        let value = Self { unix_seconds, nanos, flags: DATETIME_HAS_OFFSET, ..Self::EMPTY };
        validate(value).map_err(|error| Error::invalid_argument(error.message))?;
        Ok(value)
    }

    pub fn from_date_and_time(date: DateValue, time: TimeValue) -> Result<Self, Error> {
        if !(-1439..=1439).contains(&time.offset_minutes) {
            return Err(Error::invalid_argument("invalid UTC offset".into()));
        }

        let local = datetime_to_epoch(DateTime {
            year: date.year,
            month: u32::from(date.month),
            day: u32::from(date.day),
            hour: u32::from(time.hour),
            minute: u32::from(time.minute),
            second: u32::from(time.second),
        });
        let mut value = Self::from_utc(local - i64::from(time.offset_minutes) * 60, time.nanos)?;
        value.offset_minutes = time.offset_minutes;
        value.calendar = date.calendar;
        Ok(value)
    }

    pub fn from_iso_string(iso: &str) -> Option<Self> {
        let bytes = iso.as_bytes();
        if bytes.len() < 19 {
            return None;
        } // YYYY-MM-DDTHH:MM:SS at minimum

        // date
        if bytes[4] != b'-' || bytes[7] != b'-' || (bytes[10] != b'T' && bytes[10] != b' ') {
            return None;
        }

        let year = parse_digits(&bytes[0..4])? as i32;
        let month = parse_digits(&bytes[5..7])? as u8;
        let day = parse_digits(&bytes[8..10])? as u8;

        if bytes[13] != b':' || bytes[16] != b':' {
            return None;
        }

        // time
        let hour = parse_digits(&bytes[11..13])? as u8;
        let minute = parse_digits(&bytes[14..16])? as u8;
        let second = parse_digits(&bytes[17..19])? as u8;

        // validate
        if month < 1 || month > 12 || day < 1 || day > 31 || hour > 23 || minute > 59 || second > 60 {
            return None;
        }

        // optional fractional seconds
        let mut cursor = 19;
        let mut nanos = 0u32;

        if cursor < bytes.len() && bytes[cursor] == b'.' {
            cursor += 1;
            let start = cursor;
            while cursor < bytes.len() && bytes[cursor].is_ascii_digit() {
                cursor += 1;
            }
            let digit_count = cursor - start;
            if digit_count == 0 {
                return None;
            }

            let kept_digits = digit_count.min(9);
            let fraction = parse_digits(&bytes[start..start + kept_digits])?;
            nanos = fraction * 10u32.pow((9 - kept_digits) as u32);
        }

        // tz offset
        if cursor >= bytes.len() {
            return None;
        } // no tz indicator

        let offset_minutes = match bytes[cursor] {
            b'Z' | b'z' => {
                if cursor + 1 != bytes.len() {
                    return None;
                } // Z but its not the last letter
                0
            },
            sign @ (b'+' | b'-') => {
                let tz_bytes = &bytes[cursor + 1..];
                if tz_bytes.len() != 5 || tz_bytes[2] != b':' {
                    return None;
                }

                let tz_hour = parse_digits(&tz_bytes[0..2])? as i32;
                let tz_min = parse_digits(&tz_bytes[3..5])? as i32;
                if tz_hour > 23 || tz_min > 59 {
                    return None;
                }

                let total_minutes = tz_hour * 60 + tz_min;
                if sign == b'-' { -total_minutes } else { total_minutes }
            },
            _ => return None, // invalid timezone symbol
        };

        let date = DateValue { year, month, day, calendar: 0, flags: 0 };
        let time = TimeValue { hour, minute, second, nanos, offset_minutes, reserved: 0, flags: DATETIME_HAS_OFFSET };

        Self::from_date_and_time(date, time).ok()
    }

    pub fn as_iso_string(self) -> String {
        format_datetime(
            Self { flags: self.flags | DATETIME_HAS_OFFSET, ..self },
            DateTimeDisplayOptions { style: DateTimeStyle::Iso, show_tz: true, show_subsec: true },
        )
    }
}

fn parse_digits(bytes: &[u8]) -> Option<u32> {
    let mut val = 0u32;
    for &b in bytes {
        if !b.is_ascii_digit() {
            return None;
        }
        val = val.checked_mul(10)?.checked_add((b - b'0') as u32)?;
    }
    Some(val)
}

#[derive(Debug, Clone, Copy, Default)]
pub enum DateTimeStyle {
    #[default]
    Standard,
    StandardUS,
    Unix,
    Date,
    Time,
    Iso,
}

#[derive(Debug, Clone, Copy)]
pub struct DateTimeDisplayOptions {
    pub style: DateTimeStyle,
    pub show_tz: bool,
    pub show_subsec: bool,
}

impl Default for DateTimeDisplayOptions {
    fn default() -> Self {
        Self { style: DateTimeStyle::Standard, show_tz: true, show_subsec: false }
    }
}

pub struct DateTimeDisplay {
    value: DateTimeValue,
    options: DateTimeDisplayOptions,
}

impl DateTimeDisplay {
    pub fn new(value: DateTimeValue) -> Self { Self { value, options: DateTimeDisplayOptions::default() } }

    pub fn style(mut self, style: DateTimeStyle) -> Self {
        self.options.style = style;
        self
    }

    pub fn show_tz(mut self, show: bool) -> Self {
        self.options.show_tz = show;
        self
    }

    pub fn show_subsec(mut self, show: bool) -> Self {
        self.options.show_subsec = show;
        self
    }
}

impl fmt::Display for DateTimeDisplay {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&format_datetime(self.value, self.options))
    }
}

pub fn datetime_display(value: DateTimeValue) -> DateTimeDisplay { DateTimeDisplay::new(value) }

pub fn format_datetime(value: DateTimeValue, options: DateTimeDisplayOptions) -> String {
    if matches!(options.style, DateTimeStyle::Unix) {
        return format!("{}", value.unix_seconds);
    }

    let offset = value.offset_minutes;
    let range = -62_135_596_800..=253_402_300_799;
    let local = value.unix_seconds.checked_add(i64::from(offset) * 60);
    let Some(local) = local.filter(|local| {
        (-1439..=1439).contains(&offset) && range.contains(&value.unix_seconds) && range.contains(local)
    }) else {
        return format!("Unix {} s + {} ns (offset {} min)", value.unix_seconds, value.nanos, offset);
    };

    let dt = epoch_to_datetime(local);
    match options.style {
        DateTimeStyle::Standard => format!("{:02}/{:02}/{:04}, {:02}:{:02}", dt.day, dt.month, dt.year, dt.hour, dt.minute),
        DateTimeStyle::StandardUS => format!("{:02}/{:02}/{:04}, {:02}:{:02}", dt.month, dt.day, dt.year, dt.hour, dt.minute),
        DateTimeStyle::Unix => unreachable!(),
        DateTimeStyle::Date => format!("{:04}-{:02}-{:02}", dt.year, dt.month, dt.day),
        DateTimeStyle::Time => format_time(&dt, value.nanos, options.show_subsec),
        DateTimeStyle::Iso => {
            let tz = if options.show_tz && value.flags & DATETIME_HAS_OFFSET != 0 {
                format_tz(offset)
            } else {
                String::new()
            };
            format!("{:04}-{:02}-{:02}T{}{}", dt.year, dt.month, dt.day, format_time(&dt, value.nanos, options.show_subsec), tz)
        },
    }
}

fn format_time(dt: &DateTime, nanos: u32, show_subsec: bool) -> String {
    if show_subsec && nanos != 0 {
        format!("{:02}:{:02}:{:02}.{:09}", dt.hour, dt.minute, dt.second, nanos)
    } else {
        format!("{:02}:{:02}:{:02}", dt.hour, dt.minute, dt.second)
    }
}

fn format_tz(offset: i32) -> String {
    if offset == 0 {
        return String::from("Z");
    }

    let sign = if offset < 0 { '-' } else { '+' };
    let abs = offset.abs();
    format!("{}{:02}:{:02}", sign, abs / 60, abs % 60)
}
