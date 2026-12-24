use alloc::collections::btree_map::BTreeMap;
use alloc::vec::Vec;

use vespertine_hw::pci::regs::{
    BarRegister,
    BaseClass,
    Command,
    HeaderLayout,
    HeaderType,
    MemoryBarType,
    PciCapability,
    PcieFlags,
    PciePortType,
    header,
    type0,
    type1,
    type2,
};

use crate::drivers::pci::{
    PciAddress,
    config,
};
use crate::klogln;

#[derive(Debug, Clone, Copy)]
pub struct PciFunction {
    pub addr: PciAddress,
    pub parent: Option<PciAddress>,
    pub vendor_id: u16,
    pub device_id: u16,
    pub class: u8,
    pub subclass: u8,
    pub prog_if: u8,
    pub revision: u8,
    pub kind: FunctionKind,
    pub bars: [Option<Bar>; 6],
}

#[derive(Debug, Clone, Copy)]
pub enum FunctionKind {
    Endpoint { subsystem_vendor: u16, subsystem_id: u16 },
    Bridge { secondary: u8, subordinate: u8 },
    CardBus,
}

#[derive(Default)]
struct BusSet([u64; 4]);

impl BusSet {
    fn insert(&mut self, bus: u8) -> bool {
        let (word, bit) = (bus as usize / 64, 1 << (bus % 64));
        let fresh = self.0[word] & bit == 0;
        self.0[word] |= bit;
        fresh
    }

    fn contains(&self, bus: u8) -> bool { self.0[bus as usize / 64] & (1 << (bus % 64)) != 0 }
}

struct Pending {
    bus: u8,
    parent: Option<PciAddress>,
    only_device_0: bool,
}

pub fn enumerate() -> Vec<PciFunction> {
    let mut found = Vec::new();
    let mut visited: BTreeMap<u16, BusSet> = BTreeMap::new();
    for segment in config::segments() {
        let visited = visited.entry(segment.id).or_default();
        let mut pending = Vec::new();
        let start = *segment.buses.start();
        if !visited.contains(start) {
            pending.push(Pending { bus: start, parent: None, only_device_0: false });
            walk(segment.id, &mut pending, visited, &mut found);
        }

        // peer bus sweep like linux to find host bridges only AML can name
        for bus in segment.buses.clone() {
            if !visited.contains(bus) && bus_populated(segment.id, bus) {
                pending.push(Pending { bus, parent: None, only_device_0: false });
                walk(segment.id, &mut pending, visited, &mut found);
            }
        }
    }
    found
}

fn walk(segment: u16, pending: &mut Vec<Pending>, visited: &mut BusSet, found: &mut Vec<PciFunction>) {
    while let Some(Pending { bus, parent, only_device_0 }) = pending.pop() {
        if !visited.insert(bus) {
            klogln!(Warn, "PCI", "Bus {segment:04x}:{bus:02x} reached twice, firmware bus numbers overlap");
            continue;
        }
        for device in 0..if only_device_0 { 1 } else { 32 } {
            let first = PciAddress { segment, bus, device, function: 0 };
            if !present(first) {
                continue;
            }
            let functions = if HeaderType(config::read_8(first, header::HEADER_TYPE)).multi_function() { 8 } else { 1 };
            for function in 0..functions {
                let addr = PciAddress { function, ..first };
                let Some(f) = probe(addr, parent) else { continue };
                if let FunctionKind::Bridge { secondary, subordinate } = f.kind {
                    if secondary > bus && subordinate >= secondary {
                        pending.push(Pending { bus: secondary, parent: Some(addr), only_device_0: is_downstream_port(addr) });
                    } else {
                        klogln!(Warn, "PCI", "Bridge {addr} has unassigned bus numbers ({secondary:02x}-{subordinate:02x})");
                    }
                }
                found.push(f);
            }
        }
    }
}

fn present(addr: PciAddress) -> bool { !matches!(config::read_16(addr, header::VENDOR_ID), 0xFFFF | 0x0000) }

fn bus_populated(segment: u16, bus: u8) -> bool { (0..32).any(|device| present(PciAddress { segment, bus, device, function: 0 })) }

const HOST_BRIDGE_SUBCLASS: u8 = 0x00;

