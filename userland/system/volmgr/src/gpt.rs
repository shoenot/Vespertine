use std::array;

use vespertine_abi::{
    DeviceNodeId,
    PartitionGuid,
};
use vstd::volume::{
    Disk,
    DiskInfo,
    PartitionInfo,
};
use vstd::{
    Error,
    StdResult,
};

const SECTOR_LEN: u64 = 512;
const SIGNATURE: &[u8] = b"EFI PART";
const MIN_HEADER_LEN: usize = 92;
const MIN_ENTRY_LEN: usize = 128;
const MAX_TABLE_LEN: usize = 1024 * 1024;

struct Header {
    first_usable: u64,
    last_usable: u64,
    table: u64,
    entries: usize,
    entry_len: usize,
    table_crc: u32,
}

fn bytes_at<const N: usize>(bytes: &[u8], at: usize) -> [u8; N] { array::from_fn(|index| bytes[at + index]) }

fn u32_at(bytes: &[u8], at: usize) -> u32 { u32::from_le_bytes(bytes_at(bytes, at)) }

fn u64_at(bytes: &[u8], at: usize) -> u64 { u64::from_le_bytes(bytes_at(bytes, at)) }

fn guid_at(bytes: &[u8], at: usize) -> PartitionGuid { PartitionGuid(bytes_at(bytes, at)) }

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xedb8_8320 & (crc & 1).wrapping_neg());
        }
    }
    !crc
}

fn invalid(message: &str) -> Error { Error::invalid_encoding(message.into()) }

fn read_blocks(disk: &Disk, block_len: usize, block: u64, len: usize) -> StdResult<Vec<u8>> {
    let offset = usize::try_from(block).ok().and_then(|block| block.checked_mul(block_len));
    let offset = offset.ok_or_else(|| invalid("block outside the disk"))?;
    let mut bytes = vec![0; len];
    if disk.read_at(offset, &mut bytes)? != len {
        return Err(invalid("block outside the disk"));
    }
    Ok(bytes)
}

fn read_header(disk: &Disk, block_len: usize, block: u64) -> StdResult<Header> {
    let mut bytes = read_blocks(disk, block_len, block, block_len)?;
    if !bytes.starts_with(SIGNATURE) {
        return Err(invalid("no GPT header"));
    }
    let len = u32_at(&bytes, 12) as usize;
    if !(MIN_HEADER_LEN..=block_len).contains(&len) {
        return Err(invalid("bad GPT header length"));
    }
    let crc = u32_at(&bytes, 16);
    bytes[16..20].fill(0);
    if crc32(&bytes[..len]) != crc || u64_at(&bytes, 24) != block {
        return Err(invalid("damaged GPT header"));
    }
    Ok(Header {
        first_usable: u64_at(&bytes, 40),
        last_usable: u64_at(&bytes, 48),
        table: u64_at(&bytes, 72),
        entries: u32_at(&bytes, 80) as usize,
        entry_len: u32_at(&bytes, 84) as usize,
        table_crc: u32_at(&bytes, 88),
    })
}

fn read_table(disk: &Disk, info: &DiskInfo, header_block: u64) -> StdResult<Vec<PartitionInfo>> {
    let block_len = info.logical_block_size as usize;
    let sectors_per_block = u64::from(info.logical_block_size) / SECTOR_LEN;
    let header = read_header(disk, block_len, header_block)?;

    if header.entry_len < MIN_ENTRY_LEN || !header.entry_len.is_power_of_two() {
        return Err(invalid("bad GPT entry length"));
    }
    let len = header.entries.checked_mul(header.entry_len).filter(|len| (1..=MAX_TABLE_LEN).contains(len));
    let len = len.ok_or_else(|| invalid("bad GPT table length"))?;
    let table = read_blocks(disk, block_len, header.table, len.next_multiple_of(block_len))?;
    if crc32(&table[..len]) != header.table_crc {
        return Err(invalid("damaged GPT table"));
    }

    let mut partitions = Vec::new();
    for (index, entry) in table[..len].chunks_exact(header.entry_len).enumerate() {
        let type_guid = guid_at(entry, 0);
        if type_guid.0 == [0; 16] {
            continue;
        }
        let (first, last) = (u64_at(entry, 32), u64_at(entry, 40));
        if first < header.first_usable || last > header.last_usable || last < first || last >= info.sectors / sectors_per_block {
            return Err(invalid("GPT partition outside the usable range"));
        }
        partitions.push(PartitionInfo {
            node: DeviceNodeId(0),
            unit: 0,
            index: index as u32,
            start_sector: first * sectors_per_block,
            total_sectors: (last - first + 1) * sectors_per_block,
            unique_guid: guid_at(entry, 16),
            type_guid,
            label: array::from_fn(|unit| u16::from_le_bytes(bytes_at(entry, 56 + 2 * unit))),
        });
    }
    Ok(partitions)
}

/// uses the backup at the end of the disk if the primary table is unusable
pub fn read_partitions(disk: &Disk, info: &DiskInfo) -> StdResult<Vec<PartitionInfo>> {
    let last_block = info.sectors / (u64::from(info.logical_block_size) / SECTOR_LEN) - 1;
    read_table(disk, info, 1).or_else(|primary| read_table(disk, info, last_block).map_err(|_| primary))
}
