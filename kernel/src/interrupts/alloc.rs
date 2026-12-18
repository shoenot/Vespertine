use alloc::boxed::Box;
use alloc::vec::Vec;

use hal::interrupts;

use crate::interrupts::trap::{
    HANDLERS,
    unregister,
};
use crate::sync::{
    IrqTicketLock,
    KernelOnceCell,
};

const DYNAMIC_FIRST: u8 = 0x40;
const DYNAMIC_LAST: u8 = 0xEF;

struct CoreVectors {
    used: [u64; 4], // pre set reserved bits at init
    free: u16,
    reachable: bool, // becomes forever true once remapping is online
}

static CORE_VECTORS: KernelOnceCell<Box<[IrqTicketLock<CoreVectors>]>> = KernelOnceCell::new(); // len = NUM_CORES

#[derive(Debug)]
pub struct VectorBlock {
    pub core: u32,
    pub base: u8,
    pub count: u8,
}

impl CoreVectors {
    fn take_block(&mut self, count: u8) -> Option<u8> {
        debug_assert!(count.is_power_of_two() && count <= 32); // for taking aligned runs
        let mask = (1u64 << count) - 1;
        let first = DYNAMIC_FIRST.next_multiple_of(count);
        (first..=DYNAMIC_LAST + 1 - count).step_by(count as usize).find(|&base| {
            let (word, bit) = (base as usize / 64, base % 64);
            if self.used[word] >> bit & mask != 0 {
                return false;
            }
            self.used[word] |= mask << bit;
            self.free -= count as u16;
            true
        })
    }

    fn release_block(&mut self, base: u8, count: u8) {
        let mask = (1u64 << count) - 1;
        self.used[base as usize / 64] &= !(mask << (base % 64));
        self.free += count as u16;
    }
}

pub enum Affinity {
    Core(u32),
    Any, // least loaded core
}

pub fn allocate(want: u8, min: u8, affinity: Affinity) -> Result<VectorBlock, ()> {
    if !want.is_power_of_two() || want > 32 || !min.is_power_of_two() || min > want {
        return Err(());
    }
    let cores = CORE_VECTORS.get().ok_or(())?;
    let mut count = want;
    loop {
        let candidates: &mut dyn Iterator<Item = u32> = match affinity {
            Affinity::Core(core) => &mut core::iter::once(core),
            Affinity::Any => &mut by_most_free(cores),
        };
        for core in candidates {
            let mut space = cores.get(core as usize).ok_or(())?.lock();
            if !space.reachable {
                continue;
            };
            if let Some(base) = space.take_block(count) {
                return Ok(VectorBlock { core, base, count });
            }
        }
        if count == min {
            return Err(());
        };
        count /= 2;
    }
}

pub fn free(block: VectorBlock) {
    for i in 0..block.count {
        unregister(block.core, block.base + i);
    }
    if let Some(cores) = CORE_VECTORS.get() {
        cores[block.core as usize].lock().release_block(block.base, block.count);
    }
}

pub fn init(core_count: usize) {
    CORE_VECTORS.get_or_init(|| {
        (0..core_count)
            .map(|core| {
                let mut space = CoreVectors { used: [0; 4], free: 0, reachable: interrupts::hardware_id_for_core(core) <= 0xFF };
                for v in 0..=255u8 {
                    if (DYNAMIC_FIRST..=DYNAMIC_LAST).contains(&v) {
                        space.free += 1;
                    } else {
                        space.used[v as usize / 64] |= 1 << (v % 64);
                    }
                }
                IrqTicketLock::new(space)
            })
            .collect()
    });
    HANDLERS.get_or_init(|| (0..core_count).map(|_| IrqTicketLock::new([None; 256])).collect());
}

fn by_most_free(cores: &[IrqTicketLock<CoreVectors>]) -> impl Iterator<Item = u32> {
    let mut order: Vec<(u16, u32)> = cores
        .iter()
        .enumerate()
        .filter_map(|(i, c)| {
            let space = c.lock();
            space.reachable.then_some((space.free, i as u32))
        })
        .collect();
    order.sort_unstable_by(|a, b| b.0.cmp(&a.0));
    order.into_iter().map(|(_, core)| core)
}
