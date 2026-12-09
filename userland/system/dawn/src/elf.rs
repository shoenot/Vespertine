//! just enough ELF to find which interpreter a program asks for
use alloc::string::String;
use alloc::vec;

use vstd::prelude::*;

const PT_INTERP: u32 = 3;
const PHDR_LEN: usize = 56;
const MAX_PHDRS: usize = 64;
const MAX_INTERPRETER_PATH: usize = 256;

/// the program's PT_INTERP path, None for a static image
pub fn interpreter(image: &File) -> Result<Option<String>, Error> {
    let mut header = [0u8; 64];
    read_exact(image, &mut header, 0)?;
    if header[..4] != *b"\x7fELF" || header[4] != 2 || header[5] != 1 {
        return Err(Error::invalid_argument("not a 64-bit little-endian ELF image".into()));
    }

    let phoff = u64_at(&header, 0x20) as usize;
    let (phentsize, phnum) = (u16_at(&header, 0x36) as usize, u16_at(&header, 0x38) as usize);
    if phentsize != PHDR_LEN || phnum > MAX_PHDRS {
        return Err(Error::invalid_argument("unexpected ELF program header table".into()));
    }

    let mut table = vec![0u8; PHDR_LEN * phnum];
    read_exact(image, &mut table, phoff)?;
    for ph in table.chunks_exact(PHDR_LEN) {
        if u32_at(ph, 0) != PT_INTERP {
            continue;
        }
        let (offset, len) = (u64_at(ph, 0x08) as usize, u64_at(ph, 0x20) as usize);
        if len == 0 || len > MAX_INTERPRETER_PATH {
            return Err(Error::invalid_argument("invalid ELF interpreter path".into()));
        }
        let mut path = vec![0u8; len];
        read_exact(image, &mut path, offset)?;
        path.truncate(path.iter().position(|&byte| byte == 0).unwrap_or(len));
        return String::from_utf8(path).map(Some).map_err(|_| Error::invalid_encoding("ELF interpreter path is not UTF-8".into()));
    }
    Ok(None)
}

fn read_exact(file: &File, buf: &mut [u8], offset: usize) -> Result<(), Error> {
    let mut done = 0;
    while done < buf.len() {
        match file.read_at(&mut buf[done..], offset + done)? {
            0 => return Err(Error::invalid_argument("truncated ELF image".into())),
            n => done += n,
        }
    }
    Ok(())
}

fn u16_at(b: &[u8], at: usize) -> u16 { u16::from_le_bytes([b[at], b[at + 1]]) }
fn u32_at(b: &[u8], at: usize) -> u32 { u32::from_le_bytes(b[at..at + 4].try_into().unwrap()) }
fn u64_at(b: &[u8], at: usize) -> u64 { u64::from_le_bytes(b[at..at + 8].try_into().unwrap()) }
