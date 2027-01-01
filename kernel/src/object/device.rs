use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use core::any::Any;
use core::fmt;
use core::sync::atomic::{
    AtomicBool,
    Ordering,
};

use async_trait::async_trait;
use hal::mmu::{
    PageFlags,
    PhysAddr,
};
use vespertine_abi::{
    AccessRights,
    BusKind,
    DEVICE_NODE_PROPERTIES,
    Delegation,
    DeviceCache,
    DeviceInfo,
    DeviceInventoryOp,
    DeviceNode,
    DeviceNodeFlags,
    DeviceNodeId,
    DeviceOp,
    DeviceProperty,
    DeviceResource,
    DmaDirection,
    InterruptAffinity,
    InterruptConfig,
    Invocation,
    PropertyKey,
    ResourceFlags,
    ResourceKind,
    View,
};

use crate::drivers::pci::enumerate::{
    BarKind,
    FunctionKind,
};
use crate::drivers::pci::function::{
    BarCache,
    Baseline,
    PciDevice,
    PciError,
    kernel_owned,
    reset,
};
use crate::drivers::pci::msi::{
    MsiCapability,
    MsixTable,
};
use crate::drivers::pci::{
    self,
    PciAddress,
    PciFunction,
};
use crate::executor::Executor;
use crate::interrupts::alloc::{
    Affinity,
    VectorBlock,
    free,
};
use crate::klogln;
use crate::memory::vmo::DeviceVmo;
use crate::object::block::BlockServer;
use crate::object::dma::{
    DmaMapping,
    DmaPins,
};
use crate::object::interrupt::Interrupt;
use crate::object::invoke::{
    InvocationError,
    InvokeContext,
};
use crate::object::vmo::VmoObject;
use crate::object::{
    HandleAuthority,
    InvocationResult,
    KernelObject,
};
use crate::process::current_process;
use crate::sync::{
    IrqTicketLock,
    KernelOnceCell,
};

impl From<PciError> for InvocationError {
    fn from(error: PciError) -> Self {
        match error {
            PciError::InvalidArgument => Self::InvalidArgument,
            PciError::Unsupported => Self::UnsupportedOperation,
            PciError::Denied => Self::AccessDenied,
            PciError::Busy => Self::ResourceBusy,
            PciError::NoVectors => Self::PoolExhausted,
        }
    }
}

impl From<InterruptAffinity> for Affinity {
    fn from(affinity: InterruptAffinity) -> Self {
        match affinity {
            InterruptAffinity::Any => Affinity::Any,
            InterruptAffinity::Core(core) => Affinity::Core(core),
        }
    }
}

static NODES: KernelOnceCell<Vec<Node>> = KernelOnceCell::new();
static INVENTORY: KernelOnceCell<Arc<DeviceInventory>> = KernelOnceCell::new();

pub(crate) struct Node {
    id: DeviceNodeId,
    function: &'static PciFunction,
    kernel_owned: bool,
    claimed: AtomicBool,
    baseline: Baseline,
}

#[derive(Debug)]
pub(crate) struct DeviceInventory;

struct Dma {
    bus_master: bool,
    parked: Vec<DmaPins>,
}

pub(crate) struct DeviceState {
    node: &'static Node,
    pci: PciDevice,
    dma: IrqTicketLock<Dma>,
}

#[derive(Debug)]
pub(crate) struct Device(Arc<DeviceState>);

pub fn init_inventory() {
    NODES.get_or_init(|| {
        pci::functions()
            .iter()
            .map(|function| Node {
                id: node_id(function.addr),
                function,
                kernel_owned: kernel_owned(function),
                claimed: AtomicBool::new(false),
                baseline: Baseline::capture(function),
            })
            .collect()
    });
    INVENTORY.get_or_init(|| Arc::new(DeviceInventory));
}

pub fn inventory() -> Arc<DeviceInventory> { INVENTORY.get().expect("device inventory not initialized").clone() }

