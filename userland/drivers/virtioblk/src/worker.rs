use vespertine_abi::{
    BLOCK_SEGMENTS,
    BlockRequest,
    BlockRequestKind,
    DmaSegment,
    Signal,
    WaitItem,
};
use vstd::StdResult;
use vstd::device::BlockQueue;
use vstd::interrupt::Interrupt;
use vsys::sys_wait_many;

use crate::blk::Virtqueue;

const BATCH: usize = 32;

const EMPTY: BlockRequest = BlockRequest {
    id: 0,
    sector: 0,
    kind: BlockRequestKind::Flush,
    segment_count: 0,
    reserved: 0,
    segments: [DmaSegment { address: 0, len: 0 }; BLOCK_SEGMENTS],
};

pub fn serve(mut vq: Virtqueue, interrupt: Interrupt, queue: &BlockQueue) -> StdResult<()> {
    let mut replies = Vec::with_capacity(usize::from(vq.queue_size));
    let mut batch = vec![EMPTY; BATCH];
    let (mut next, mut count) = (0, 0);

    loop {
        vq.reap(&mut replies)?;
        if next == count {
            count = queue.exchange(&replies, &mut batch)?;
            next = 0;
        } else if !replies.is_empty() {
            queue.exchange(&replies, &mut [])?;
        }
        replies.clear();

        let start = next;
        while next < count && vq.enqueue(&batch[next]) {
            next += 1;
        }
        if next != start {
            vq.kick();
        }

        if !vq.arm() {
            continue;
        }
        let mut items = [
            WaitItem { handle: interrupt.handle(), signal: Signal::READABLE, pending: Signal(0) },
            WaitItem { handle: queue.handle(), signal: Signal::READABLE, pending: Signal(0) },
        ];
        let watched = if next == count { 2 } else { 1 };
        sys_wait_many(&mut items, watched)?;
        interrupt.take()?;
    }
}
