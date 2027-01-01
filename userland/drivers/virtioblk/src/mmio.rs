use std::ptr::null_mut;

use vespertine_hw::blockdev::virtio::VirtioCommonCfg;
use vespertine_hw::pci::config::ConfigSpace;
use vespertine_hw::pci::regs::{
    PciCapability,
    type0,
};
use vstd::device::{
    Device,
    DeviceCache,
};
use vstd::vmo::MappedVmo;
use vstd::{
    Error,
    StdResult,
};

struct VirtioCapability {
    cfg_type: u8,
    bar_idx: u8,
    bar_offset: u32,
    bar_len: u32,
    notify_off_multiplier: u32,
}

pub struct VirtioBlockDriver {
    pub common_cfg: *mut VirtioCommonCfg,
    pub notify_base: *mut u8,
    pub notify_off_multiplier: u32,
    pub device_cfg: *mut u8,
    _bars: [Option<MappedVmo>; type0::BAR_COUNT],
    pub device: Device,
}

unsafe impl Send for VirtioBlockDriver {}
unsafe impl Sync for VirtioBlockDriver {}

fn virtio_capabilities(device: &Device) -> StdResult<Vec<VirtioCapability>> {
    let mut found = Vec::new();
    let mut at = u16::from(device.read_u8(type0::CAPABILITIES)? & 0xFC);
    let mut budget = 48;
    while at != 0 && budget != 0 {
        budget -= 1;
        let header = device.read_u16(at)?;
        if PciCapability::from(header as u8) == PciCapability::Vendor {
            let cfg_type = device.read_u8(at + 3)?;
            found.push(VirtioCapability {
                cfg_type,
                bar_idx: device.read_u8(at + 4)?,
                bar_offset: device.read_u32(at + 8)?,
                bar_len: device.read_u32(at + 12)?,
                notify_off_multiplier: if cfg_type == 2 { device.read_u32(at + 16)? } else { 0 },
            });
        }
        at = (header >> 8) & 0xFC;
    }
    Ok(found)
}

pub fn init_virtio(device: Device) -> StdResult<VirtioBlockDriver> {
    let mut bars = [const { None }; type0::BAR_COUNT];
    let mut common_cfg = null_mut();
    let mut notify_base = null_mut();
    let mut notify_off_multiplier = 0;
    let mut device_cfg = null_mut();

    for cap in virtio_capabilities(&device)? {
        if !matches!(cap.cfg_type, 1 | 2 | 4) {
            continue;
        }
        let Some(bar) = bars.get_mut(cap.bar_idx as usize) else { continue };
        if bar.is_none() {
            *bar = Some(device.map_resource(u32::from(cap.bar_idx), DeviceCache::Uncached)?);
        }
        let Some(mapping) = bar.as_ref() else { continue };
        if cap.bar_offset as usize + cap.bar_len as usize > mapping.len() {
            continue;
        }

        let block_virt = unsafe { mapping.as_ptr().add(cap.bar_offset as usize) };
        match cap.cfg_type {
            1 => common_cfg = block_virt as *mut VirtioCommonCfg,
            2 => {
                notify_base = block_virt;
                notify_off_multiplier = cap.notify_off_multiplier;
            },
            _ => device_cfg = block_virt,
        }
    }

    if common_cfg.is_null() || notify_base.is_null() || device_cfg.is_null() {
        return Err(Error::io("missing a virtio capability".into()));
    }
    Ok(VirtioBlockDriver { common_cfg, notify_base, notify_off_multiplier, device_cfg, _bars: bars, device })
}
