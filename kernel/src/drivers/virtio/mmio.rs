use alloc::vec::Vec;
use core::ptr::null_mut;

use crate::drivers::pci::config::{capabilities, read_8, read_32};
use crate::drivers::pci::enumerate::{Bar, BarKind};
use vespertine_hw::pci::regs::PciCapability;
use crate::drivers::pci::{
    self, PciAddress, PciFunction,
};
use crate::memory::{
    hal_map_mmio,
};

#[derive(Debug)]
pub struct VirtioCapability {
    pub cfg_type: u8,
    pub bar_idx: u8,
    pub bar_offset: u32,
    pub bar_len: u32,
    pub notify_off_multiplier: u32,
}

#[derive(Debug)]
pub struct VirtioBlockDriver {
    pub function: &'static PciFunction,
    pub common_cfg: *mut VirtioCommonCfg,
    pub notify_base: *mut u8,
    pub notify_off_multiplier: u32,
    pub isr_cfg: *mut u8,
    pub device_cfg: *mut u8,
}

#[repr(C, packed)]
pub struct VirtioCommonCfg {
    pub dev_feature_select: u32,
    pub dev_feature: u32,
    pub driv_feature_select: u32,
    pub driv_feature: u32,
    pub config_msix_vector: u16,
    pub num_queues: u16,
    pub device_status: u8,
    pub config_gen: u8,
    pub queue_select: u16,
    pub queue_size: u16,
    pub queue_msix_vector: u16,
    pub queue_enable: u16,
    pub queue_notify_off: u16,
    pub queue_desc: u64,
    pub queue_driver: u64,
    pub queue_device: u64,
}

pub fn init_virtio() -> Option<VirtioBlockDriver> {
    let function = pci::find(0x1AF4, 0x1042)?;
    let mut common_cfg = null_mut();
    let mut notify_base = null_mut();
    let mut notify_off_multiplier = 0;
    let mut isr_cfg = null_mut();
    let mut device_cfg = null_mut();

    let mut mapped_bars = [0; 6];
    for cap in virtio_capabilities(function.addr) {
        let Some(Bar { kind: BarKind::Mem32 | BarKind::Mem64, base, size, .. }) =
            function.bars.get(cap.bar_idx as usize).copied().flatten()
        else {
            continue;
        };
        let len = u64::from(cap.bar_len.max(1));
        if base == 0 || u64::from(cap.bar_offset) + len > size {
            continue;
        }
        let block_virt = hal_map_mmio(base + u64::from(cap.bar_offset), len as usize)? as u64;
        match cap.cfg_type {
            1 => common_cfg = block_virt as *mut VirtioCommonCfg,
            2 => {
                notify_base = block_virt as *mut u8;
                notify_off_multiplier = cap.notify_off_multiplier;
            },
            3 => isr_cfg = block_virt as *mut u8,
            4 => device_cfg = block_virt as *mut u8,
            _ => {},
        }
    }

    if common_cfg.is_null() || notify_base.is_null() || isr_cfg.is_null() || device_cfg.is_null() {
        return None;
    }

    Some(VirtioBlockDriver {
        function,
        common_cfg,
        notify_base,
        notify_off_multiplier,
        isr_cfg,
        device_cfg,
    })
}

fn virtio_capabilities(addr: PciAddress) -> impl Iterator<Item = VirtioCapability> {
    capabilities(addr).filter(|&(id, _)| id == PciCapability::Vendor).map(move |(_, at)| {
        let cfg_type = read_8(addr, at + 3);
        VirtioCapability {
            cfg_type,
            bar_idx: read_8(addr, at + 4),
            bar_offset: read_32(addr, at + 8),
            bar_len: read_32(addr, at + 12),
            notify_off_multiplier: if cfg_type == 2 { read_32(addr, at + 16) } else { 0 },
        }
    })
}
