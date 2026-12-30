mod regs;

use vdriver::mmio::Mmio;
use vespertine_abi::{
    DeviceCache,
    ResourceKind,
};
use vespertine_hw::pci::{
    config::ConfigSpace,
    regs::header,
};
use vstd::log::SystemLog;
use vstd::{
    Error,
    StdResult,
};

const VENDOR_ID: u16 = 0x10ec;
const DEVICE_ID: u16 = 0x8168;

const MMIO_BAR: u32 = 2;

fn main() {
    let log = SystemLog::connect();

    if let Err(error) = run(&log) {
        let _ = log.error(&error.to_string());
        std::process::exit(1);
    }
}

fn run(log: &SystemLog) -> StdResult<()> {
    let device = vdriver::take_device()?;
    let info = device.info()?;

    let vendor = device.read_u16(header::VENDOR_ID)?;
    let product = device.read_u16(header::DEVICE_ID)?;
    let revision = device.read_u8(header::REVISION_ID)?;

    log.info(&format!("PCI {vendor:04x}:{product:04x} rev {revision:02x}"))?;

    if vendor != VENDOR_ID || product != DEVICE_ID {
        return Err(Error::not_found(format!("unsupported PCI device {vendor:04x}:{product:04x}")));
    }

    for (index, resource) in info.resources.iter().enumerate() {
        let kind = match resource.kind {
            ResourceKind::ABSENT => continue,
            ResourceKind::MEMORY => "memory",
            ResourceKind::IO => "I/O",
            _ => "unknown",
        };
        log.info(&format!("BAR{index}: {kind}, {} bytes", resource.size))?;
    }

    log.info(&format!("{} MSI vectors, {} MSI-X vectors", info.msi_vectors, info.msix_vectors))?;

    let bar = &info.resources[MMIO_BAR as usize];

    if bar.kind != ResourceKind::MEMORY || bar.size < 4096 {
        return Err(Error::io("missing or undersized MMIO BAR2".into()));
    }

    let mmio = Mmio::new(&device, MMIO_BAR, DeviceCache::Uncached)?;
    let tx_config = mmio.read(regs::TX_CONFIG);
    if tx_config == u32::MAX {
        return Err(Error::io("MMIO read failed".into()));
    }

    let xid = regs::xid(tx_config);
    log.info(&format!("TxConfig={tx_config:#010x}, XID={xid:#05x}"))?;

    if !regs::is_rtl8111h(xid) { return Err(Error::not_found(format!("unsupported Realtek XID {xid:#05x}"))); }

    log.info("RTL8168H/RTL8111H detected")?;

    Ok(())
}
