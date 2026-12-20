use alloc::format;
use vdriver::mmio::Mmio;
use vespertine_abi::{DeviceCache, ResourceKind};
use vstd::{Error, StdResult, device::Device, log::SystemLog, misc::scaled_filesize, time::Time};

use crate::{regs::*, rx::RxRing};

pub struct Nic<'a> {
    log: &'a SystemLog,
    pub device: Device,
    pub mmio: Mmio,
    pub mac_address: MacAddress,
    pub link_state: Option<Link>,
    pub rx: RxRing,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct Link {
    pub speed: Speed,
    pub duplex: Duplex,
}

impl<'a> Nic<'a> {
    pub fn create(log: &'a SystemLog) -> StdResult<Self> {
        let dev = vdriver::take_device()?;
        let info = dev.info()?;
        for (i, resource) in info.resources.iter().enumerate() {
            match resource.kind {
                ResourceKind::ABSENT => {},
                ResourceKind::MEMORY => log.info(&format!("BAR{}: Memory, size: {}", i, scaled_filesize(resource.size as u128, 1024, 0)))?,
                ResourceKind::IO => log.info(&format!("BAR{}: I/O, size: {}", i, scaled_filesize(resource.size as u128, 1024, 0)))?,
                _ => log.warn("unknown resourcekind found")?,
            }
        }
        if info.msi_vectors > 0 { 
            log.info(&format!("{} MSI vectors", info.msi_vectors))?;
        } else {
            log.error("zero MSI vectors!")?;
            return Err(Error::not_found("no MSI vectors found".into()));
        }
        log.info(&format!("{} MSI-X vectors", info.msix_vectors))?;

        let mmio = Mmio::new(&dev, 0, DeviceCache::Uncached)?;
        let rx = RxRing::new(&dev)?;
        
        let mut nic = Self {
            log,
            device: dev,
            mmio,
            mac_address: MacAddress([0; 6]),
            link_state: None,
            rx,
        };
        nic.reset()?;
        nic.configure()?;
        Ok(nic)
    }

    pub fn reset(&mut self) -> StdResult<()> {
        self.mmio.write(IMC, u32::MAX);
        self.mmio.write(RCTL, 0);
        self.mmio.write(TCTL, Tctl::PSP.bits());
        let _ = self.mmio.read(STATUS);
        Time::sleep_ms(10)?;

        self.mmio.set_bits(CTRL, Ctrl::GIO_MASTER_DISABLE.bits());
        self.mmio.poll(STATUS, 100_000, 80_000_000, |reg| (reg & Status::GIO_MASTER_ENABLE.bits()) == 0)
            .map_err(|error| error.context("could not disable GIO"))?;

        self.mmio.set_bits(CTRL, Ctrl::RST.bits());
        Time::sleep_ms(1)?;

        self.mmio.poll(CTRL, 1_000_000, 50 * 1_000_000, |ctrl| ctrl & Ctrl::RST.bits() == 0)
            .map_err(|error| error.context("reset didn't complete"))?;
        self.mmio.poll(EEC, 1_000_000, 50 * 1_000_000, |eecd| eecd & Eec::AUTO_RD.bits() != 0)
            .map_err(|error| error.context("NVM auto-read didn't complete"))?;

        self.mmio.write(IMC, u32::MAX);
        let _ = self.mmio.read(ICR);
        self.log.info("device reset")?;
        Ok(())
    }

    pub fn configure(&mut self) -> StdResult<()> {
        self.mmio.set_bits(CTRL_EXT, CtrlExt::DRV_LOAD.bits());

        // reserved bit that must be set during init according to datasheet
        self.mmio.set_bits(GCR, 1 << 22);

        let set = Ctrl::SLU;
        let clear = Ctrl::ASDE | Ctrl::ILOS | Ctrl::FRCSPD | Ctrl::FRCDPLX;
        self.mmio.modify(CTRL, |old| (old | set.bits()) & !clear.bits());

        // not doing flow control
        self.mmio.write(FCAL, 0);
        self.mmio.write(FCAH, 0);
        self.mmio.write(FCT, 0);
        self.mmio.write(FCTTV, 0);

        let ral = self.mmio.read(RAL);
        let rah = self.mmio.read(RAH);
        self.mac_address = MacAddress::from_receive_address(ral, Rah(rah))
            .ok_or_else(|| Error::not_found("MAC address not set".into()))?;

        self.log.info(&format!("MAC Address: {}", self.mac_address))?;

        for i in 0..MTA_ENTRIES {
            self.mmio.write(MTA.at(i, 4), 0);
        }
        Ok(())
    }

    pub fn unmask(&mut self, interrupt_cause: Cause) {
        let _ = self.mmio.read(ICR);
        self.mmio.write(IMS, interrupt_cause.bits());
    }

    pub fn update_link(&mut self) -> StdResult<()> {
        let status = Status(self.mmio.read(STATUS));
        let state = status.contains(Status::LU).then(|| Link { speed: status.speed(), duplex: status.duplex() });
        if self.link_state == state { return Ok(()) };
        self.link_state = state;
        match state {
            Some(link) => self.log.info(&format!("link up: {}, {}", link.speed, link.duplex)),
            None => self.log.info("link down"),
        };
        Ok(())
    }

    pub fn handle_interrupt(&mut self) -> StdResult<()> {
        let cause = Cause(self.mmio.read(ICR));
        if cause.contains(Cause::LSC) { self.update_link()? };
        if cause.contains(Cause::RXT0) || cause.contains(Cause::RXDMT0) || cause.contains(Cause::RXO) {
            let log = self.log;
            self.rx.poll(&self.mmio, |frame| {
                let ethertype = u16::from_be_bytes([frame[12], frame[13]]);
                let _ = log.info(&format!("rx: {} bytes, ethertype {ethertype:#06x}", frame.len()));
            })
        }
        Ok(())
    }
}

impl Drop for Nic<'_> {
    fn drop(&mut self) {
        self.mmio.write(IMC, u32::MAX);
        self.mmio.write(RCTL, 0);
        self.mmio.write(TCTL, Tctl::PSP.bits());
        self.mmio.clear_bits(CTRL_EXT, CtrlExt::DRV_LOAD.bits());
    }
}
