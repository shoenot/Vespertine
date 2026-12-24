use alloc::format;
use alloc::sync::Arc;
use core::marker::PhantomData;
use core::sync::atomic::{
    AtomicU32,
    Ordering,
};

use vstd::vmo::SharedVmo;
use vstd::{
    Error,
    StdResult,
};

pub const CACHE_LINE: usize = 64;
pub const MAX_CAPACITY: u32 = 1 << 31;
const ENTRY_LEN: usize = size_of::<AtomicU32>();

pub trait Entry: Copy {
    fn to_word(self) -> u32;
    fn from_word(word: u32) -> Self;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RingLayout {
    pub offset: u32,
    pub capacity: u32,
}

/// the other side published an index no correct peer could have
#[derive(Debug, Clone, Copy)]
pub struct Violation {
    pub published: u32,
    pub local: u32,
    pub capacity: u32,
}

#[derive(Debug)]
struct Ring {
    region: Arc<SharedVmo>,
    head: usize,
    tail: usize,
    entries: usize,
    mask: u32,
}

#[derive(Debug)]
pub struct Producer<E> {
    ring: Ring,
    tail: u32,
    published: u32,
    _entry: PhantomData<E>,
}

#[derive(Debug)]
pub struct Consumer<E> {
    ring: Ring,
    head: u32,
    released: u32,
    _entry: PhantomData<E>,
}

pub struct Batch<'a, E> {
    producer: &'a mut Producer<E>,
    end: u32,
}

pub struct Drain<'a, E> {
    consumer: &'a mut Consumer<E>,
    end: u32,
}

impl RingLayout {
    pub const fn len(self) -> usize { 2 * CACHE_LINE + (self.capacity as usize * ENTRY_LEN).next_multiple_of(CACHE_LINE) }

    fn validate(self, region_len: usize) -> StdResult<()> {
        let end = (self.offset as usize).checked_add(self.len());
        if !self.capacity.is_power_of_two() ||
            self.capacity > MAX_CAPACITY ||
            self.offset as usize % CACHE_LINE != 0 ||
            end.is_none_or(|end| end > region_len)
        {
            return Err(Error::invalid_argument(format!("bad ring layout {self:?} for a {region_len:#x}-byte region")));
        }
        Ok(())
    }
}

impl From<Violation> for Error {
    fn from(violation: Violation) -> Self {
        let Violation { published, local, capacity } = violation;
        Error::io(format!("peer published index {published} against ours {local} on a {capacity}-entry ring"))
    }
}

impl Ring {
    fn new(region: Arc<SharedVmo>, layout: RingLayout) -> StdResult<Self> {
        layout.validate(region.len())?;
        let head = layout.offset as usize;
        Ok(Self { region, head, tail: head + CACHE_LINE, entries: head + 2 * CACHE_LINE, mask: layout.capacity - 1 })
    }

    fn capacity(&self) -> u32 { self.mask + 1 }

    fn head(&self) -> &AtomicU32 { self.region.atomic(self.head) }

    fn tail(&self) -> &AtomicU32 { self.region.atomic(self.tail) }

    fn slot(&self, index: u32) -> &AtomicU32 { self.region.atomic(self.entries + (index & self.mask) as usize * ENTRY_LEN) }
}

impl<E> Producer<E> {
    pub fn new(region: Arc<SharedVmo>, layout: RingLayout) -> StdResult<Self> {
        Ok(Self { ring: Ring::new(region, layout)?, tail: 0, published: 0, _entry: PhantomData })
    }

    /// claims the slots free as of now. fails if the consumer's head is impossible
    pub fn batch(&mut self) -> Result<Batch<'_, E>, Violation> {
        let head = self.ring.head().load(Ordering::Acquire);
        let capacity = self.ring.capacity();
        if self.tail.wrapping_sub(head) > capacity {
            return Err(Violation { published: head, local: self.tail, capacity });
        }
        Ok(Batch { end: head.wrapping_add(capacity), producer: self })
    }

    fn publish(&mut self) -> u32 {
        let count = self.tail.wrapping_sub(self.published);
        if count != 0 {
            self.ring.tail().store(self.tail, Ordering::Release);
            self.published = self.tail;
        }
        count
    }
}

impl<E: Entry> Batch<'_, E> {
    pub fn space(&self) -> u32 { self.end.wrapping_sub(self.producer.tail) }

    pub fn push(&mut self, entry: E) -> Result<(), E> {
        if self.space() == 0 {
            return Err(entry);
        }
        let producer = &mut *self.producer;
        producer.ring.slot(producer.tail).store(entry.to_word(), Ordering::Relaxed);
        producer.tail = producer.tail.wrapping_add(1);
        Ok(())
    }

    /// makes every pushed entry visible and returns how many there were, so the caller knows whether to ring
    pub fn publish(self) -> u32 { self.producer.publish() }
}

impl<E> Consumer<E> {
    pub fn new(region: Arc<SharedVmo>, layout: RingLayout) -> StdResult<Self> {
        Ok(Self { ring: Ring::new(region, layout)?, head: 0, released: 0, _entry: PhantomData })
    }

    pub fn drain(&mut self) -> Result<Drain<'_, E>, Violation> {
        let tail = self.ring.tail().load(Ordering::Acquire);
        let capacity = self.ring.capacity();
        if tail.wrapping_sub(self.head) > capacity {
            return Err(Violation { published: tail, local: self.head, capacity });
        }
        Ok(Drain { consumer: self, end: tail })
    }

    fn release(&mut self) {
        if self.head != self.released {
            self.ring.head().store(self.head, Ordering::Release);
            self.released = self.head;
        }
    }
}

impl<E: Entry> Iterator for Drain<'_, E> {
    type Item = E;

    fn next(&mut self) -> Option<E> {
        let consumer = &mut *self.consumer;
        if consumer.head == self.end {
            return None;
        }
        let word = consumer.ring.slot(consumer.head).load(Ordering::Relaxed);
        consumer.head = consumer.head.wrapping_add(1);
        Some(E::from_word(word))
    }
}

impl<E> Drop for Drain<'_, E> {
    fn drop(&mut self) { self.consumer.release() }
}
