use alloc::sync::Arc;
use core::pin::Pin;
use core::task::{
    Context,
    Poll,
    Waker,
};

use vespertine_abi::{
    BlockFlags,
    BlockQueueConfig,
    BlockStatus,
};

use super::BlockQueue;
use crate::memory::Frame4K;
use crate::object::invoke::InvocationError;
use crate::storage::blockdev::{
    AsyncBlockDevice,
    BlockError,
    BlockTransfer,
    Segment,
};

fn poll(transfer: &mut BlockTransfer) -> Poll<Result<(), BlockError>> {
    Pin::new(transfer).poll(&mut Context::from_waker(Waker::noop()))
}

fn test_queue_lifecycle() {
    let config = BlockQueueConfig {
        sectors: 64,
        logical_block_size: 512,
        max_segments: 1,
        depth: 1,
        flags: BlockFlags::new(),
        unit: 0,
        reserved: 0,
    };
    let queue = BlockQueue::new(super::geometry(&config).expect("geometry rejected"));
    queue.attach(config.depth).expect("attach failed");
    let frame = Arc::new(Frame4K::allocate().expect("frame allocation failed"));
    let segment = || Segment::new(frame.clone(), 0, 4096);

    let mut first = queue.read(8, segment());
    let mut second = queue.write(16, segment());

    let request = queue.next().expect("no request to serve");
    assert_eq!((request.sector, request.segment_count), (8, 1));
    assert_eq!((request.segments[0].address, request.segments[0].len), (frame.phys() as u64, 4096));
    assert!(queue.next().is_none(), "queue exceeded its depth");

    queue.complete(request.id, BlockStatus::Ok).expect("completion rejected");
    assert_eq!(poll(&mut first), Poll::Ready(Ok(())));

    let interrupted = queue.next().expect("waiting request was not served");
    assert_eq!(interrupted.sector, 16);
    assert_eq!(queue.complete(request.id, BlockStatus::Ok), Err(InvocationError::InvalidArgument), "stale id was accepted");

    let (held, epoch) = queue.detach();
    assert!(held.len() == 1 && Arc::ptr_eq(&held[0], &frame), "detach lost a frame the device may still use");
    assert!(poll(&mut second).is_pending(), "a restart failed a request");

    queue.attach(config.depth).expect("reattach failed");
    queue.expire(epoch);
    let resent = queue.next().expect("request was not sent again");
    assert_eq!(resent.sector, 16);
    assert_ne!(resent.id, interrupted.id);
    queue.complete(resent.id, BlockStatus::Ok).expect("completion rejected");
    assert_eq!(poll(&mut second), Poll::Ready(Ok(())));

    let (_, epoch) = queue.detach();
    let mut third = queue.read(0, segment());
    assert!(poll(&mut third).is_pending());
    queue.expire(epoch);
    assert_eq!(poll(&mut third), Poll::Ready(Err(BlockError::Io)));
    assert_eq!(poll(&mut queue.read(0, segment())), Poll::Ready(Err(BlockError::Io)));
}

pub(super) fn run() {
    crate::klogln!(Info, "Test/Block", "Queue depth, stale ids and close");
    test_queue_lifecycle();
}
