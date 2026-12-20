extern crate alloc;
use alloc::string::String;
use alloc::format;

static SUFFIXES: [&str; 6] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];

pub fn scaled_filesize(bytes: u128, base: u128, precision: usize) -> String {
    let mut unit = 0usize;
    let mut scale = 1u128;
    let units = SUFFIXES;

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
