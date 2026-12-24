use alloc::sync::Arc;
use alloc::vec;

use hal::mmu::DIRECT_MAP_OFFSET;
use vespertine_abi::op::MemPoolOp;
use vespertine_abi::{
    AccessRights,
    DeviceCache,
    DeviceInfo,
    DeviceInventoryOp,
    DeviceNode,
    DeviceNodeFlags,
    DeviceOp,
    DmaDirection,
    DmaSegment,
    HandleID,
    InterruptAffinity,
    InterruptConfig,
    Invocation,
    PropertyKey,
    Signal,
    View,
};
use vespertine_hw::pci::regs::{
    Command,
    header,
};

use crate::drivers::pci::config::read_16;
use crate::executor::async_sleep::sleep_async_ns;
use crate::klogln;
use crate::memory::{
    Frame4K,
    PAGE_SIZE_4K,
    hal_map_mmio,
};
use crate::object::device::inventory;
use crate::object::invoke::InvocationError::{
    AccessDenied,
    InvalidArgument,
    ResourceBusy,
};
use crate::object::invoke::InvokeContext;
use crate::object::mempool::MemPool;
use crate::object::vfs::{
    kernel_close,
    kernel_duplicate,
    kernel_invoke,
    kernel_register_obj,
};
use crate::object::vmo::VmoObject;
use crate::process::current_process;

const E1000E: (u16, u16) = (0x8086, 0x10d3);
const VIRTIO_BLK: (u16, u16) = (0x1af4, 0x1042);

/// e1000e registers, byte offsets into BAR0
const ICR: usize = 0xC0; // interrupt cause read; reading clears it
const ICS: usize = 0xC8; // interrupt cause set: raises the written causes
const IMS: usize = 0xD0; // interrupt mask set: enables causes
const IMC: usize = 0xD8; // interrupt mask clear
/// link status change
const CAUSE_LSC: u32 = 1 << 2;

/// contiguous DMA buffer size: 3 pages, so the unused tail of the 4-page block is returned
const DMA_PAGES: usize = 3;

fn property(node: &DeviceNode, key: PropertyKey) -> Option<u64> {
    node.properties[..node.property_count as usize].iter().find(|p| p.key == key).map(|p| p.value)
}

fn is(node: &DeviceNode, (vendor, device): (u16, u16)) -> bool {
    property(node, PropertyKey::PCI_VENDOR) == Some(u64::from(vendor)) && property(node, PropertyKey::PCI_DEVICE) == Some(u64::from(device))
}

/// the VMO behind a handle, for looking inside it
fn with_vmo<T>(handle: HandleID, f: impl FnOnce(&VmoObject) -> T) -> T {
    let process = current_process().unwrap();
    let table = process.handles.read();
    f(table.get(&handle).unwrap().object.as_any().downcast_ref::<VmoObject>().unwrap())
}

/// whether the VMO refuses to map the page at `offset`
fn hole(handle: HandleID, offset: usize) -> bool { with_vmo(handle, |vmo| vmo.vmo.page_for_mapping(offset).is_err()) }

/// the frame behind the VMO's first page
fn first_frame(handle: HandleID) -> Arc<Frame4K> { with_vmo(handle, |vmo| vmo.vmo.as_anonymous().unwrap().get_page(0).unwrap()) }

/// the e1000e's registers through the kernel's uncached direct map. An address, not a pointer:
/// it lives across awaits, and raw pointers would make the test future !Send
fn registers() -> usize {
    let bar = crate::drivers::pci::find(E1000E.0, E1000E.1).unwrap().bars[0].unwrap();
    hal_map_mmio(bar.base, bar.size as usize).unwrap();
    bar.base as usize + *DIRECT_MAP_OFFSET
}

unsafe fn write_register(registers: usize, offset: usize, value: u32) {
    unsafe { core::ptr::write_volatile((registers + offset) as *mut u32, value) }
}

unsafe fn read_register(registers: usize, offset: usize) -> u32 { unsafe { core::ptr::read_volatile((registers + offset) as *const u32) } }

/// waits up to 100 ms for the interrupt to become readable
async fn fired(handle: HandleID) -> bool {
    for _ in 0..100 {
        let readable = {
            let process = current_process().unwrap();
            let table = process.handles.read();
            table.get(&handle).unwrap().object.current_signals().contains(Signal::READABLE)
        };
        if readable {
            return true;
        }
        sleep_async_ns(1_000_000).await;
    }
    false
}

