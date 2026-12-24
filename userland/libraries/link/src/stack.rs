use alloc::collections::VecDeque;
use alloc::sync::Arc;
use alloc::vec::Vec;
use alloc::{
    format,
    vec,
};

use vespertine_abi::HandleID;
use vstd::event::Event;
use vstd::vmo::{
    SharedVmo,
    Vmo,
};
use vstd::{
    Error,
    StdResult,
};

use crate::ring::{
    Consumer,
    Producer,
};
use crate::shared::{
    Bells,
    Buffer,
    Frame,
    LinkLayout,
    Pool,
    RawBuffer,
    RawFrame,
    ring_full,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Owner {
    Spare,
    Held,
    Receiving,
    Sending,
}

#[derive(Debug)]
pub struct StackEnd {
    pool: Pool,
    bells: Bells,
    rx_free: Producer<RawBuffer>,
    rx_done: Consumer<RawFrame>,
    tx_ready: Producer<RawFrame>,
    tx_done: Consumer<RawBuffer>,
    owners: Vec<Owner>,
    spare: Vec<Buffer>,
    received: VecDeque<Frame>,
}

/// moves 'buffer' from one owner to another. false if it wasn't where it should be
fn transfer(owners: &mut [Owner], buffer: Buffer, from: Owner, to: Owner) -> bool {
    let owner = &mut owners[usize::from(buffer.0)];
    if *owner != from {
        return false;
    }
    *owner = to;
    true
}

impl StackEnd {
    pub fn adopt(buffers: u32, vmo: HandleID, driver_bell: Event, stack_bell: Event) -> StdResult<Self> {
        let layout = LinkLayout::new(buffers)?;
        let region = Arc::new(SharedVmo::from_vmo(Vmo::from_handle(vmo, layout.len))?);
        Ok(Self {
            rx_free: Producer::new(Arc::clone(&region), layout.rx_free)?,
            rx_done: Consumer::new(Arc::clone(&region), layout.rx_done)?,
            tx_ready: Producer::new(Arc::clone(&region), layout.tx_ready)?,
            tx_done: Consumer::new(Arc::clone(&region), layout.tx_done)?,
            pool: Pool::new(region, &layout, buffers),
            bells: Bells::new(stack_bell, driver_bell),
            owners: vec![Owner::Spare; buffers as usize],
            spare: (0..buffers).map(|index| Buffer(index as u16)).collect(),
            received: VecDeque::with_capacity(buffers as usize),
        })
    }

    pub fn stack_bell(&self) -> &Event { self.bells.incoming() }

    pub fn pool(&self) -> &Pool { &self.pool }

    pub fn clear_bell(&self) -> StdResult<()> { self.bells.clear() }

    pub fn allocate(&mut self) -> Option<Buffer> {
        let buffer = self.spare.pop()?;
        transfer(&mut self.owners, buffer, Owner::Spare, Owner::Held);
        Some(buffer)
    }

    pub fn release(&mut self, buffer: Buffer) {
        assert!(transfer(&mut self.owners, buffer, Owner::Held, Owner::Spare), "released buffer {} that wasn't held", buffer.0);
        self.spare.push(buffer);
    }

    pub fn post_rx(&mut self, buffer: Buffer) -> StdResult<()> {
        assert!(transfer(&mut self.owners, buffer, Owner::Held, Owner::Receiving), "posted buffer {} that wasn't held", buffer.0);
        self.rx_free.batch()?.push(buffer.into()).map_err(|_| ring_full())
    }

    pub fn send(&mut self, buffer: Buffer, bytes: &[u8]) -> StdResult<()> {
        assert!(transfer(&mut self.owners, buffer, Owner::Held, Owner::Sending), "sent buffer {} that wasn't held", buffer.0);
        let frame = self.pool.write(buffer, bytes);
        self.tx_ready.batch()?.push(frame.into()).map_err(|_| ring_full())
    }

    pub fn collect(&mut self) -> StdResult<()> {
        for raw in self.tx_done.drain()? {
            let buffer = self.pool.buffer(raw)?;
            if !transfer(&mut self.owners, buffer, Owner::Sending, Owner::Spare) {
                return Err(Error::io(format!("driver completed buffer {} it wasn't sending", buffer.0)));
            }
            self.spare.push(buffer);
        }
        for raw in self.rx_done.drain()? {
            let frame = self.pool.frame(raw)?;
            if !transfer(&mut self.owners, frame.buffer(), Owner::Receiving, Owner::Held) {
                return Err(Error::io(format!("driver filled buffer {} it wasn't lent", frame.buffer().0)));
            }
            self.received.push_back(frame);
        }
        Ok(())
    }

    pub fn next_received(&mut self) -> Option<Frame> { self.received.pop_front() }

    pub fn publish(&mut self) -> StdResult<()> {
        let published = self.rx_free.batch()?.publish() + self.tx_ready.batch()?.publish();
        self.bells.ring(published)
    }
}
