use vespertine_abi::{BlockQueueConfig, BlockReply, BlockRequest, HandleID};
pub use vespertine_abi::{
    BusKind,
    DEVICE_NODE_PROPERTIES,
    DeviceCache,
    DeviceInfo,
    DeviceNode,
    DeviceNodeFlags,
    DeviceNodeId,
    DeviceProperty,
    DeviceResource,
    DmaDirection,
    DmaSegment,
    InterruptAffinity,
    InterruptConfig,
    PropertyKey,
    ResourceFlags,
    ResourceKind,
};
use vespertine_hw::pci::config::ConfigSpace;
use vsys::{
    sys_block_exchange, sys_block_open_disk, sys_close, sys_describe, sys_device_acquire, sys_device_configure_interrupts, sys_device_create_block_queue, sys_device_create_interrupt, sys_device_map_dma, sys_device_map_resource, sys_device_set_bus_master, sys_read, sys_write,
};

use crate::Handle;
use crate::interrupt::Interrupt;
use crate::vmo::{
    MappedVmo,
    Vmo,
};
use crate::volume::Disk;
use crate::{
    Error,
    StdResult,
    env,
};

unsafe trait Record: Copy {}

unsafe impl Record for DeviceNode {}
unsafe impl Record for DmaSegment {}

/// reads fixed size records until the kernel runs out. offsets are in bytes
fn read_records<T: Record>(handle: HandleID) -> StdResult<Vec<T>> {
    const CHUNK: usize = 16;
    let record = size_of::<T>();
    let mut records: Vec<T> = Vec::new();
    loop {
        records.reserve(CHUNK);
        let spare = records.spare_capacity_mut().as_mut_ptr().cast::<u8>();
        let read = sys_read(handle, spare, CHUNK * record, records.len() * record)?;
        if read % record != 0 {
            return Err(Error::invalid_encoding(format!("partial record: {read} bytes")));
        }
        unsafe { records.set_len(records.len() + read / record) };
        if read < CHUNK * record {
            return Ok(records);
        }
    }
}

pub trait DeviceNodeExt {
    fn property(&self, key: PropertyKey) -> Option<u64>;
    fn pci_ids(&self) -> Option<(u16, u16)>;
    fn pci_class(&self) -> Option<(u8, u8, u8)>;
}

impl DeviceNodeExt for DeviceNode {
    fn property(&self, key: PropertyKey) -> Option<u64> {
        let count = (self.property_count as usize).min(DEVICE_NODE_PROPERTIES);
        self.properties[..count].iter().find(|p| p.key == key).map(|p| p.value)
    }

    /// (vendor, device)
    fn pci_ids(&self) -> Option<(u16, u16)> {
        if self.bus != BusKind::PCI {
            return None;
        }
        Some((self.property(PropertyKey::PCI_VENDOR)? as u16, self.property(PropertyKey::PCI_DEVICE)? as u16))
    }

    /// (class, subclass, prog-if)
    fn pci_class(&self) -> Option<(u8, u8, u8)> {
        if self.bus != BusKind::PCI {
            return None;
        }
        Some((
            self.property(PropertyKey::PCI_CLASS)? as u8,
            self.property(PropertyKey::PCI_SUBCLASS)? as u8,
            self.property(PropertyKey::PCI_PROG_IF)? as u8,
        ))
    }
}

#[derive(Clone, Copy, Debug)]
pub struct DeviceInventory {
    handle: HandleID,
}

impl DeviceInventory {
    pub fn borrow_handle(handle: HandleID) -> Self { Self { handle } }

    pub fn nodes(&self) -> StdResult<Vec<DeviceNode>> { read_records(self.handle) }

    /// exclusive: fails with ResourceBusy while another Device for the node is live
    pub fn acquire(&self, node: DeviceNodeId) -> StdResult<Device> { Ok(Device::from_handle(sys_device_acquire(self.handle, node)?)) }
}

/// claim is released (and the device reset) only once this handle
/// and every BAR mapping, Interrupt and DmaMapping made from it are gone
#[derive(Debug)]
pub struct Device {
    handle: HandleID,
}

impl Device {
    pub fn from_handle(handle: HandleID) -> Self { Self { handle } }

    pub fn handle(&self) -> HandleID { self.handle }

    pub fn info(&self) -> StdResult<DeviceInfo> { Ok(sys_describe::<DeviceInfo>(self.handle)?) }

    pub fn set_bus_master(&self, enabled: bool) -> StdResult<()> { Ok(sys_device_set_bus_master(self.handle, enabled)?) }

