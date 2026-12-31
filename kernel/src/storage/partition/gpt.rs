use alloc::sync::Arc;
use alloc::vec::Vec;

use vespertine_abi::PartitionGuid;

use crate::memory::{
    Frame4K, PAGE_SIZE_4K,
};
use crate::storage::blockdev::{
    AsyncBlockDevice, BlockError, BlockGeometry, BlockOp, BlockTransfer, Segment,
};

#[repr(C, packed)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GptGuid {
    pub a: u32,
    pub b: u16,
    pub c: u16,
    pub d: [u8; 2],
    pub e: [u8; 6],
}

impl From<GptGuid> for PartitionGuid {
    fn from(guid: GptGuid) -> Self {
        let mut bytes = [0; 16];
        bytes[0..4].copy_from_slice(&guid.a.to_le_bytes());
        bytes[4..6].copy_from_slice(&guid.b.to_le_bytes());
        bytes[6..8].copy_from_slice(&guid.c.to_le_bytes());
        bytes[8..10].copy_from_slice(&guid.d);
        bytes[10..16].copy_from_slice(&guid.e);
        Self(bytes)
    }
}

#[derive(Debug)]
#[repr(C, packed)]
pub struct GptHeader {
    signature: u64, // "EFI PART"
    revision: u32,
    header_size: u32,
    header_checksum: u32,
    reserved_zero: u32,
    current_lba: u64,
    backup_lba: u64,
    first_lba: u64,
    last_lba: u64,
    disk_guid: GptGuid,
    entry_table_lba: u64,
    num_entries: u32,
    entry_size: u32,
    table_checksum: u32,
    padding: [u8; 420],
}

#[repr(C, packed)]
#[derive(Clone, Copy, Debug)]
pub struct GptEntry {
    pub part_type_guid: GptGuid,
    pub uniq_part_guid: GptGuid,
    pub starting_lba: u64,
    pub ending_lba: u64,
    pub attrs: u64,
    pub partition_name: [u16; 36], // UTF-16LE
}

#[derive(Debug)]
pub struct GptPartition {
    pub raw_device: Arc<dyn AsyncBlockDevice>,
    pub type_guid: PartitionGuid,
    pub unique_guid: PartitionGuid,
    pub start_sector: u64,
    pub total_sectors: u64,
}

impl AsyncBlockDevice for GptPartition {
    fn geometry(&self) -> BlockGeometry { BlockGeometry { sectors: self.total_sectors, ..self.raw_device.geometry() } }

    fn submit(&self, op: BlockOp) -> BlockTransfer {
        if let Err(error) = self.geometry().check(&op) {
            return BlockTransfer::failed(error);
        }
        let start = self.start_sector;
        self.raw_device.submit(match op {
            BlockOp::Read { sector, segments } => BlockOp::Read { sector: start + sector, segments },
            BlockOp::Write { sector, segments } => BlockOp::Write { sector: start + sector, segments },
            BlockOp::Flush => BlockOp::Flush,
        })
    }
}

pub struct GptTable {
    pub partitions: Vec<GptPartition>,
}

impl GptTable {
    pub async fn parse(raw_device: Arc<dyn AsyncBlockDevice>) -> Result<Self, BlockError> {
        let geometry = raw_device.geometry();
        let unit = geometry.sectors_per_logical_block();
        let block_size = geometry.logical_block_size as usize;

        let header_frame = Arc::new(Frame4K::allocate_zeroed().ok_or(BlockError::OutOfMemory)?);
        raw_device.read(unit, Segment::new(header_frame.clone(), 0, block_size)).await?;

        let header = unsafe { &*(header_frame.virt() as *const GptHeader) };
        if header.signature != 0x5452415020494645 {
            return Err(BlockError::InvalidRequest);
        }

        let num_entries = header.num_entries as usize;
        let entry_size = header.entry_size as usize;
        if num_entries == 0 || num_entries > 128 || entry_size != 128 {
            return Err(BlockError::InvalidRequest);
        }

        let table_bytes = (num_entries * entry_size).next_multiple_of(block_size);
        let table_start = header.entry_table_lba.checked_mul(unit).ok_or(BlockError::InvalidRequest)?;
        let frames: Vec<Arc<Frame4K>> = Frame4K::allocate_contiguous(table_bytes.div_ceil(PAGE_SIZE_4K))
            .ok_or(BlockError::OutOfMemory)?
            .into_iter()
            .map(Arc::new)
            .collect();

        for (index, frame) in frames.iter().enumerate() {
            let offset = index * PAGE_SIZE_4K;
            let sector = table_start.checked_add(offset as u64 / 512).ok_or(BlockError::InvalidRequest)?;
            let len = (table_bytes - offset).min(PAGE_SIZE_4K);
            raw_device.read(sector, Segment::new(frame.clone(), 0, len)).await?;
        }

        let device_blocks = geometry.sectors / unit;
        let mut partitions = Vec::new();
        for index in 0..num_entries {
            let entry = unsafe { ((frames[0].virt() + index * entry_size) as *const GptEntry).read_unaligned() };
            let type_guid = PartitionGuid::from(entry.part_type_guid);
            if type_guid.0 == [0; 16] {
                continue;
            }

            let start = entry.starting_lba;
            let end = entry.ending_lba;
            if start < header.first_lba || end > header.last_lba || end < start || end >= device_blocks {
                return Err(BlockError::InvalidRequest);
            }

            partitions.push(GptPartition {
                raw_device: raw_device.clone(),
                type_guid,
                unique_guid: PartitionGuid::from(entry.uniq_part_guid),
                start_sector: start * unit,
                total_sectors: (end - start + 1) * unit,
            });
        }

        Ok(GptTable { partitions })
    }
}
