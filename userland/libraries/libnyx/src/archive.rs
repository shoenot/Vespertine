use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::manifest::{
    MANIFEST_PATH,
    Manifest,
    parse_manifest,
    render_manifest,
};
use crate::{
    Error,
    Result,
};

pub const BLOCK: usize = 512;

pub enum EntryData<'a> {
    File(&'a [u8]),
    Dir,
    Link(String),
}

pub struct Entry<'a> {
    pub path: String,           // absolute
    pub data: EntryData<'a>,
}

fn invalid(message: impl Into<String>) -> Error { Error::Invalid(message.into()) }

fn relative(path: &str) -> Result<&str> {
    path.strip_prefix('/').filter(|p| !p.is_empty()).ok_or_else(|| invalid(format!("'{path}' is not absolute")))
}

fn split_path(path: &str) -> Result<(&str, &str)> {
    if path.len() <= 100 {
        return Ok(("", path));
    }
    path.match_indices('/')
        .map(|(at, _)| (&path[..at], &path[at + 1..]))
        .find(|(prefix, name)| prefix.len() <= 155 && name.len() <= 100 && !name.is_empty())
        .ok_or_else(|| invalid(format!("'{path}' is too long for a package archive")))
}

fn octal(field: &mut [u8], mut value: u64) {
    let digits = field.len() - 1;
    for at in (0..digits).rev() {
        field[at] = b'0' + (value & 7) as u8;
        value >>= 3;
    }
    field[digits] = 0;
}

pub struct Writer {
    out: Vec<u8>,
}

impl Writer {
    // manifest first entry
    pub fn new(manifest: &Manifest) -> Result<Self> {
        let mut writer = Self { out: Vec::new() };
        writer.file(MANIFEST_PATH, render_manifest(manifest)?.as_bytes())?;
        Ok(writer)
    }

    pub fn dir(&mut self, path: &str) -> Result<()> { self.header(&format!("{}/", relative(path)?), b'5', 0, "") }

    pub fn file(&mut self, path: &str, data: &[u8]) -> Result<()> {
        self.header(relative(path)?, b'0', data.len() as u64, "")?;
        self.out.extend_from_slice(data);
        let padded = self.out.len().next_multiple_of(BLOCK);
        self.out.resize(padded, 0);
        Ok(())
    }

    pub fn link(&mut self, path: &str, target: &str) -> Result<()> { self.header(relative(path)?, b'1', 0, relative(target)?) }

    pub fn finish(mut self) -> Vec<u8> {
        self.out.resize(self.out.len() + 2 * BLOCK, 0);
        self.out
    }

    fn header(&mut self, path: &str, kind: u8, size: u64, link: &str) -> Result<()> {
        let (prefix, name) = split_path(path)?;
        if link.len() > 100 {
            return Err(invalid(format!("link target '{link}' is too long for a package archive")));
        }
        let mut h = [0u8; BLOCK];
        h[..name.len()].copy_from_slice(name.as_bytes());
        octal(&mut h[100..108], if kind == b'5' { 0o755 } else { 0o644 });
        octal(&mut h[108..116], 0);
        octal(&mut h[116..124], 0);
        octal(&mut h[124..136], size);
        octal(&mut h[136..148], 0);
        h[156] = kind;
        h[157..157 + link.len()].copy_from_slice(link.as_bytes());
        h[257..263].copy_from_slice(b"ustar\0");
        h[263..265].copy_from_slice(b"00");
        h[345..345 + prefix.len()].copy_from_slice(prefix.as_bytes());
        h[148..156].fill(b' ');
        let sum: u64 = h.iter().map(|&b| u64::from(b)).sum();
        octal(&mut h[148..155], sum); // six digits, NUL, and the space already at 155
        self.out.extend_from_slice(&h);
        Ok(())
    }
}

pub struct Archive<'a> {
    pub manifest: Manifest,
    payload: Entries<'a>,
}

impl<'a> Archive<'a> {
    pub fn parse(bytes: &'a [u8]) -> Result<Self> {
        let mut payload = Entries { bytes, at: 0 };
        let first = payload.next().ok_or_else(|| invalid("package archive is empty"))??;
        let EntryData::File(data) = first.data else { return Err(invalid("package archive has no manifest")) };
        if first.path != MANIFEST_PATH {
            return Err(invalid("package archive doesn't start with its manifest"));
        }
        let manifest = parse_manifest(crate::error::text(MANIFEST_PATH, data)?, MANIFEST_PATH)?;
        Ok(Self { manifest, payload })
    }

    pub fn entries(self) -> Entries<'a> { self.payload }
}

pub struct Entries<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Iterator for Entries<'a> {
    type Item = Result<Entry<'a>>;

    fn next(&mut self) -> Option<Self::Item> {
        let bytes = self.bytes;
        let header = bytes.get(self.at..self.at + BLOCK)?;
        if header.iter().all(|&b| b == 0) {
            return None;
        }
        let entry = self.parse(header);
        if entry.is_err() {
            self.at = bytes.len();
        }
        Some(entry)
    }
}

impl<'a> Entries<'a> {
    fn parse(&mut self, h: &'a [u8]) -> Result<Entry<'a>> {
        let (name, prefix) = (field(&h[0..100])?, field(&h[345..500])?);
        let mut path = match prefix.is_empty() {
            true => format!("/{name}"),
            false => format!("/{prefix}/{name}"),
        };
        let size = usize::try_from(number(&h[124..136])?).map_err(|_| invalid("archive entry is too large"))?;
        let start = self.at + BLOCK;
        let data = self.bytes.get(start..start + size).ok_or_else(|| invalid("package archive is truncated"))?;
        self.at = start + size.next_multiple_of(BLOCK);

        let data = match h[156] {
            b'0' | 0 => EntryData::File(data),
            b'5' => {
                while path.len() > 1 && path.ends_with('/') {
                    path.pop();
                }
                EntryData::Dir
            },
            b'1' => EntryData::Link(format!("/{}", field(&h[157..257])?)),
            kind => return Err(invalid(format!("{path}: unsupported archive entry type {kind}"))),
        };
        Ok(Entry { path, data })
    }
}

fn field(bytes: &[u8]) -> Result<&str> {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    core::str::from_utf8(&bytes[..end]).map_err(|_| invalid("archive path is not UTF-8"))
}

fn number(bytes: &[u8]) -> Result<u64> {
    bytes.iter().filter(|&&b| b != 0 && b != b' ').try_fold(0u64, |acc, &b| match b {
        b'0'..=b'7' => Ok((acc << 3) | u64::from(b - b'0')),
        _ => Err(invalid("bad number in archive header")),
    })
}

pub(crate) fn manifest_len(header: &[u8]) -> Result<usize> {
    let header = header.get(..BLOCK).ok_or_else(|| invalid("package archive is truncated"))?;
    let size = usize::try_from(number(&header[124..136])?).map_err(|_| invalid("archive entry is too large"))?;
    Ok(BLOCK + size)
}
