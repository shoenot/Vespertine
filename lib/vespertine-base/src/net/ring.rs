use alloc::format;
use alloc::sync::Arc;
use core::sync::atomic::*;
use crate::Error;
use super::protocol::region;
use crate::vmo::SharedVmo;

#[derive(Debug, Clone, Copy)]
pub struct Layout {
    data: usize,
    len: usize, // of the data, power of 2
    head: usize,
    tail: usize,
}

/// vnet writes, the client reads
pub const RECEIVE: Layout =
    Layout { data: region::RECEIVE_RING, len: region::RECEIVE_LEN, head: region::RECEIVE_HEAD, tail: region::RECEIVE_TAIL };

/// the client writes, vnet reads
pub const SEND: Layout = Layout { data: region::SEND_RING, len: region::SEND_LEN, head: region::SEND_HEAD, tail: region::SEND_TAIL };

impl Layout {
    fn waiting(&self, tail: u32, head: u32) -> Result<usize, Error> {
        let count = tail.wrapping_sub(head) as usize;
        if count > self.len {
            return Err(vpacket::Error::invalid_encoding(format!("peer broke a ring: tail {tail}, head {head}")).into());
        }
        Ok(count)
    }

    /// where 'counter' lands in the ring, and how many of 'count' bytes fit before the end
    fn split(&self, counter: u32, count: usize) -> (usize, usize) {
        let position = counter as usize & (self.len - 1);
        (position, count.min(self.len - position))
    }
}

#[derive(Debug)]
pub struct Producer {
    region: Arc<SharedVmo>,
    layout: Layout,
    tail: u32,
}

impl Producer {
    pub fn new(region: Arc<SharedVmo>, layout: Layout) -> Self { Self { region, layout, tail: 0 } }

    pub fn unread(&self) -> Result<usize, Error> {
        let head = self.region.atomic::<AtomicU32>(self.layout.head).load(Ordering::Acquire);
        self.layout.waiting(self.tail, head)
    }

    pub fn space(&self) -> Result<usize, Error> { Ok(self.layout.len - self.unread()?) }

    /// bytes written, 0 when the ring is full
    pub fn write(&mut self, bytes: &[u8]) -> Result<usize, Error> {
        let count = bytes.len().min(self.space()?);
        let (position, first) = self.layout.split(self.tail, count);
        self.region.copy_in(self.layout.data + position, &bytes[..first]);
        self.region.copy_in(self.layout.data, &bytes[first..count]);

        self.tail = self.tail.wrapping_add(count as u32);
        self.region.atomic::<AtomicU32>(self.layout.tail).store(self.tail, Ordering::Release);
        Ok(count)
    }
}

#[derive(Debug)]
pub struct Consumer {
    region: Arc<SharedVmo>,
    layout: Layout,
    head: u32,
}

impl Consumer {
    pub fn new(region: Arc<SharedVmo>, layout: Layout) -> Self { Self { region, layout, head: 0 } }

    /// bytes copied without consuming them, 0 when the ring is empty
    pub fn peek(&self, buf: &mut [u8]) -> Result<usize, Error> {
        let tail = self.region.atomic::<AtomicU32>(self.layout.tail).load(Ordering::Acquire);
        let count = buf.len().min(self.layout.waiting(tail, self.head)?);
        let (position, first) = self.layout.split(self.head, count);
        self.region.copy_out(self.layout.data + position, &mut buf[..first]);
        self.region.copy_out(self.layout.data, &mut buf[first..count]);
        Ok(count)
    }

    /// bytes read, 0 when the ring is empty
    pub fn read(&mut self, buf: &mut [u8]) -> Result<usize, Error> {
        let count = self.peek(buf)?;
        self.head = self.head.wrapping_add(count as u32);
        self.region.atomic::<AtomicU32>(self.layout.head).store(self.head, Ordering::Release);
        Ok(count)
    }
}
