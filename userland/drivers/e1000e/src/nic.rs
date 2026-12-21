use alloc::{format, rc::Rc};
use vasync::Handle;
use vdriver::{mmio::Mmio, network::NetworkStats};
use vespertine_abi::{DeviceCache, ResourceKind};
use vstd::{Error, StdResult, device::Device, log::SystemLog, misc::scaled_filesize, time::Time};

use crate::{regs::*, rx::RxRing, stats::{HwCounters, SoftCounters}, tx::TxRing};

/// interrupt ceiling: 976 x 256 ns = 250 us between interrupts, within the datasheet's suggested 651-5580
const INTERRUPTS_PER_SECOND: u32 = 4000;
const ITR_INTERVAL: u32 = 1_000_000_000 / (256 * INTERRUPTS_PER_SECOND);

pub struct Nic {
    log: Rc<SystemLog>,
    pub mmio: Mmio,
    pub mac_address: MacAddress,
    pub link_state: Option<Link>,
    pub rx: RxRing,
    pub tx: TxRing,
    soft: SoftCounters,
    hw: HwCounters,
    pub device: Device,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct Link {
    pub speed: Speed,
    pub duplex: Duplex,
}

impl Nic {
    pub async fn create(log: Rc<SystemLog>, handle: &Handle) -> StdResult<Self> {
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
        let tx = TxRing::new(&dev)?;
        
        let mut nic = Self {
            log,
            mmio,
            mac_address: MacAddress([0; 6]),
            link_state: None,
            rx,
            tx,
            soft: SoftCounters::default(),
            hw: HwCounters::default(),
            device: dev,
        };
        nic.reset(handle).await?;
        nic.configure()?;
        Ok(nic)
    }

    pub fn accumulate_stats(&mut self) {
        self.hw.accumulate(&self.mmio);
    }

    pub fn stats(&mut self) -> NetworkStats {
        self.tx.reclaim(&mut self.soft);
        self.accumulate_stats();
        self.hw.network_stats(&self.soft)
    }

    pub async fn reset(&mut self, handle: &Handle) -> StdResult<()> {
        self.mmio.write(IMC, u32::MAX);
        self.mmio.write(RCTL, 0);
        self.mmio.write(TCTL, Tctl::PSP.bits());
        let _ = self.mmio.read(STATUS);
        Time::sleep_ms(10)?;

        self.mmio.set_bits(CTRL, Ctrl::GIO_MASTER_DISABLE.bits());
        self.mmio.poll(handle, STATUS, 100_000, 80_000_000, |reg| (reg & Status::GIO_MASTER_ENABLE.bits()) == 0).await
            .map_err(|error| error.context("could not disable GIO"))?;

        self.mmio.set_bits(CTRL, Ctrl::RST.bits());
        Time::sleep_ms(1)?;

        self.mmio.poll(handle, CTRL, 1_000_000, 50 * 1_000_000, |ctrl| ctrl & Ctrl::RST.bits() == 0).await
            .map_err(|error| error.context("reset didn't complete"))?;
        self.mmio.poll(handle, EEC, 1_000_000, 50 * 1_000_000, |eecd| eecd & Eec::AUTO_RD.bits() != 0).await
            .map_err(|error| error.context("NVM auto-read didn't complete"))?;

        self.mmio.write(IMC, u32::MAX);
        let _ = self.mmio.read(ICR);
        self.log.info("device reset")?;
        Ok(())
    }

    pub fn configure(&mut self) -> StdResult<()> {
        self.mmio.set_bits(CTRL_EXT, CtrlExt::DRV_LOAD.bits());

        // reserved bit that must be set during init according to datasheet
        self.mmio.set_bits(GCR, Gcr::RESERVED_22.bits());

        let set = Ctrl::SLU;
        let clear = Ctrl::ASDE | Ctrl::RESERVED_7 | Ctrl::FRCSPD | Ctrl::FRCDPLX;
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
        self.rx.program(&self.mmio)?;
        self.tx.program(&self.mmio)?;
        Ok(())
    }

    pub fn unmask(&mut self, interrupt_cause: Cause) {
        let _ = self.mmio.read(ICR);
        self.mmio.write(IMS, interrupt_cause.bits());
    }

    pub fn start(&mut self) {
        self.mmio.write(ITR, ITR_INTERVAL);
        self.rx.enable(&self.mmio);
        self.unmask(Cause::LSC | Cause::RXT0 | Cause::RXDMT0 | Cause::RXO);
    }

    pub fn update_link(&mut self) -> StdResult<()> {
        let status = Status(self.mmio.read(STATUS));
        let state = status.contains(Status::LU).then(|| Link { speed: status.speed(), duplex: status.duplex() });
        if self.link_state == state { return Ok(()) };
        self.link_state = state;
        match state {
            Some(link) => {
                self.log.info(&format!("link up: {}, {}", link.speed, link.duplex))?;
                let clear = Tctl::CT_COLD_MASK;
                let set = (Tctl::EN | Tctl::PSP | Tctl::collision(link.duplex)).bits();
                self.mmio.modify(TCTL, |t| (t & !clear) | set);
            },
            None => {
                let stats = self.stats();
                self.mmio.clear_bits(TCTL, Tctl::EN.bits());
                self.log.info(&format!("link down; {stats:?}"))?;
            },
        };
        Ok(())
    }

    pub fn handle_interrupt(&mut self) -> StdResult<()> {
        let cause = Cause(self.mmio.read(ICR));
        if cause.contains(Cause::LSC) { self.update_link()? };
        if cause.contains(Cause::RXT0) || cause.contains(Cause::RXDMT0) || cause.contains(Cause::RXO) {
            let log = &self.log;
            self.rx.poll(&self.mmio, &mut self.soft, |frame| {
                let _ = match frame.get(12..14) {
                    Some(&[hi, lo]) => {
                        let ethertype = u16::from_be_bytes([hi, lo]);
                        match (ethertype, frame.get(20..22), frame.get(22..28)) {
                            (0x0806, Some(&[oh, ol]), Some(sender)) => {
                                let mut mac = [0u8; 6];
                                mac.copy_from_slice(sender);
                                log.info(&format!("rx: ARP op {} from {}", u16::from_be_bytes([oh, ol]), MacAddress(mac)))
                            },
                            _ => log.info(&format!("rx: {} bytes, ethertype {ethertype:#06x}", frame.len())),
                        }
                    },
                    _ => log.warn(&format!("rx: {}-byte runt", frame.len())),
                };
            })
        }
        Ok(())
    }

    pub fn send(&mut self, frame: &[u8]) -> StdResult<()> {
        self.tx.send(&self.mmio, &mut self.soft, frame)
    }
}

impl Drop for Nic {
    fn drop(&mut self) {
        self.mmio.write(IMC, u32::MAX);
        self.mmio.write(RCTL, 0);
        self.mmio.write(TCTL, Tctl::PSP.bits());
        self.mmio.clear_bits(CTRL_EXT, CtrlExt::DRV_LOAD.bits());
    }
}