fn node_id(addr: PciAddress) -> DeviceNodeId {
    DeviceNodeId(u64::from(addr.segment) << 16 | u64::from(addr.bus) << 8 | u64::from(addr.device) << 3 | u64::from(addr.function))
}

pub fn bytes_of<T: Copy>(value: &T) -> &[u8] { unsafe { core::slice::from_raw_parts((value as *const T).cast(), size_of::<T>()) } }

const NO_PROPERTY: DeviceProperty = DeviceProperty { key: PropertyKey(0), reserved: 0, value: 0 };

fn info(state: &DeviceState) -> DeviceInfo {
    let absent = DeviceResource { kind: ResourceKind::ABSENT, flags: ResourceFlags::new(), size: 0 };
    let mut resources = [absent; 6];
    for (slot, bar) in resources.iter_mut().zip(&state.node.function.bars) {
        let Some(bar) = bar else { continue };
        let kind = if bar.kind == BarKind::Io { ResourceKind::IO } else { ResourceKind::MEMORY };
        let flags = if bar.prefetchable { ResourceFlags::PREFETCHABLE } else { ResourceFlags::new() };
        *slot = DeviceResource { kind, flags, size: bar.size };
    }
    DeviceInfo {
        node: state.node.id,
        config_len: u32::from(state.pci.config_len()),
        msix_vectors: state.pci.msix_vectors(),
        msi_vectors: state.pci.msi_vectors(),
        reserved: 0,
        resources,
    }
}

impl DeviceState {
    pub(crate) fn pci(&self) -> &PciDevice { &self.pci }

    fn set_bus_master(&self, enabled: bool) {
        let released = {
            let mut dma = self.dma.lock();
            self.pci.set_bus_master(enabled);
            dma.bus_master = enabled;
            if enabled { Vec::new() } else { core::mem::take(&mut dma.parked) }
        };
        drop(released); // frames and VMOs freed outside the lock
    }

    pub(crate) fn release_pins(&self, pins: DmaPins) {
        let mut dma = self.dma.lock();
        if dma.bus_master {
            dma.parked.push(pins);
            return;
        }
        drop(dma);
        drop(pins);
    }

    pub fn node(&self) -> DeviceNodeId { self.node.id }
}

impl fmt::Debug for DeviceState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { write!(f, "DeviceState({})", self.node.function.addr) }
}

enum Interrupts {
    Unset,
    Msix { table: MsixTable, claimed: Vec<u64> },
    Msi { msi: MsiCapability, block: VectorBlock, claimed: u32 },
}

impl Interrupts {
    fn in_use(&self) -> bool {
        match self {
            Self::Unset => false,
            Self::Msix { claimed, .. } => claimed.iter().any(|&word| word != 0),
            Self::Msi { claimed, .. } => *claimed != 0,
        }
    }

    fn shut_down(&mut self) {
        match core::mem::replace(self, Self::Unset) {
            Self::Unset => {},
            Self::Msix { table, .. } => table.disable(),
            Self::Msi { msi, block, .. } => {
                msi.disable();
                free(block);
            },
        }
    }
}

fn record(node: &Node) -> DeviceNode {
    let f = node.function;
    let mut list = vec![
        (PropertyKey::PCI_ADDRESS, node.id.0),
        (PropertyKey::PCI_VENDOR, u64::from(f.vendor_id)),
        (PropertyKey::PCI_DEVICE, u64::from(f.device_id)),
        (PropertyKey::PCI_CLASS, u64::from(f.class)),
        (PropertyKey::PCI_SUBCLASS, u64::from(f.subclass)),
        (PropertyKey::PCI_PROG_IF, u64::from(f.prog_if)),
        (PropertyKey::PCI_REVISION, u64::from(f.revision)),
    ];
    if let FunctionKind::Endpoint { subsystem_vendor, subsystem_id } = f.kind {
        list.push((PropertyKey::PCI_SUBSYSTEM_VENDOR, u64::from(subsystem_vendor)));
        list.push((PropertyKey::PCI_SUBSYSTEM, u64::from(subsystem_id)));
    }

    let mut properties = [NO_PROPERTY; DEVICE_NODE_PROPERTIES];
    for (slot, &(key, value)) in properties.iter_mut().zip(&list) {
        *slot = DeviceProperty { key, reserved: 0, value };
    }

    let mut flags = DeviceNodeFlags::new();
    let parent = match f.parent {
        Some(parent) => node_id(parent),
        None => {
            flags = flags | DeviceNodeFlags::ROOT;
            DeviceNodeId(0)
        },
    };
    if node.kernel_owned {
        flags = flags | DeviceNodeFlags::KERNEL_OWNED;
    }

    DeviceNode { id: node.id, parent, bus: BusKind::PCI, flags, property_count: list.len() as u32, reserved: 0, properties }
}

