use std::sync::Arc;

use vstd::event::Event;
use vstd::vmo::{
    SharedVmo,
    Vmo,
};
use vstd::{
    Error,
    StdResult,
    env,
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

#[derive(Debug)]
pub struct DriverEnd {
    pool: Pool,
    bells: Bells,
    rx_free: Consumer<RawBuffer>,
    rx_done: Producer<RawFrame>,
    tx_ready: Consumer<RawFrame>,
    tx_done: Producer<RawBuffer>,
    spare: Vec<Buffer>,
}

impl DriverEnd {
    pub fn create(buffers: u32) -> StdResult<Self> {
        let layout = LinkLayout::new(buffers)?;
        let region = Arc::new(SharedVmo::from_vmo(Vmo::allocate(env::memory_pool(), layout.len)?, env::self_handle())?);
        Ok(Self {
            rx_free: Consumer::new(Arc::clone(&region), layout.rx_free)?,
            rx_done: Producer::new(Arc::clone(&region), layout.rx_done)?,
            tx_ready: Consumer::new(Arc::clone(&region), layout.tx_ready)?,
            tx_done: Producer::new(Arc::clone(&region), layout.tx_done)?,
            pool: Pool::new(region, &layout, buffers),
            bells: Bells::new(Event::create()?, Event::create()?),
            spare: Vec::with_capacity(buffers as usize),
        })
    }

    pub fn vmo(&self) -> &Vmo { self.pool.region().vmo() }

    pub fn driver_bell(&self) -> &Event { self.bells.incoming() }

    pub fn stack_bell(&self) -> &Event { self.bells.outgoing() }

    pub fn pool(&self) -> &Pool { &self.pool }

    pub fn clear_bell(&self) -> StdResult<()> { self.bells.clear() }

    pub fn refill(&mut self) -> StdResult<()> {
        for raw in self.rx_free.drain()? {
            if self.spare.len() == self.pool.buffers() as usize {
                return Err(Error::io("vnet handed over more receive buffers than exist".into()));
            }
            self.spare.push(self.pool.buffer(raw)?);
        }
        Ok(())
    }

    pub fn spare(&self) -> usize { self.spare.len() }

    pub fn deliver(&mut self, bytes: &[u8]) -> StdResult<bool> {
        let Some(buffer) = self.spare.pop() else { return Ok(false) };
        let frame = self.pool.write(buffer, bytes);
        self.rx_done.batch()?.push(frame.into()).map_err(|_| ring_full())?;
        Ok(true)
    }

    pub fn take_tx(&mut self, limit: usize, out: &mut Vec<Frame>) -> StdResult<()> {
        for raw in self.tx_ready.drain()?.take(limit) {
            out.push(self.pool.frame(raw)?);
        }
        Ok(())
    }

    pub fn complete(&mut self, buffer: Buffer) -> StdResult<()> { self.tx_done.batch()?.push(buffer.into()).map_err(|_| ring_full()) }

    pub fn publish(&mut self) -> StdResult<()> {
        let published = self.rx_done.batch()?.publish() + self.tx_done.batch()?.publish();
        self.bells.ring(published)
    }
}
