const BLOCK: usize = 512;
const REGULAR: u8 = b'0';
const DIRECTORY: u8 = b'5';

#[repr(C)]
struct Header {
    name: [u8; 100],
    mode: [u8; 8],
    uid: [u8; 8],
    gid: [u8; 8],
    size: [u8; 12],
    mtime: [u8; 12],
    checksum: [u8; 8],
    kind: u8,
    link_name: [u8; 100],
    magic: [u8; 6],
    version: [u8; 2],
    user_name: [u8; 32],
    group_name: [u8; 32],
    device_major: [u8; 8],
    device_minor: [u8; 8],
    prefix: [u8; 155],
    _padding: [u8; 12],
}

const _: () = assert!(size_of::<Header>() == BLOCK && align_of::<Header>() == 1);

fn text(field: &[u8]) -> &str {
    let end = field.iter().position(|&byte| byte == 0).unwrap_or(field.len());
    core::str::from_utf8(&field[..end]).expect("boot archive field is not UTF-8")
}

pub struct Files {
    rest: &'static [u8],
}

pub fn files(archive: &'static [u8]) -> Files { Files { rest: archive } }

impl Iterator for Files {
    type Item = (&'static str, &'static [u8]);

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            let (block, rest) = self.rest.split_first_chunk::<BLOCK>()?;
            let header = unsafe { &*block.as_ptr().cast::<Header>() };
            if header.name[0] == 0 {
                return None;
            }
            assert_eq!(&header.magic, b"ustar\0", "boot archive is not ustar");
            assert_eq!(header.prefix[0], 0, "boot archive path is longer than 100 bytes");

            let size = usize::from_str_radix(text(&header.size).trim(), 8).expect("boot archive has an invalid file size");
            let data = &rest[..size];
            self.rest = &rest[size.next_multiple_of(BLOCK)..];

            match header.kind {
                REGULAR => return Some((text(&header.name), data)),
                DIRECTORY => {},
                kind => panic!("boot archive has an entry of type {kind:#x}"),
            }
        }
    }
}
