use vdriver::mmio::Mmio;
use vlink::control::NetworkStats;

use crate::regs::*;

#[derive(Debug, Default, Clone, Copy)]
pub struct SoftCounters {
    pub rx_packets: u64,
    pub rx_bytes: u64,
    pub rx_errors: u64,
    pub rx_length_errors: u64,
    pub tx_packets: u64,
    pub tx_bytes: u64,
    pub tx_dropped: u64,
}

macro_rules! hw_counters {
    (
        single { $($(#[$meta:meta])* $field:ident: $reg:ident,)* }
        pair { $($(#[$pair_meta:meta])* $pair:ident: $low:ident / $high:ident,)* }
    ) => {
        #[derive(Debug, Default, Clone, Copy)]
        pub struct HwCounters {
            $($(#[$meta])* pub $field: u64,)*
            $($(#[$pair_meta])* pub $pair: u64,)*
        }

        impl HwCounters {
            pub fn accumulate(&mut self, mmio: &Mmio) {
                $(self.$field += u64::from(mmio.read($reg));)*
                $(
                    let low = u64::from(mmio.read($low));
                    let high = u64::from(mmio.read($high));
                    self.$pair += (high << 32) | low;
                )*
            }
        }
    };
}

hw_counters! {
    single {
        /// CRC errors
        crcerrs: CRCERRS,
        /// alignment errors
        algnerrc: ALGNERRC,
        /// RX_ER asserted during reception
        rxerrc: RXERRC,
        /// dropped for lack of a free descriptor or FIFO space
        mpc: MPC,
        /// sent after exactly one collision (half duplex only)
        scc: SCC,
        /// abandoned after 16 collisions (half duplex only)
        ecol: ECOL,
        /// sent after 2 to 15 collisions (half duplex only)
        mcc: MCC,
        /// late collisions (half duplex only)
        latecol: LATECOL,
        /// total collisions (half duplex only)
        colc: COLC,
        /// deferred
        dc: DC,
        /// sent without carrier sense (half duplex only)
        tncrs: TNCRS,
        /// carrier extension errors
        cexterr: CEXTERR,
        /// length errors
        rlec: RLEC,
        xonrxc: XONRXC,
        xontxc: XONTXC,
        xoffrxc: XOFFRXC,
        xofftxc: XOFFTXC,
        /// unsupported flow control frames
        fcruc: FCRUC,
        prc64: PRC64,
        prc127: PRC127,
        prc255: PRC255,
        prc511: PRC511,
        prc1023: PRC1023,
        prc1522: PRC1522,
        /// good frames received
        gprc: GPRC,
        /// broadcast received
        bprc: BPRC,
        /// multicast received
        mprc: MPRC,
        /// good frames sent
        gptc: GPTC,
        /// receive descriptors exhausted (frame may still have fit in the FIFO)
        rnbc: RNBC,
        /// undersize
        ruc: RUC,
        /// fragments
        rfc: RFC,
        /// oversize
        roc: ROC,
        /// jabber
        rjc: RJC,
        /// passed the management filters
        mngprc: MNGPRC,
        /// management frames dropped because management FIFO full or over 200 bytes
        mpdc: MPDC,
        /// sent from SMBus or the ASF function
        mngptc: MNGPTC,
        /// all frames received
        tpr: TPR,
        /// all frames sent
        tpt: TPT,
        ptc64: PTC64,
        ptc127: PTC127,
        ptc255: PTC255,
        ptc511: PTC511,
        ptc1023: PTC1023,
        ptc1522: PTC1522,
        /// multicast sent
        mptc: MPTC,
        /// broadcast sent
        bptc: BPTC,
        /// TSO contexts sent
        tsctc: TSCTC,
        /// TSO context failures
        tsctfc: TSCTFC,
        /// interrupt assertions
        iac: IAC,
    }
    pair {
        /// good octets received
        gorc: GORCL / GORCH,
        /// good octets sent
        gotc: GOTCL / GOTCH,
        /// total octets received
        tor: TORL / TORH,
        /// total octets sent
        tot: TOTL / TOTH,
    }
}

impl HwCounters {
    /// the single place that says which counter feeds which generic field
    pub fn network_stats(&self, soft: &SoftCounters) -> NetworkStats {
        let rx_length_errors = soft.rx_length_errors + self.ruc + self.roc;
        NetworkStats {
            rx_packets: soft.rx_packets,
            rx_bytes: soft.rx_bytes,
            rx_missed: self.mpc,
            rx_errors: soft.rx_errors + rx_length_errors + self.crcerrs + self.algnerrc + self.rxerrc + self.cexterr,
            rx_crc_errors: self.crcerrs,
            rx_length_errors,
            rx_multicast: self.mprc,
            tx_packets: soft.tx_packets,
            tx_bytes: soft.tx_bytes,
            tx_dropped: soft.tx_dropped,
            tx_errors: self.ecol + self.latecol,
            collisions: self.colc,
        }
    }
}
