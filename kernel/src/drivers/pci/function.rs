use alloc::vec;
use alloc::vec::Vec;
use core::ops::Range;

use vespertine_hw::pci::regs::{
    BaseClass,
    BridgeControl,
    Command,
    ExtendedPciCapability,
    MsiControl,
    MsixControl,
    MsixLocation,
    PciCapability,
    PcieDeviceCapabilities,
    PcieDeviceControl,
    PcieDeviceControl2,
    PcieDeviceStatus,
    PcieFlags,
    PcieLinkControl,
    PowerControl,
    PowerState,
    ResizableBarControl,
    header,
    msix_entry,
    sriov,
    type1,
};

use crate::drivers::pci::config::{
    capabilities,
    config_len,
    extended_capabilities,
    find_capability,
    read_8,
    read_16,
    read_32,
    write_8,
    write_16,
    write_32,
};
use crate::drivers::pci::enumerate::{
    Bar,
    BarKind,
    FunctionKind,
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
use crate::executor::async_sleep::sleep_async_ns;
use crate::interrupts::alloc::{
    Affinity,
    VectorBlock,
    allocate,
    free,
};
use crate::memory::PAGE_SIZE_4K;
use crate::sync::IrqTicketLock;

const VIRTIO_VENDOR: u16 = 0x1af4;
const VIRTIO_CAP_CFG_TYPE: u16 = 3;
const VIRTIO_PCI_CAP_PCI_CFG: u8 = 5;
const VIRTIO_PCI_CFG_LEN: u16 = 20;
const D3HOT_RECOVERY_NS: usize = 10_000_000;
const CAPABILITY_HEADER_LEN: u16 = 2;
const EXTENDED_CAPABILITY_HEADER_LEN: u16 = 4;
const RESET_RECOVERY_NS: usize = 100_000_000;
const BUS_RESET_ASSERT_NS: usize = 2_000_000;
const TRANSACTIONS_TIMEOUT_NS: usize = 100_000_000;
const RESET_READY_TIMEOUT_NS: usize = 1_000_000_000;
const RESET_POLL_NS: usize = 10_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PciError {
    InvalidArgument,
    Unsupported,
    Denied,
    Busy,
    NoVectors,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BarCache {
    Uncached,
    WriteCombining,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResetMethod {
    FunctionLevel,
    PowerCycle,
    SecondaryBus { bridge: PciAddress },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResetError {
    NoMethod,
    Timeout(ResetMethod),
}

struct PcieBaseline {
    cap: u16,
    device_control: u16,
    link_control: u16,
    device_control_2: Option<u16>,
}

/// what a reset wipes and the kernel puts back, captured at boot before anyone owns the function
pub struct Baseline {
    cache_line_size: u8,
    latency_timer: u8,
    pcie: Option<PcieBaseline>,
}

impl Baseline {
    pub fn capture(f: &PciFunction) -> Self {
        let addr = f.addr;
        let pcie = find_capability(addr, PciCapability::PciExpress).map(|cap| {
            let flags = PcieFlags(read_16(addr, cap + PcieFlags::OFFSET));
            PcieBaseline {
                cap,
                device_control: read_16(addr, cap + PcieDeviceControl::OFFSET),
                link_control: read_16(addr, cap + PcieLinkControl::OFFSET),
                device_control_2: (flags.version() >= 2).then(|| read_16(addr, cap + PcieDeviceControl2::OFFSET)),
            }
        });
        Self { cache_line_size: read_8(addr, header::CACHE_LINE_SIZE), latency_timer: read_8(addr, header::LATENCY_TIMER), pcie }
    }

    fn restore(&self, f: &PciFunction) {
        let addr = f.addr;
        restore_bars(f);
        write_8(addr, header::CACHE_LINE_SIZE, self.cache_line_size);
        write_8(addr, header::LATENCY_TIMER, self.latency_timer);
        if let Some(pcie) = &self.pcie {
            write_16(addr, pcie.cap + PcieDeviceControl::OFFSET, pcie.device_control);
            write_16(addr, pcie.cap + PcieLinkControl::OFFSET, pcie.link_control);
            if let Some(value) = pcie.device_control_2 {
                write_16(addr, pcie.cap + PcieDeviceControl2::OFFSET, value);
            }
        }
    }
}

fn reset_method(f: &PciFunction) -> Option<ResetMethod> {
    let addr = f.addr;
    let flr = find_capability(addr, PciCapability::PciExpress)
        .is_some_and(|cap| PcieDeviceCapabilities(read_32(addr, cap + PcieDeviceCapabilities::OFFSET)).flr());
    if flr {
        return Some(ResetMethod::FunctionLevel);
    }
    let soft_reset = find_capability(addr, PciCapability::PowerManagement)
        .is_some_and(|pm| !PowerControl(read_16(addr, pm + PowerControl::OFFSET)).no_soft_reset());
    if soft_reset {
        return Some(ResetMethod::PowerCycle);
    }
    let bridge = f.parent?;
    let alone = pci::functions().iter().all(|other| other.addr == f.addr || other.parent != Some(bridge));
    alone.then_some(ResetMethod::SecondaryBus { bridge })
}

async fn function_level_reset(addr: PciAddress) {
    let Some(cap) = find_capability(addr, PciCapability::PciExpress) else { return };
    for _ in 0..TRANSACTIONS_TIMEOUT_NS / RESET_POLL_NS {
        let status = PcieDeviceStatus(read_16(addr, cap + PcieDeviceStatus::OFFSET));
        if !status.contains(PcieDeviceStatus::TRANSACTIONS_PENDING) {
            break;
        }
        sleep_async_ns(RESET_POLL_NS).await;
    }
    let control = read_16(addr, cap + PcieDeviceControl::OFFSET);
    write_16(addr, cap + PcieDeviceControl::OFFSET, control | PcieDeviceControl::INITIATE_FLR);
    sleep_async_ns(RESET_RECOVERY_NS).await;
}

async fn power_cycle(addr: PciAddress) {
    let Some(pm) = find_capability(addr, PciCapability::PowerManagement) else { return };
    for state in [PowerState::D3Hot, PowerState::D0] {
        let control = PowerControl(read_16(addr, pm + PowerControl::OFFSET));
        write_16(addr, pm + PowerControl::OFFSET, control.entering(state));
        sleep_async_ns(D3HOT_RECOVERY_NS).await;
    }
}

async fn secondary_bus_reset(bridge: PciAddress) {
    let control = BridgeControl(read_16(bridge, type1::BRIDGE_CONTROL)) - BridgeControl::DISCARD_TIMER_STATUS;
    write_16(bridge, type1::BRIDGE_CONTROL, (control | BridgeControl::SECONDARY_BUS_RESET).bits());
    sleep_async_ns(BUS_RESET_ASSERT_NS).await;
    write_16(bridge, type1::BRIDGE_CONTROL, (control - BridgeControl::SECONDARY_BUS_RESET).bits());
    sleep_async_ns(RESET_RECOVERY_NS).await;
}

async fn wait_ready(addr: PciAddress) -> bool {
    for _ in 0..RESET_READY_TIMEOUT_NS / RESET_POLL_NS {
        if read_16(addr, header::VENDOR_ID) != 0xFFFF {
            return true;
        }
        sleep_async_ns(RESET_POLL_NS).await;
    }
    false
}

pub async fn reset(f: &'static PciFunction, baseline: &'static Baseline) -> Result<ResetMethod, ResetError> {
    let method = reset_method(f).ok_or(ResetError::NoMethod)?;
    match method {
        ResetMethod::FunctionLevel => function_level_reset(f.addr).await,
        ResetMethod::PowerCycle => power_cycle(f.addr).await,
        ResetMethod::SecondaryBus { bridge } => secondary_bus_reset(bridge).await,
    }
    if !wait_ready(f.addr).await {
        return Err(ResetError::Timeout(method));
    }
    baseline.restore(f);
    Ok(method)
}

pub(crate) enum InterruptTarget {
    Allocate(Affinity),
    Fixed { core: u32, vector: u8 },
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

pub struct BarWindow {
    pub base: u64,
    pub size: u64,
    pub holes: Vec<Range<usize>>,
}

pub struct PciDevice {
    function: &'static PciFunction,
    config_len: u16,
    command: IrqTicketLock<()>,
    write_denied: Vec<Range<u16>>,
    device_control: Option<u16>,
    interrupts: IrqTicketLock<Interrupts>,
    bar_cache: IrqTicketLock<[Option<BarCache>; 6]>,
}

pub fn kernel_owned(f: &PciFunction) -> bool {
    BaseClass::from(f.class) == BaseClass::Bridge || matches!(f.kind, FunctionKind::Bridge { .. } | FunctionKind::CardBus)
}

/// firmware can leave devices it didn't use in D3hot, where they ignore MMIO
async fn power_up(f: &PciFunction) {
    let Some(pm) = find_capability(f.addr, PciCapability::PowerManagement) else { return };
    let control = PowerControl(read_16(f.addr, pm + PowerControl::OFFSET));
    if control.state() == PowerState::D0 {
        return;
    }
    write_16(f.addr, pm + PowerControl::OFFSET, control.entering(PowerState::D0));
    sleep_async_ns(D3HOT_RECOVERY_NS).await;
    if !control.no_soft_reset() {
        restore_bars(f);
    }
}

fn restore_bars(f: &PciFunction) {
    for (index, bar) in f.bars.iter().enumerate() {
        let Some(bar) = bar else { continue };
        let reg = header::BAR0 + 4 * index as u16;
        write_32(f.addr, reg, bar.base as u32);
        if bar.kind == BarKind::Mem64 {
            write_32(f.addr, reg + 4, (bar.base >> 32) as u32);
        }
    }
}

/// a bridge with bus mastering off silently drops its child's DMA and MSIs
/// every writer only adds these bits, so concurrent opens of sibling functions can't lose an update
fn enable_upstream(f: &PciFunction) {
    let mut parent = f.parent;
    while let Some(addr) = parent {
        let current = Command(read_16(addr, header::COMMAND));
        let wanted = current | Command::MEMORY | Command::BUS_MASTER;
        if wanted != current {
            write_16(addr, header::COMMAND, wanted.bits());
        }
        parent = pci::functions().iter().find(|bridge| bridge.addr == addr).and_then(|bridge| bridge.parent);
    }
}

fn write_denied(f: &PciFunction) -> Vec<Range<u16>> {
    let mut denied = vec![0..header::STATUS, header::STATUS + 2..header::END];

    for (id, at) in capabilities(f.addr) {
        denied.push(at..at + CAPABILITY_HEADER_LEN);
        match id {
            PciCapability::PowerManagement => denied.push(at + PowerControl::OFFSET..at + PowerControl::OFFSET + 2),
            PciCapability::Msi => {
                let control = MsiControl(read_16(f.addr, at + MsiControl::OFFSET));
                denied.push(at..at + control.capability_len());
            },
            PciCapability::Msix => denied.push(at..at + MsixControl::CAPABILITY_LEN),
            PciCapability::Vendor if f.vendor_id == VIRTIO_VENDOR && read_8(f.addr, at + VIRTIO_CAP_CFG_TYPE) == VIRTIO_PCI_CAP_PCI_CFG => {
                denied.push(at..at + VIRTIO_PCI_CFG_LEN)
            },
            _ => {},
        }
    }

    for (id, at) in extended_capabilities(f.addr) {
        denied.push(at..at + EXTENDED_CAPABILITY_HEADER_LEN);
        match id {
            ExtendedPciCapability::SrIov => denied.push(at..at + sriov::LEN),
            ExtendedPciCapability::ResizableBar | ExtendedPciCapability::VfResizableBar => {
                let control_at = at + ResizableBarControl::FIRST;
                if control_at + 4 > config_len(f.addr) {
                    denied.push(at..config_len(f.addr));
                    continue;
                }
                let control = ResizableBarControl(read_32(f.addr, control_at));
                denied.push(at..at + control.capability_len());
            },
            _ => {},
        }
    }
    denied
}

fn msix_holes(f: &PciFunction, bar: usize) -> Vec<Range<usize>> {
    let Some(cap) = find_capability(f.addr, PciCapability::Msix) else { return Vec::new() };
    let entries = MsixControl(read_16(f.addr, cap + MsixControl::OFFSET)).table_size();
    let regions = [(MsixLocation::TABLE, entries * msix_entry::LEN), (MsixLocation::PBA, entries.div_ceil(64) * 8)];
    let mut holes = Vec::new();
    for (register, len) in regions {
        let location = MsixLocation(read_32(f.addr, cap + register));
        if location.bar() == bar {
            let start = location.offset();
            holes.push(start & !(PAGE_SIZE_4K - 1)..(start + len).next_multiple_of(PAGE_SIZE_4K));
        }
    }
    holes
}

fn shares_page(f: &PciFunction, bar: &Bar) -> bool {
    let page = PAGE_SIZE_4K as u64;
    let (start, end) = (bar.base & !(page - 1), (bar.base + bar.size).next_multiple_of(page));
    pci::functions().iter().any(|other| {
        other.bars.iter().flatten().any(|b| {
            let same = other.addr == f.addr && b.base == bar.base;
            !same && b.kind != BarKind::Io && b.base != 0 && b.base < end && start < b.base + b.size
        })
    })
}

impl PciDevice {
    /// D0, upstream bridges on, memory decode on, bus mastering off
    pub async fn open(function: &'static PciFunction) -> Self {
        power_up(function).await;
        enable_upstream(function);
        let device = Self {
            function,
            config_len: config_len(function.addr),
            command: IrqTicketLock::new(()),
            write_denied: write_denied(function),
            device_control: find_capability(function.addr, PciCapability::PciExpress).map(|at| at + PcieDeviceControl::OFFSET),
            interrupts: IrqTicketLock::new(Interrupts::Unset),
            bar_cache: IrqTicketLock::new([None; 6]),
        };
        let has_memory = function.bars.iter().flatten().any(|bar| bar.kind != BarKind::Io && bar.base != 0);
        // the owner turns DMA on when it's ready, firmware sometimes leaves it on
        device.update_command(|command| {
            let command = command - Command::BUS_MASTER;
            if has_memory { command | Command::MEMORY } else { command }
        });
        device
    }

    pub fn config_len(&self) -> u16 { self.config_len }

    pub fn msix_vectors(&self) -> u32 {
        let addr = self.function.addr;
        find_capability(addr, PciCapability::Msix).map_or(0, |at| MsixControl(read_16(addr, at + MsixControl::OFFSET)).table_size() as u32)
    }

    pub fn msi_vectors(&self) -> u32 {
        let addr = self.function.addr;
        find_capability(addr, PciCapability::Msi).map_or(0, |at| MsiControl(read_16(addr, at + MsiControl::OFFSET)).capable_vectors())
    }

    fn update_command(&self, update: impl FnOnce(Command) -> Command) {
        let _guard = self.command.lock();
        let addr = self.function.addr;
        let current = Command(read_16(addr, header::COMMAND));
        write_16(addr, header::COMMAND, update(current).bits());
    }

    pub fn set_bus_master(&self, enabled: bool) {
        self.update_command(|command| if enabled { command | Command::BUS_MASTER } else { command - Command::BUS_MASTER });
        let _ = read_16(self.function.addr, header::COMMAND);
    }

    pub fn read(&self, offset: usize, len: usize) -> Result<Vec<u8>, PciError> {
        let end = offset.checked_add(len).filter(|&end| end <= usize::from(self.config_len)).ok_or(PciError::InvalidArgument)?;
        let addr = self.function.addr;
        if matches!(len, 1 | 2 | 4) && offset % len == 0 {
            let at = offset as u16;
            let value = match len {
                1 => u32::from(read_8(addr, at)),
                2 => u32::from(read_16(addr, at)),
                _ => read_32(addr, at),
            };
            return Ok(value.to_le_bytes()[..len].to_vec());
        }
        let first = offset & !3;
        let mut bytes = Vec::with_capacity(end - first + 4);
        for dword in (first..end).step_by(4) {
            bytes.extend_from_slice(&read_32(addr, dword as u16).to_le_bytes());
        }
        Ok(bytes[offset - first..end - first].to_vec())
    }

    fn write_allowed(&self, offset: u16, len: u16, value: u32) -> bool {
        let end = offset + len;
        if self.write_denied.iter().any(|r| offset < r.end && r.start < end) {
            return false;
        }
        if let Some(control) = self.device_control {
            let bit = i32::from(control) * 8 + i32::from(PcieDeviceControl::INITIATE_FLR_BIT) - i32::from(offset) * 8;
            if (0..i32::from(len) * 8).contains(&bit) && (value >> bit) & 1 != 0 {
                return false;
            }
        }
        true
    }

    pub fn write(&self, offset: usize, bytes: &[u8]) -> Result<(), PciError> {
        let len = bytes.len();
        let in_range = offset.checked_add(len).is_some_and(|end| end <= usize::from(self.config_len));
        if !matches!(len, 1 | 2 | 4) || offset % len != 0 || !in_range {
            return Err(PciError::InvalidArgument);
        }
        let mut word = [0u8; 4];
        word[..len].copy_from_slice(bytes);
        let (offset, value) = (offset as u16, u32::from_le_bytes(word));
        if !self.write_allowed(offset, len as u16, value) {
            return Err(PciError::Denied);
        }
        let addr = self.function.addr;
        match len {
            1 => write_8(addr, offset, value as u8),
            2 => write_16(addr, offset, value as u16),
            _ => write_32(addr, offset, value),
        }
        Ok(())
    }

    pub fn bar_window(&self, index: usize, cache: BarCache) -> Result<BarWindow, PciError> {
        let f = self.function;
        let bar = f.bars.get(index).copied().flatten().ok_or(PciError::InvalidArgument)?;
        if bar.kind == BarKind::Io || bar.base == 0 || bar.base % PAGE_SIZE_4K as u64 != 0 {
            return Err(PciError::InvalidArgument);
        }
        if cache == BarCache::WriteCombining && !bar.prefetchable {
            return Err(PciError::InvalidArgument);
        }
        if shares_page(f, &bar) {
            return Err(PciError::Denied);
        }
        let mut types = self.bar_cache.lock();
        match types[index] {
            Some(fixed) if fixed != cache => return Err(PciError::Busy),
            _ => types[index] = Some(cache),
        }
        Ok(BarWindow { base: bar.base, size: bar.size, holes: msix_holes(f, index) })
    }

    pub fn configure_msix(&self) -> Result<usize, PciError> {
        let mut interrupts = self.interrupts.lock();
        if interrupts.in_use() {
            return Err(PciError::Busy);
        }
        interrupts.shut_down();
        let table = MsixTable::locate(self.function).ok_or(PciError::Unsupported)?;
        self.update_command(|command| command | Command::INTX_DISABLE);
        table.enable();
        let entries = table.len();
        *interrupts = Interrupts::Msix { table, claimed: vec![0; entries.div_ceil(64)] };
        Ok(entries)
    }

    pub fn configure_msi(&self, vectors: u32, affinity: Affinity) -> Result<usize, PciError> {
        if vectors == 0 {
            return Err(PciError::InvalidArgument);
        }
        let mut interrupts = self.interrupts.lock();
        if interrupts.in_use() {
            return Err(PciError::Busy);
        }
        interrupts.shut_down();
        let msi = MsiCapability::locate(self.function).ok_or(PciError::Unsupported)?;
        let want = vectors.min(32).next_power_of_two().min(msi.capable_vectors()) as u8;
        let block = allocate(want, 1, affinity).map_err(|()| PciError::NoVectors)?;
        self.update_command(|command| command | Command::INTX_DISABLE);
        if msi.enable(&block).is_err() {
            free(block);
            return Err(PciError::Unsupported);
        }
        let granted = usize::from(block.count);
        *interrupts = Interrupts::Msi { msi, block, claimed: 0 };
        Ok(granted)
    }

    pub(crate) fn claim_interrupt(&self, index: usize, affinity: Affinity) -> Result<InterruptTarget, PciError> {
        match &mut *self.interrupts.lock() {
            Interrupts::Unset => Err(PciError::InvalidArgument),
            Interrupts::Msix { table, claimed } => {
                if index >= table.len() {
                    return Err(PciError::InvalidArgument);
                }
                let (word, bit) = (index / 64, 1u64 << (index % 64));
                if claimed[word] & bit != 0 {
                    return Err(PciError::Busy);
                }
                claimed[word] |= bit;
                Ok(InterruptTarget::Allocate(affinity))
            },
            Interrupts::Msi { block, claimed, .. } => {
                if index >= usize::from(block.count) {
                    return Err(PciError::InvalidArgument);
                }
                let on_block_core = match affinity {
                    Affinity::Any => true,
                    Affinity::Core(core) => core == block.core,
                };
                if !on_block_core {
                    return Err(PciError::InvalidArgument);
                }
                let bit = 1u32 << index;
                if *claimed & bit != 0 {
                    return Err(PciError::Busy);
                }
                *claimed |= bit;
                Ok(InterruptTarget::Fixed { core: block.core, vector: block.base + index as u8 })
            },
        }
    }

    pub(crate) fn release_interrupt(&self, index: usize) {
        match &mut *self.interrupts.lock() {
            Interrupts::Unset => {},
            Interrupts::Msix { claimed, .. } => claimed[index / 64] &= !(1u64 << (index % 64)),
            Interrupts::Msi { claimed, .. } => *claimed &= !(1u32 << index),
        }
    }

    pub(crate) fn route_interrupt(&self, index: usize, core: u32, vector: u8) -> Result<(), PciError> {
        match &*self.interrupts.lock() {
            Interrupts::Msix { table, .. } => table.program(index, core, vector).map_err(|()| PciError::InvalidArgument),
            Interrupts::Msi { msi, .. } => {
                msi.unmask(index);
                Ok(())
            },
            Interrupts::Unset => Err(PciError::InvalidArgument),
        }
    }

    pub(crate) fn mask_interrupt(&self, index: usize) {
        match &*self.interrupts.lock() {
            Interrupts::Msix { table, .. } => table.mask(index),
            Interrupts::Msi { msi, .. } => msi.mask(index),
            Interrupts::Unset => {},
        }
    }

    pub fn shut_down_interrupts(&self) { self.interrupts.lock().shut_down() }
}
