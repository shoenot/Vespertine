//! Interpreter selection and runtime metadata are independent.
use alloc::string::String;
use alloc::vec;

use vstd::prelude::*;

const PT_INTERP: u32 = 3;
const PT_NOTE: u32 = 4;
const PHDR_LEN: usize = 56;
const MAX_PHDRS: usize = 64;
const MAX_INTERPRETER_PATH: usize = 256;

pub fn metadata(image: &File) -> Result<(Option<String>, Option<String>), Error> {
    let mut header = [0u8; 64];
    read_exact(image, &mut header, 0)?;
    if header[..4] != *b"\x7fELF" || header[4] != 2 || header[5] != 1 {
        return Err(Error::new(ErrorKind::NotExecutable, "not a 64-bit little-endian ELF image".into()));
    }

    let phoff = u64_at(&header, 0x20) as usize;
    let (phentsize, phnum) = (u16_at(&header, 0x36) as usize, u16_at(&header, 0x38) as usize);
    if phentsize != PHDR_LEN || phnum > MAX_PHDRS {
        return Err(Error::new(ErrorKind::NotExecutable, "unexpected ELF program header table".into()));
    }

    let mut table = vec![0u8; PHDR_LEN * phnum];
    read_exact(image, &mut table, phoff)?;
    let mut interpreter = None;
    let mut runtime = None;
    for ph in table.chunks_exact(PHDR_LEN) {
        let (offset, len) = (u64_at(ph, 0x08) as usize, u64_at(ph, 0x20) as usize);
        match u32_at(ph, 0) {
            PT_NOTE => {
                if len > 64 * 1024 {
                    return Err(Error::new(ErrorKind::NotExecutable, "oversized ELF note segment".into()));
                }
                let mut bytes = vec![0; len];
                read_exact(image, &mut bytes, offset)?;
                read_notes(&bytes, &mut runtime)?;
                continue;
            },
            PT_INTERP if interpreter.is_none() => {},
            PT_INTERP => return Err(Error::new(ErrorKind::NotExecutable, "multiple interpreters".into())),
            _ => continue,
        }
        if len == 0 || len > MAX_INTERPRETER_PATH {
            return Err(Error::new(ErrorKind::NotExecutable, "invalid ELF interpreter path".into()));
        }
        let mut path = vec![0u8; len];
        read_exact(image, &mut path, offset)?;
        path.truncate(path.iter().position(|&byte| byte == 0).unwrap_or(len));
        interpreter =
            Some(String::from_utf8(path).map_err(|_| Error::new(ErrorKind::NotExecutable, "ELF interpreter path is not UTF-8".into()))?);
    }
    Ok((interpreter, runtime))
}

// ELF64, 4-byte aligned notes. The runtime is a policy key, never a helper path.
fn read_notes(mut bytes: &[u8], runtime: &mut Option<String>) -> Result<(), Error> {
    let invalid = || Error::new(ErrorKind::NotExecutable, "invalid ELF note".into());
    let align = |n: usize| (n + 3) & !3;
    while !bytes.is_empty() {
        if bytes.len() < 12 {
            return Err(invalid());
        }
        let name_len = u32_at(bytes, 0) as usize;
        let size = u32_at(bytes, 4) as usize;
        let kind = u32_at(bytes, 8);
        let start = 12 + align(name_len);
        let name = bytes.get(12..12 + name_len).ok_or_else(invalid)?;
        let desc = bytes.get(start..start + size).ok_or_else(invalid)?;
        bytes = bytes.get(start + align(size)..).ok_or_else(invalid)?;
        if name == b"Vespertine\0" && kind == 1 {
            if runtime.is_some() || size > 64 {
                return Err(invalid());
            }
            *runtime = Some(String::from(core::str::from_utf8(desc).map_err(|_| invalid())?));
        }
    }
    Ok(())
}

fn read_exact(file: &File, buf: &mut [u8], offset: usize) -> Result<(), Error> {
    let mut done = 0;
    while done < buf.len() {
        match file.read_at(
            &mut buf[done..],
            offset.checked_add(done).ok_or_else(|| Error::new(ErrorKind::NotExecutable, "ELF offset overflow".into()))?,
        )? {
            0 => return Err(Error::new(ErrorKind::NotExecutable, "truncated ELF image".into())),
            n => done += n,
        }
    }
    Ok(())
}

fn u16_at(b: &[u8], at: usize) -> u16 { u16::from_le_bytes([b[at], b[at + 1]]) }
fn u32_at(b: &[u8], at: usize) -> u32 { u32::from_le_bytes(b[at..at + 4].try_into().unwrap()) }
fn u64_at(b: &[u8], at: usize) -> u64 { u64::from_le_bytes(b[at..at + 8].try_into().unwrap()) }
