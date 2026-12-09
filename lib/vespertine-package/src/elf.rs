use alloc::string::String;
use alloc::vec::Vec;

const PT_LOAD: u32 = 1;
const PT_DYNAMIC: u32 = 2;

const DT_NULL: u64 = 0;
const DT_NEEDED: u64 = 1;
const DT_STRTAB: u64 = 5;
const DT_STRSZ: u64 = 10;
const DT_SONAME: u64 = 14;

const TRUNCATED: &str = "ELF image is truncated";

/// the parts of a dynamic section a package database cares about
#[derive(Debug, Clone, Default)]
pub struct Dynamic {
    pub soname: Option<String>,
    pub needed: Vec<String>,
}

fn bytes(image: &[u8], start: u64, len: u64) -> Option<&[u8]> {
    let start = usize::try_from(start).ok()?;
    let end = start.checked_add(usize::try_from(len).ok()?)?;
    image.get(start..end)
}

fn u16_at(b: &[u8], at: usize) -> Option<u16> { Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?)) }
fn u32_at(b: &[u8], at: usize) -> Option<u32> { Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?)) }
fn u64_at(b: &[u8], at: usize) -> Option<u64> { Some(u64::from_le_bytes(b.get(at..at + 8)?.try_into().ok()?)) }

/// Ok(None) if statically linked elf
pub fn dynamic(image: &[u8]) -> Result<Option<Dynamic>, &'static str> {
    if !image.starts_with(b"\x7fELF") {
        return Ok(None);
    }
    if image.get(4) != Some(&2) || image.get(5) != Some(&1) {
        return Err("not a little-endian ELF64 image");
    }

    let phoff = u64_at(image, 32).ok_or(TRUNCATED)?;
    let phentsize = u64::from(u16_at(image, 54).ok_or(TRUNCATED)?);
    let phnum = u64::from(u16_at(image, 56).ok_or(TRUNCATED)?);

    let mut loads = Vec::new();
    let mut table = None;
    for index in 0..phnum {
        let at = phoff.checked_add(index * phentsize).ok_or(TRUNCATED)?;
        let header = bytes(image, at, 56).ok_or(TRUNCATED)?;
        // the header slice is 56 bytes, so these reads can't fail
        let kind = u32_at(header, 0).unwrap();
        let offset = u64_at(header, 8).unwrap();
        let vaddr = u64_at(header, 16).unwrap();
        let filesz = u64_at(header, 32).unwrap();
        match kind {
            PT_LOAD => loads.push((vaddr, offset, filesz)),
            PT_DYNAMIC => table = Some((offset, filesz)),
            _ => {},
        }
    }

    let Some((offset, size)) = table else { return Ok(None) };
    let entries = bytes(image, offset, size).ok_or(TRUNCATED)?;

    let (mut strtab, mut strsz, mut soname, mut needed) = (None, None, None, Vec::new());
    for entry in entries.chunks_exact(16) {
        let (tag, value) = (u64_at(entry, 0).unwrap(), u64_at(entry, 8).unwrap());
        match tag {
            DT_NULL => break,
            DT_NEEDED => needed.push(value),
            DT_STRTAB => strtab = Some(value),
            DT_STRSZ => strsz = Some(value),
            DT_SONAME => soname = Some(value),
            _ => {},
        }
    }

    let strtab = strtab.ok_or("dynamic section has no string table")?;
    let strsz = strsz.ok_or("dynamic section has no string table size")?;
    // DT_STRTAB is an address, so find it through the loaded segment that holds it
    let start = loads
        .iter()
        .find(|&&(vaddr, _, filesz)| strtab >= vaddr && strtab - vaddr < filesz)
        .map(|&(vaddr, offset, _)| strtab - vaddr + offset)
        .ok_or("string table is outside every loaded segment")?;
    let strings = bytes(image, start, strsz).ok_or(TRUNCATED)?;

    let string = |at: u64| -> Result<String, &'static str> {
        let rest = usize::try_from(at).ok().and_then(|at| strings.get(at..)).ok_or("dynamic string is out of range")?;
        let end = rest.iter().position(|&b| b == 0).ok_or("dynamic string is unterminated")?;
        core::str::from_utf8(&rest[..end]).map(String::from).map_err(|_| "dynamic string is not UTF-8")
    };

    Ok(Some(Dynamic {
        soname: soname.map(&string).transpose()?,
        needed: needed.into_iter().map(&string).collect::<Result<_, _>>()?,
    }))
}
