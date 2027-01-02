use crate::DeviceNodeId;

#[repr(transparent)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PartitionGuid(pub [u8; 16]);

// GPT stores the first three UUID fields in little-endian order.
impl PartitionGuid {
    fn reverse_guid_fields(bytes: &mut [u8; 16]) {
        bytes[..4].reverse();
        bytes[4..6].reverse();
        bytes[6..8].reverse();
    }

    pub fn parse_uuid(text: &str) -> Option<Self> {
        if text.len() != 36 || !text.is_ascii() {
            return None;
        }
        let mut bytes = [0; 16];
        let mut offset = 0;
        for (i, byte) in bytes.iter_mut().enumerate() {
            if matches!(i, 4 | 6 | 8 | 10) {
                if text.as_bytes()[offset] != b'-' {
                    return None;
                }
                offset += 1;
            }
            let pair = &text[offset..offset + 2];
            if !pair.bytes().all(|c| c.is_ascii_hexdigit()) {
                return None;
            }
            *byte = u8::from_str_radix(pair, 16).ok()?;
            offset += 2;
        }
        Self::reverse_guid_fields(&mut bytes);
        Some(Self(bytes))
    }
}

impl core::fmt::Display for PartitionGuid {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let mut bytes = self.0;
        Self::reverse_guid_fields(&mut bytes);
        for (i, byte) in bytes.iter().enumerate() {
            if matches!(i, 4 | 6 | 8 | 10) {
                f.write_str("-")?;
            }
            write!(f, "{byte:02x}")?;
        }
        Ok(())
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct PartitionInfo {
    /// the disk this is on, as in DiskInfo
    pub node: DeviceNodeId,
    pub unit: u32,
    /// position in the partition table, from 0
    pub index: u32,
    pub start_sector: u64,
    pub total_sectors: u64,
    pub unique_guid: PartitionGuid,
    pub type_guid: PartitionGuid,
    /// UTF-16, zero padded
    pub label: [u16; 36],
}
const _: () = assert!(size_of::<PartitionInfo>() == 136);