    /// maps a memory BAR in full, writable
    pub fn map_resource(&self, index: u32, cache: DeviceCache) -> StdResult<MappedVmo> {
        let info = self.info()?;
        let resource = info
            .resources
            .get(index as usize)
            .filter(|r| r.kind == ResourceKind::MEMORY)
            .ok_or_else(|| Error::invalid_argument(format!("resource {index} is not a memory BAR")))?;
        let handle = sys_device_map_resource(self.handle, index, cache)?;
        Ok(Vmo::from_handle(handle, resource.size as usize).map(env::self_handle(), true)?)
    }

    /// returns the number of vectors granted
    pub fn configure_interrupts(&self, config: InterruptConfig) -> StdResult<usize> {
        Ok(sys_device_configure_interrupts(self.handle, config)?)
    }

    pub fn create_interrupt(&self, index: u32, affinity: InterruptAffinity) -> StdResult<Interrupt> {
        Ok(Interrupt::from_handle(sys_device_create_interrupt(self.handle, index, affinity)?))
    }

    pub fn create_block_queue(&self, config: BlockQueueConfig) -> StdResult<BlockQueue> {
        Ok(BlockQueue { handle: sys_device_create_block_queue(self.handle, config)? })
    }

    /// pins vmo[offset..offset + len] for the device. offset must be page aligned
    pub fn map_dma(&self, vmo: &Vmo, offset: usize, len: usize, direction: DmaDirection) -> StdResult<DmaMapping> {
        let handle = sys_device_map_dma(self.handle, vmo.handle(), offset, len, direction)?;
        let mut mapping = DmaMapping { handle, segments: Vec::new() };
        mapping.segments = read_records(handle)?;
        Ok(mapping)
    }

    fn read_config<const N: usize>(&self, offset: u16) -> StdResult<[u8; N]> {
        let mut bytes = [0; N];
        let read = sys_read(self.handle, bytes.as_mut_ptr(), N, usize::from(offset))?;
        if read != N {
            return Err(Error::io(format!("short config read at {offset:#x}")));
        }
        Ok(bytes)
    }

    fn write_config(&self, offset: u16, bytes: &[u8]) -> StdResult<()> {
        let written = sys_write(self.handle, bytes.as_ptr(), bytes.len(), usize::from(offset))?;
        if written != bytes.len() {
            return Err(Error::io(format!("short config write at {offset:#x}")));
        }
        Ok(())
    }
}

impl ConfigSpace for Device {
    type Error = Error;

    fn read_u8(&self, offset: u16) -> StdResult<u8> { Ok(self.read_config::<1>(offset)?[0]) }

    fn read_u16(&self, offset: u16) -> StdResult<u16> { Ok(u16::from_le_bytes(self.read_config(offset)?)) }

    fn read_u32(&self, offset: u16) -> StdResult<u32> { Ok(u32::from_le_bytes(self.read_config(offset)?)) }

    fn write_u16(&self, offset: u16, value: u16) -> StdResult<()> { self.write_config(offset, &value.to_le_bytes()) }

    fn write_u32(&self, offset: u16, value: u32) -> StdResult<()> { self.write_config(offset, &value.to_le_bytes()) }
}

impl Drop for Device {
    fn drop(&mut self) { let _ = sys_close(self.handle); }
}

/// pinned pages the device may access. dropping unpins.
/// while bus mastering is still on, kernel parks them until turned off
#[derive(Debug)]
pub struct DmaMapping {
    handle: HandleID,
    segments: Vec<DmaSegment>,
}

impl DmaMapping {
    /// device-address runs covering the mapped range, in order
    pub fn segments(&self) -> &[DmaSegment] { &self.segments }
}

impl Drop for DmaMapping {
    fn drop(&mut self) { let _ = sys_close(self.handle); }
}

#[derive(Debug)]
pub struct BlockQueue {
    handle: HandleID,
}

impl BlockQueue {
    pub fn handle(&self) -> HandleID { self.handle }

    /// reports finished requests and collects new ones, without blocking
    pub fn exchange(&self, replies: &[BlockReply], requests: &mut [BlockRequest]) -> StdResult<usize> {
        Ok(sys_block_exchange(self.handle, replies, requests.as_mut_ptr(), requests.len())?)
    }

    pub fn disk(&self) -> StdResult<Disk> { 
        Ok(Disk::from_handle(Handle::from_id(sys_block_open_disk(self.handle)?))) 
    }
}

impl Drop for BlockQueue {
    fn drop(&mut self) { let _ = sys_close(self.handle); }
}