#[async_trait]
impl KernelObject for DeviceInventory {
    fn type_name(&self) -> &'static str { "DeviceInventory" }

    async fn invoke(&self, invocation: Invocation, _authority: HandleAuthority, ctx: InvokeContext<'_>) -> InvocationResult<usize> {
        const RECORD: usize = size_of::<DeviceNode>();
        let nodes = NODES.get().ok_or(InvocationError::UnsupportedOperation)?;

        match invocation {
            Invocation::Read { offset, buffer_ptr, len } => {
                if offset == usize::MAX || offset % RECORD != 0 || len % RECORD != 0 {
                    return Err(InvocationError::InvalidArgument);
                }
                let mut written = 0;
                for node in nodes.iter().skip(offset / RECORD).take(len / RECORD) {
                    unsafe { ctx.write_buffer(buffer_ptr + written, bytes_of(&record(node)))? };
                    written += RECORD;
                }
                Ok(written)
            },
            Invocation::DeviceInventory(DeviceInventoryOp::Acquire { node }) => {
                let node = nodes.iter().find(|n| n.id == node).ok_or(InvocationError::NotFound)?;
                if node.kernel_owned || node.claimed.swap(true, Ordering::AcqRel) {
                    return Err(InvocationError::ResourceBusy);
                }
                let pci = PciDevice::open(node.function).await;
                let state = Arc::new(DeviceState { node, pci, dma: IrqTicketLock::new(Dma { bus_master: false, parked: Vec::new() }) });
                let process = current_process().ok_or(InvocationError::InvalidHandle)?;
                let authority =
                    HandleAuthority::direct(AccessRights::READ | AccessRights::WRITE | AccessRights::MUTATE, Delegation::Explicit);
                Ok(process.handles.write().insert_with_authority(Arc::new(Device(state)), authority).0)
            },
            _ => Err(InvocationError::UnsupportedOperation),
        }
    }
}

#[async_trait]
impl KernelObject for Device {
    fn type_name(&self) -> &'static str { "Device" }

