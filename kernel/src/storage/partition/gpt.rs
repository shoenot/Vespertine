use alloc::sync::Arc;
use alloc::vec::Vec;

use vespertine_abi::PartitionGuid;

use crate::drivers::virtio::blk::BlockTransferFuture;
use crate::memory::{
    ALLOCATOR,
    DIRECT_MAP_OFFSET,
    PhysBuffer,
    calculate_order,
};
use crate::storage::blockdev::{
    AsyncBlockDevice,
    BlockFlushError,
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

impl GptPartition {
    fn absolute_sector(&self, sector: u64, count: u32) -> Result<u64, ()> {
        let end = sector.checked_add(u64::from(count)).ok_or(())?;
        if end > self.total_sectors {
            return Err(());
        };
        self.start_sector.checked_add(sector).ok_or(())
    }
}

impl AsyncBlockDevice for GptPartition {
    fn read_sectors(&self, sector: u64, sectors_count: u32, buf_phys: u64) -> Result<BlockTransferFuture, ()> {
        let absolute_sector = self.absolute_sector(sector, sectors_count)?;
        self.raw_device.read_sectors(absolute_sector, sectors_count, buf_phys)
    }

    fn write_sectors(&self, sector: u64, sectors_count: u32, buf_phys: u64) -> Result<BlockTransferFuture, ()> {
        let absolute_sector = self.absolute_sector(sector, sectors_count)?;
        self.raw_device.write_sectors(absolute_sector, sectors_count, buf_phys)
    }

    fn flush(&self) -> Result<BlockTransferFuture, BlockFlushError> { self.raw_device.flush() }
}

pub struct GptTable {
    pub partitions: Vec<GptPartition>,
}

impl GptTable {
    pub async fn parse(raw_device: Arc<dyn AsyncBlockDevice>) -> Result<Self, ()> {
        let mut partitions = Vec::new();

        let header_buffer = PhysBuffer::new().ok_or(())?;

        // fetch lba 1 (primary gpt header block)
        let header_future = raw_device.read_sectors(1, 1, header_buffer.phys() as u64)?;
        header_future.await?;

        let header = unsafe { &*(header_buffer.virt() as *const GptHeader) };
        if header.signature != 0x5452415020494645 {
            return Err(());
        }

        let entry_lba = header.entry_table_lba;
        let num_entries = header.num_entries as usize;
        let entry_size = header.entry_size as usize;

        if num_entries > 128 || entry_size != 128 {
            return Err(());
        };

        let total_table_bytes = num_entries * entry_size;
        let table_sectors = (total_table_bytes + 511) / 512; // round up to sector units

        let table_bytes_needed = total_table_bytes + 4095;
        let table_order = calculate_order(table_bytes_needed);

        let table_buf_phys = match ALLOCATOR.alloc_order(table_order) {
            Some(a) => a,
            None => {
                return Err(());
            },
        } as u64;
        let table_buf_virt = table_buf_phys + *DIRECT_MAP_OFFSET as u64;

        let table_future = raw_device.read_sectors(entry_lba, table_sectors as u32, table_buf_phys)?;
        table_future.await?;

        for i in 0..num_entries {
            let entry_offset = i * entry_size;
            let entry_ptr = unsafe { (table_buf_virt as *const u8).add(entry_offset) as *const GptEntry };
            let entry = unsafe { entry_ptr.read_unaligned() };
            let type_guid = PartitionGuid::from(entry.part_type_guid);
            if type_guid.0 == [0; 16] {
                continue;
            };

            let start = entry.starting_lba;
            let end = entry.ending_lba;
            if start < header.first_lba || end > header.last_lba {
                return Err(());
            }

            let total_sectors = end.checked_sub(start).and_then(|length| length.checked_add(1)).ok_or(())?;

            partitions.push(GptPartition {
                raw_device: raw_device.clone(),
                type_guid,
                unique_guid: PartitionGuid::from(entry.uniq_part_guid),
                start_sector: start,
                total_sectors,
            });
        }

        ALLOCATOR.free_order(table_buf_phys as usize, table_order);
        Ok(GptTable { partitions })
    }
}
