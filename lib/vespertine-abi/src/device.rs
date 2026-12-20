use vespertine_abi_derive::Wire;
use vespertine_common::bitflags;

use crate::WireField;


#[repr(transparent)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct DeviceNodeId(pub u64);

impl WireField for DeviceNodeId {
    fn decode(bytes: &[u8], at: usize) -> Result<Self, crate::SysError> {
        Ok(Self(u64::decode(bytes, at)?))
    }
}

#[repr(transparent)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BusKind(pub u32);

impl BusKind {
    pub const PCI: Self = Self(1);
}

#[repr(transparent)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PropertyKey(pub u32);

impl PropertyKey {
    /// segment << 16 | bus << 8 | device << 3 | fucntion
    pub const PCI_ADDRESS: Self = Self(1);
    pub const PCI_VENDOR: Self = Self(2);
    pub const PCI_DEVICE: Self = Self(3);
    pub const PCI_SUBSYSTEM_VENDOR: Self = Self(4);
    pub const PCI_SUBSYSTEM: Self = Self(5);
    pub const PCI_CLASS: Self = Self(6);
    pub const PCI_SUBCLASS: Self = Self(7);
    pub const PCI_PROG_IF: Self = Self(8);
    pub const PCI_REVISION: Self = Self(9);
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct DeviceProperty {
    pub key: PropertyKey,
    pub reserved: u32,
    pub value: u64,
}

bitflags! {
    #[repr(C)]
    pub struct DeviceNodeFlags: u32 {
        const ROOT = 1 << 0;
        const KERNEL_OWNED = 1 << 1;
    }
}

pub const DEVICE_NODE_PROPERTIES: usize = 12;

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct DeviceNode {
    pub id: DeviceNodeId,
    pub parent: DeviceNodeId,
    pub bus: BusKind,
    pub flags: DeviceNodeFlags,
    pub property_count: u32,
    pub reserved: u32,
    pub properties: [DeviceProperty; DEVICE_NODE_PROPERTIES],
}
const _: () = assert!(size_of::<DeviceNode>() == 224);

#[repr(transparent)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResourceKind(pub u32);

impl ResourceKind {
    pub const ABSENT: Self = Self(0);
    pub const MEMORY: Self = Self(1);
    pub const IO: Self = Self(2);
}

bitflags! {
    #[repr(C)]
    pub struct ResourceFlags: u32 {
        const PREFETCHABLE = 1 << 0;
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct DeviceResource {
    pub kind: ResourceKind,
    pub flags: ResourceFlags,
    pub size: u64,
}
const _: () = assert!(size_of::<DeviceResource>() == 16);

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct DeviceInfo {
    pub node: DeviceNodeId,
    pub config_len: u32,
    pub msix_vectors: u32,
    pub msi_vectors: u32,
    pub reserved: u32,
    pub resources: [DeviceResource; 6],
}
const _: () = assert!(size_of::<DeviceInfo>() == 120);

#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Wire)]
pub enum DeviceCache {
    Uncached = 0,
    WriteCombining = 1,
}

#[repr(C, u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Wire)]
pub enum InterruptAffinity {
    Any,
    Core(u32),
}

#[repr(C, u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Wire)]
pub enum InterruptConfig {
    Msix,
    Msi { vectors: u32, affinity: InterruptAffinity },
}

#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Wire)]
pub enum DmaDirection {
    ToDevice = 0,
    FromDevice = 1,
    Bidirectional = 2,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct DmaSegment {
    pub address: u64,
    pub len: u64,
}
const _: () = assert!(size_of::<DmaSegment>() == 16);
