use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use core::pin::Pin;
use core::ptr::write_bytes;
use core::sync::atomic::{
    AtomicUsize,
    Ordering,
};
use core::task::{
    Context,
    Poll,
    Waker,
};

use super::{
    STATUS_OFFSET,
    Virtqueue,
    VqAvailableRing,
    VqDescriptor,
    VqUsedElem,
    VqUsedRing,
};
use crate::memory::{
    ALLOCATOR,
    DIRECT_MAP_OFFSET,
    Frame4K,
    PhysBuffer,
};
use crate::storage::blockdev::{
    BlockError,
    Segment,
};
use crate::tests::support::counting_waker;

struct OwnerObserver {
    frame: Arc<Frame4K>,
    owners: AtomicUsize,
}

impl alloc::task::Wake for OwnerObserver {
    fn wake(self: Arc<Self>) { self.owners.store(Arc::strong_count(&self.frame), Ordering::Release); }
}

fn frame() -> Arc<Frame4K> { Arc::new(Frame4K::allocate().expect("frame allocation failed")) }

fn completed_header() -> PhysBuffer {
    let header = PhysBuffer::new().expect("header allocation failed");
    unsafe { ((header.virt() + STATUS_OFFSET) as *mut u8).write_volatile(0) };
    header
}

fn drain_descs(vq: &mut Virtqueue, count: usize) -> Vec<u16> {
    let mut descs = Vec::new();
    for _ in 0..count {
        descs.push(vq.alloc_desc().expect("descriptor missing") as u16);
    }
    descs
}

fn test_virtqueue(queue_size: u16, free_descs: u16) -> Virtqueue {
    let desc_phys = ALLOCATOR.alloc_order(0).expect("desc alloc failed");
    let av_phys = ALLOCATOR.alloc_order(0).expect("avail alloc failed");
    let used_phys = ALLOCATOR.alloc_order(0).expect("used alloc failed");

    unsafe {
        write_bytes((desc_phys + *DIRECT_MAP_OFFSET) as *mut u8, 0, 4096);
        write_bytes((av_phys + *DIRECT_MAP_OFFSET) as *mut u8, 0, 4096);
        write_bytes((used_phys + *DIRECT_MAP_OFFSET) as *mut u8, 0, 4096);
    }

    let desc = (desc_phys + *DIRECT_MAP_OFFSET) as *mut VqDescriptor;
    for i in 0..queue_size {
        let next = if i + 1 < free_descs { i + 1 } else { 0xFFFF };
        unsafe {
            *desc.add(i as usize) = VqDescriptor { addr: 0, len: 0, flags: 0, next };
        }
    }

    Virtqueue {
        desc,
        available: VqAvailableRing {
            flags: (av_phys + *DIRECT_MAP_OFFSET) as *mut u16,
            idx: (av_phys + *DIRECT_MAP_OFFSET + 2) as *mut u16,
            ring: (av_phys + *DIRECT_MAP_OFFSET + 4) as *mut u16,
            _used_event: (av_phys + *DIRECT_MAP_OFFSET + 4 + queue_size as usize * 2) as *mut u16,
        },
        used: VqUsedRing {
            flags: (used_phys + *DIRECT_MAP_OFFSET) as *mut u16,
            idx: (used_phys + *DIRECT_MAP_OFFSET + 2) as *mut u16,
            ring: (used_phys + *DIRECT_MAP_OFFSET + 4) as *mut VqUsedElem,
            _avail_event: (used_phys + *DIRECT_MAP_OFFSET + 4 + queue_size as usize * 8) as *mut u16,
        },
        desc_phys,
        av_phys,
        used_phys,
        desc_order: 0,
        av_order: 0,
        used_order: 0,
        queue_size,
        free_head: if free_descs == 0 { 0xFFFF } else { 0 },
        last_seen_used: 0,
        queue_notify_off: 0,
        requests: (0..queue_size).map(|_| None).collect(),
    }
}

fn test_dropped_transfer_keeps_its_frame() {
    let mut vq = test_virtqueue(8, 8);
    let frame = frame();
    let (counter, waker) = counting_waker();
    let mut transfer = vq.enqueue(completed_header(), vec![Segment::new(frame.clone(), 0, 4096)], true).expect("enqueue failed");
    assert!(Pin::new(&mut transfer).poll(&mut Context::from_waker(&waker)).is_pending());
    drop(transfer);
    assert_eq!(Arc::strong_count(&frame), 2, "device lost its frame when the transfer was dropped");

    let request = vq.retire(0).expect("request missing from queue");
    assert!(vq.retire(0).is_none(), "request was retired twice");
    assert_eq!(drain_descs(&mut vq, 8).len(), 8);
    request.finish();
    assert_eq!(Arc::strong_count(&frame), 1, "finished request kept its frame");
    assert_eq!(counter.count(), 0, "completion woke a dropped transfer");
}

fn test_frames_are_released_before_waking() {
    let mut vq = test_virtqueue(8, 8);
    let frame = frame();
    let segment = Segment::new(frame.clone(), 0, 4096);
    let observer = Arc::new(OwnerObserver { frame, owners: AtomicUsize::new(0) });
    let waker: Waker = observer.clone().into();
    let mut context = Context::from_waker(&waker);

    let mut transfer = vq.enqueue(completed_header(), vec![segment], true).expect("enqueue failed");
    assert!(Pin::new(&mut transfer).poll(&mut context).is_pending());
    vq.retire(0).expect("request missing from queue").finish();

    assert_eq!(observer.owners.load(Ordering::Acquire), 1, "waiter ran while the request still held its frame");
    assert_eq!(Pin::new(&mut transfer).poll(&mut context), Poll::Ready(Ok(())));
}

fn test_full_queue_restores_descriptors() {
    let mut vq = test_virtqueue(3, 3);
    let segments = vec![Segment::new(frame(), 0, 4096), Segment::new(frame(), 0, 4096)];
    assert!(matches!(vq.enqueue(completed_header(), segments, true), Err(BlockError::Busy)));
    assert_eq!(drain_descs(&mut vq, 3), vec![0, 1, 2], "descriptor cleanup did not restore the freelist");
}

pub(super) fn run() {
    crate::klogln!(Info, "Test/VirtIO", "Dropped transfer keeps its frame");
    test_dropped_transfer_keeps_its_frame();
    crate::klogln!(Info, "Test/VirtIO", "Frames released before waking");
    test_frames_are_released_before_waking();
    crate::klogln!(Info, "Test/VirtIO", "Full queue restores descriptors");
    test_full_queue_restores_descriptors();
}
