use alloc::sync::Arc;
use core::hint::spin_loop;

use hal::io::{
    inb,
    outb,
};

use crate::executor::Executor;
use crate::object::invoke::InvocationError;
use crate::object::ipc::socket::SocketEndpoint;
use crate::sync::IrqTicketLock;

//////////////
/// DRIVER ///
//////////////

const PORT: u16 = 0x3f8;
const LINE_STATUS: u16 = PORT + 5;
const TRANSMIT_EMPTY: u8 = 0x20;

pub fn init_serial() {
    unsafe {
        outb(PORT + 1, 0x00); // disable all interrupts
        outb(PORT + 3, 0x80); // enable dlab (set baud rate divisor)
        outb(PORT + 0, 0x03); // set divisor to 3 (lo byte) 38400 baud
        outb(PORT + 1, 0x00); //                  (hi byte)
        outb(PORT + 3, 0x03); // 8 bits, no parity, one stop bit
        outb(PORT + 2, 0xC7); // enable FIFO, clear them, with 14 byte threshold
        outb(PORT + 4, 0x0B); // IRQs enabled, RTS/DSR set
    }
}

static TX_LOCK: IrqTicketLock<()> = IrqTicketLock::new(());

pub struct SerialTx(());

impl SerialTx {
    pub fn write_bytes(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            unsafe {
                while inb(LINE_STATUS) & TRANSMIT_EMPTY == 0 {
                    spin_loop();
                }
                outb(PORT, byte);
            }
        }
    }
}

pub fn with_serial<R>(f: impl FnOnce(&mut SerialTx) -> R) -> R {
    let _guard = TX_LOCK.lock();
    f(&mut SerialTx(()))
}

pub unsafe fn force_unlock_serial() { unsafe { TX_LOCK.force_unlock() } }

pub fn log_to_serial(s: &str) { with_serial(|tx| tx.write_bytes(s.as_bytes())) }

/////////////////////
/// SERIAL DEVICE ///
/////////////////////

const SINK_LINE_MAX: usize = 512;

pub(crate) fn create_serial_sink() -> Arc<SocketEndpoint> {
    let (client, driver) = SocketEndpoint::new_pair(None).expect("kernel socket pair");

    Executor::new().spawn(async move {
        let _ = drain_serial(&driver).await;
    });

    client
}

async fn drain_serial(driver: &SocketEndpoint) -> Result<(), InvocationError> {
    let mut buf = [0u8; 128];
    let mut line = [0u8; SINK_LINE_MAX];
    let mut len = 0;

    loop {
        let count = driver.read_internal(&mut buf).await?;
        if count == 0 {
            break;
        }
        for &byte in &buf[..count] {
            line[len] = byte;
            len += 1;
            if byte == b'\n' || len == line.len() {
                with_serial(|tx| tx.write_bytes(&line[..len]));
                len = 0;
            }
        }
    }

    // the writer went away mid-line
    if len > 0 {
        with_serial(|tx| tx.write_bytes(&line[..len]));
    }
    Ok(())
}