pub(super) async fn run() {
    klogln!(Info, "Test/Device", "Inventory, acquire, config filter, BARs, interrupts, DMA, release");
    let ctx = InvokeContext::kernel();
    let inv = kernel_register_obj(inventory(), AccessRights::READ | AccessRights::CREATE);

    // 1. the snapshot: find the e1000e; the boot disk is kernel-owned
    let mut nodes = vec![unsafe { core::mem::zeroed::<DeviceNode>() }; 64];
    let len = nodes.len() * size_of::<DeviceNode>();
    let read = Invocation::Read { offset: 0, buffer_ptr: nodes.as_mut_ptr() as usize, len };
    let count = kernel_invoke(inv, read, ctx).await.unwrap() / size_of::<DeviceNode>();
    let nodes = &nodes[..count];
    let blk = nodes.iter().find(|n| is(n, VIRTIO_BLK)).expect("no virtio-blk node");
    assert!(blk.flags.contains(DeviceNodeFlags::KERNEL_OWNED));
    let acquire = |node| Invocation::DeviceInventory(DeviceInventoryOp::Acquire { node });
    assert_eq!(kernel_invoke(inv, acquire(blk.id), ctx).await, Err(ResourceBusy));
    let Some(nic) = nodes.iter().find(|n| is(n, E1000E)) else {
        klogln!(Warn, "Test/Device", "no e1000e (-nic user,model=e1000e), skipping");
        kernel_close(inv).unwrap();
        return;
    };

    // 2. exclusive acquire
    let device = HandleID(kernel_invoke(inv, acquire(nic.id), ctx).await.unwrap());
    assert_eq!(kernel_invoke(inv, acquire(nic.id), ctx).await, Err(ResourceBusy));

    // 3. config space: read the ID, header writes refused
    let mut id = 0u32;
    let read = Invocation::Read { offset: 0, buffer_ptr: &raw mut id as usize, len: 4 };
    assert_eq!(kernel_invoke(device, read, ctx).await, Ok(4));
    assert_eq!(id, 0x10d3_8086);
    let value = u32::MAX;
    for offset in [usize::from(header::BAR0), usize::from(header::COMMAND)] {
        let write = Invocation::Write { offset, buffer_ptr: &raw const value as usize, len: 4 };
        assert_eq!(kernel_invoke(device, write, ctx).await, Err(AccessDenied));
    }

    // 4. BARs: BAR0 maps UC, refuses WC (non-prefetchable); BAR3's MSI-X table page is a hole
    let mut info = unsafe { core::mem::zeroed::<DeviceInfo>() };
    let describe = Invocation::Describe { view: View::Device, buffer_ptr: &raw mut info as usize, len: size_of::<DeviceInfo>() };
    kernel_invoke(device, describe, ctx).await.unwrap();
    let map = |index, cache| Invocation::Device(DeviceOp::MapResource { index, cache });
    let bar0 = HandleID(kernel_invoke(device, map(0, DeviceCache::Uncached), ctx).await.unwrap());
    assert_eq!(kernel_invoke(device, map(0, DeviceCache::WriteCombining), ctx).await, Err(InvalidArgument));
    let bar3 = HandleID(kernel_invoke(device, map(3, DeviceCache::Uncached), ctx).await.unwrap());
    assert!(hole(bar3, 0), "MSI-X table page must not be mappable");
    assert!(!hole(bar0, 0));

    // 5. interrupts: MSI-X entries, then MSI with a real delivery
    let configure = |config| Invocation::Device(DeviceOp::ConfigureInterrupts { config });
    let create = |index| Invocation::Device(DeviceOp::CreateInterrupt { index, affinity: InterruptAffinity::Any });
    assert_eq!(info.msix_vectors, 5);
    assert_eq!(kernel_invoke(device, create(0), ctx).await, Err(InvalidArgument), "no mode configured yet");
    assert_eq!(kernel_invoke(device, configure(InterruptConfig::Msix), ctx).await, Ok(5));
    let msix = HandleID(kernel_invoke(device, create(0), ctx).await.unwrap());
    assert_eq!(kernel_invoke(device, create(0), ctx).await, Err(ResourceBusy));

    let msi = InterruptConfig::Msi { vectors: 4, affinity: InterruptAffinity::Any };
    assert_eq!(kernel_invoke(device, configure(msi), ctx).await, Err(ResourceBusy), "an MSI-X interrupt is live");
    kernel_close(msix).unwrap();
    // QEMU's e1000e has one MSI vector, so asking for 4 grants 1
    assert_eq!(kernel_invoke(device, configure(msi), ctx).await, Ok(1));
    assert_eq!(kernel_invoke(device, create(1), ctx).await, Err(InvalidArgument));
    let interrupt = HandleID(kernel_invoke(device, create(0), ctx).await.unwrap());

    // an MSI is a bus-master write, so it needs bus mastering on
    kernel_invoke(device, Invocation::Device(DeviceOp::SetBusMaster { enabled: true }), ctx).await.unwrap();
    let registers = registers();
    unsafe {
        write_register(registers, IMS, CAUSE_LSC);
        write_register(registers, ICS, CAUSE_LSC);
    }
    assert!(fired(interrupt).await, "MSI never arrived");
    unsafe {
        write_register(registers, IMC, CAUSE_LSC);
        read_register(registers, ICR);
    }

    // 6. DMA: a contiguous VMO is one segment; a read-only handle can't take device writes;
    //    a mapping dropped under bus mastering keeps its pages until it's off
    let pool = kernel_register_obj(Arc::new(MemPool::new(Some(64 * PAGE_SIZE_4K), None)), AccessRights::CREATE);
    let allocate = Invocation::MemPool(MemPoolOp::AllocateContiguousVmo { size: DMA_PAGES * PAGE_SIZE_4K });
    let buffer = HandleID(kernel_invoke(pool, allocate, ctx).await.unwrap());
    let map_dma = |vmo, direction| Invocation::Device(DeviceOp::MapDma { vmo, offset: 0, len: DMA_PAGES * PAGE_SIZE_4K, direction });
    let mapping = HandleID(kernel_invoke(device, map_dma(buffer, DmaDirection::Bidirectional), ctx).await.unwrap());

    let mut segments = [DmaSegment { address: 0, len: 0 }; 4];
    let read = Invocation::Read { offset: 0, buffer_ptr: segments.as_mut_ptr() as usize, len: size_of_val(&segments) };
    assert_eq!(kernel_invoke(mapping, read, ctx).await, Ok(size_of::<DmaSegment>()), "contiguous VMO must be one segment");
    assert_eq!(segments[0].len, (DMA_PAGES * PAGE_SIZE_4K) as u64);

    let read_only = kernel_duplicate(buffer, AccessRights::READ).unwrap();
    assert_eq!(kernel_invoke(device, map_dma(read_only, DmaDirection::FromDevice), ctx).await, Err(AccessDenied));

    let frame = first_frame(buffer);
    for handle in [read_only, buffer, mapping] {
        kernel_close(handle).unwrap();
    }
    assert!(Arc::strong_count(&frame) > 1, "pages must stay pinned while bus mastering is on");
    kernel_invoke(device, Invocation::Device(DeviceOp::SetBusMaster { enabled: false }), ctx).await.unwrap();
    assert_eq!(Arc::strong_count(&frame), 1, "turning bus mastering off must release parked pages");
    drop(frame);
    kernel_close(pool).unwrap();

    // 7. release: the last reference turns bus mastering off at once; the reset and the
    //    release of the node happen afterwards on the executor
    kernel_invoke(device, Invocation::Device(DeviceOp::SetBusMaster { enabled: true }), ctx).await.unwrap();
    for handle in [interrupt, bar3, bar0, device] {
        kernel_close(handle).unwrap();
    }
    let addr = crate::drivers::pci::find(E1000E.0, E1000E.1).unwrap().addr;
    assert!(!Command(read_16(addr, header::COMMAND)).contains(Command::BUS_MASTER), "bus mastering must be off after release");

    let mut again = None;
    for _ in 0..200 {
        match kernel_invoke(inv, acquire(nic.id), ctx).await {
            Ok(handle) => {
                again = Some(HandleID(handle));
                break;
            },
            Err(ResourceBusy) => sleep_async_ns(10_000_000).await,
            Err(error) => panic!("acquire after release: {error:?}"),
        }
    }
    let again = again.expect("device never came back after release; the log says why if it was quarantined");
    kernel_close(again).unwrap();
    kernel_close(inv).unwrap();
}