    async fn invoke(&self, invocation: Invocation, authority: HandleAuthority, ctx: InvokeContext<'_>) -> InvocationResult<usize> {
        let state = &self.0;
        let process = || current_process().ok_or(InvocationError::InvalidHandle);

        match invocation {
            Invocation::Read { offset, buffer_ptr, len } => {
                let bytes = state.pci.read(offset, len)?;
                unsafe { ctx.write_buffer(buffer_ptr, &bytes)? };
                Ok(len)
            },
            Invocation::Write { offset, buffer_ptr, len } => {
                if len > 4 {
                    return Err(InvocationError::InvalidArgument);
                }
                let mut bytes = [0u8; 4];
                unsafe { ctx.read_buffer(buffer_ptr, &mut bytes[..len])? };
                state.pci.write(offset, &bytes[..len])?;
                Ok(len)
            },
            Invocation::Describe { view: View::Device, buffer_ptr, len } => {
                if len < size_of::<DeviceInfo>() {
                    return Err(InvocationError::InvalidArgument);
                }
                unsafe { ctx.write_buffer(buffer_ptr, bytes_of(&info(state)))? };
                Ok(size_of::<DeviceInfo>())
            },
            Invocation::Device(DeviceOp::SetBusMaster { enabled }) => {
                state.set_bus_master(enabled);
                Ok(0)
            },
            Invocation::Device(DeviceOp::MapResource { index, cache }) => {
                let cache = match cache {
                    DeviceCache::Uncached => BarCache::Uncached,
                    DeviceCache::WriteCombining => BarCache::WriteCombining,
                };
                let window = state.pci.bar_window(index as usize, cache)?;
                let flags = match cache {
                    BarCache::Uncached => PageFlags::CACHE_UNCACHED,
                    BarCache::WriteCombining => PageFlags::CACHE_WRITE_COMBINING_4K,
                };
                // the VMO keeps the device claimed for as long as any mapping of it exists
                let owner: Arc<dyn Any + Send + Sync> = state.clone();
                let vmo = DeviceVmo::for_bar(PhysAddr(window.base as usize), window.size as usize, flags, window.holes, owner)
                    .ok_or(InvocationError::InvalidArgument)?;
                let rights = (authority.rights & (AccessRights::READ | AccessRights::WRITE)) | AccessRights::MUTATE;
                let authority = HandleAuthority::direct(rights, Delegation::Local);
                Ok(process()?.handles.write().insert_with_authority(Arc::new(VmoObject::new(vmo)), authority).0)
            },
            Invocation::Device(DeviceOp::ConfigureInterrupts { config }) => Ok(match config {
                InterruptConfig::Msix => state.pci.configure_msix()?,
                InterruptConfig::Msi { vectors, affinity } => state.pci.configure_msi(vectors, affinity.into())?,
            }),
            Invocation::Device(DeviceOp::CreateInterrupt { index, affinity }) => {
                let index = index as usize;
                let target = state.pci.claim_interrupt(index, affinity.into())?;
                let interrupt = Interrupt::for_device(state, index, target)?;
                let authority = HandleAuthority::direct(AccessRights::READ, Delegation::Local);
                Ok(process()?.handles.write().insert_with_authority(Arc::new(interrupt), authority).0)
            },
            Invocation::Device(DeviceOp::MapDma { vmo, offset, len, direction }) => {
                let entry = ctx.handle(vmo)?;
                if direction != DmaDirection::ToDevice && !entry.authority.rights.contains(AccessRights::WRITE) {
                    return Err(InvocationError::AccessDenied);
                }
                let vmo = entry.object.as_any().downcast_ref::<VmoObject>().ok_or(InvocationError::InvalidArgument)?;
                let mapping = DmaMapping::new(state, Arc::clone(&vmo.vmo), offset, len)?;
                let authority = HandleAuthority::direct(AccessRights::READ, Delegation::Local);
                Ok(process()?.handles.write().insert_with_authority(Arc::new(mapping), authority).0)
            },
            Invocation::Device(DeviceOp::CreateBlockQueue { config }) => {
                let server = BlockServer::new(state, config)?;
                let authority = HandleAuthority::direct(AccessRights::READ | AccessRights::WRITE, Delegation::Local);
                Ok(process()?.handles.write().insert_with_authority(Arc::new(server), authority).0)
            },
            _ => Err(InvocationError::UnsupportedOperation),
        }
    }
}

/// teardown helper
async fn retire(node: &'static Node, parked: Vec<DmaPins>) {
    let addr = node.function.addr;
    match reset(node.function, &node.baseline).await {
        Ok(method) => {
            klogln!(Info, "Device", "{addr}: reset by {method:?}");
            drop(parked);
            node.claimed.store(false, Ordering::Release);
        },
        Err(error) => {
            klogln!(Warn, "Device", "{addr}: can't reset ({error:?}), quarantined");
            // the device may still hold these addresses, they're never freed
            core::mem::forget(parked);
        },
    }
}

impl Drop for DeviceState {
    fn drop(&mut self) {
        let parked = {
            let mut dma = self.dma.lock();
            self.pci.set_bus_master(false);
            dma.bus_master = false;
            core::mem::take(&mut dma.parked)
        };
        self.pci.shut_down_interrupts();
        Executor::new().spawn(retire(self.node, parked));
    }
}