fn probe(addr: PciAddress, parent: Option<PciAddress>) -> Option<PciFunction> {
    if !present(addr) {
        return None;
    }
    let id = config::read_32(addr, header::VENDOR_ID);
    let class = config::read_32(addr, header::REVISION_ID);
    let (kind, bar_count) = match HeaderType(config::read_8(addr, header::HEADER_TYPE)).layout() {
        HeaderLayout::Endpoint => {
            let s = config::read_32(addr, type0::SUBSYSTEM_VENDOR_ID);
            (FunctionKind::Endpoint { subsystem_vendor: s as u16, subsystem_id: (s >> 16) as u16 }, type0::BAR_COUNT)
        },
        HeaderLayout::Bridge => {
            let b = config::read_32(addr, type1::PRIMARY_BUS);
            (FunctionKind::Bridge { secondary: (b >> 8) as u8, subordinate: (b >> 16) as u8 }, type1::BAR_COUNT)
        },
        HeaderLayout::CardBus => (FunctionKind::CardBus, type2::BAR_COUNT),
        HeaderLayout::Other(other) => {
            klogln!(Warn, "PCI", "{addr}: unknown header type {other:#x}");
            return None;
        },
    };
    let (base_class, subclass) = ((class >> 24) as u8, (class >> 16) as u8);
    let host_bridge = BaseClass::from(base_class) == BaseClass::Bridge && subclass == HOST_BRIDGE_SUBCLASS;
    let bars = read_bars(addr, bar_count, host_bridge);
    Some(PciFunction {
        addr,
        parent,
        kind,
        vendor_id: id as u16,
        device_id: (id >> 16) as u16,
        class: base_class,
        subclass,
        prog_if: (class >> 8) as u8,
        revision: class as u8,
        bars,
    })
}

fn is_downstream_port(bridge: PciAddress) -> bool {
    config::find_capability(bridge, PciCapability::PciExpress).is_some_and(|at| {
        let flags = PcieFlags(config::read_16(bridge, at + PcieFlags::OFFSET));
        matches!(flags.port_type(), PciePortType::RootPort | PciePortType::DownstreamPort)
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BarKind {
    Mem32,
    Mem64,
    Io,
}

#[derive(Debug, Clone, Copy)]
pub struct Bar {
    pub kind: BarKind,
    pub prefetchable: bool,
    pub base: u64, // 0 means firmware left it unassigned
    pub size: u64,
}

const COMMAND: u16 = 0x04;
const DECODE: u16 = 0b11; // I/O space | memory space

fn read_bars(addr: PciAddress, count: usize, host_bridge: bool) -> [Option<Bar>; 6] {
    let mut bars = [None; 6];
    let command = Command(config::read_16(addr, header::COMMAND));
    if !host_bridge {
        config::write_16(addr, header::COMMAND, (command - (Command::IO | Command::MEMORY)).bits());
    }
    let mut n = 0;
    while n < count {
        let offset = header::BAR0 + 4 * n as u16;
        let low = config::read_32(addr, offset);
        let register = BarRegister(low);
        let low_mask = size_probe(addr, offset, low);
        if register.is_io() {
            let mask = u64::from(low_mask & !0x3);
            if mask != 0 {
                let base = u64::from(register.io_base());
                bars[n] = Some(Bar { kind: BarKind::Io, prefetchable: false, base, size: lowest_bit(mask) });
            }
            n += 1;
            continue;
        }
        let wide = register.memory_type() == MemoryBarType::Bits64;
        let mut base = u64::from(register.memory_base());
        let mut mask = u64::from(low_mask & !0xF);
        if wide {
            if n + 1 >= count {
                break; // a 64-bit BAR in the last slot is malformed
            }
            let high = config::read_32(addr, offset + 4);
            base |= u64::from(high) << 32;
            mask |= u64::from(size_probe(addr, offset + 4, high)) << 32;
        }
        if mask != 0 {
            let kind = if wide { BarKind::Mem64 } else { BarKind::Mem32 };
            bars[n] = Some(Bar { kind, prefetchable: register.prefetchable(), base, size: lowest_bit(mask) });
        }
        n += if wide { 2 } else { 1 };
    }
    if !host_bridge {
        config::write_16(addr, header::COMMAND, command.bits());
    }
    bars
}

fn size_probe(addr: PciAddress, offset: u16, original: u32) -> u32 {
    config::write_32(addr, offset, u32::MAX);
    let mask = config::read_32(addr, offset);
    config::write_32(addr, offset, original);
    mask
}

fn lowest_bit(mask: u64) -> u64 { mask & mask.wrapping_neg() }
