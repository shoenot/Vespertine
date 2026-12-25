use std::sync::Arc;
use std::sync::atomic::{
    AtomicU32,
    Ordering,
};

use vstd::net::protocol::region::{
    self,
    SEND_LEN,
};
use vstd::net::ring::{
    Consumer,
    Producer,
    RECEIVE,
    SEND,
};
use vstd::vmo::{
    SharedVmo,
    Vmo,
};
use vstd::{
    Error,
    env,
};

pub fn ring_test() -> Result<(), Error> {
    const TOTAL: usize = 1024 * 1024;
    // 251 is prime, so a byte from the wrong lap of the ring doesn't match
    let pattern = |index: usize| (index % 251) as u8;

    let shared = Arc::new(SharedVmo::from_vmo(Vmo::allocate(env::memory_pool(), region::LEN)?, env::self_handle())?);
    let mut producer = Producer::new(Arc::clone(&shared), SEND);
    let mut consumer = Consumer::new(Arc::clone(&shared), SEND);

    // writes outpace reads, so this covers a full ring and partial writes too
    let mut input = vec![0; 7001];
    let mut output = vec![0; 4099];
    let (mut sent, mut received) = (0, 0);
    while received < TOTAL {
        let len = input.len().min(TOTAL - sent);
        for (index, byte) in input[..len].iter_mut().enumerate() {
            *byte = pattern(sent + index);
        }
        sent += producer.write(&input[..len])?;

        let count = consumer.read(&mut output)?;
        for (index, byte) in output[..count].iter().enumerate() {
            assert_eq!(*byte, pattern(received + index));
        }
        received += count;
    }

    assert_eq!(producer.write(&vec![0; SEND_LEN + 1])?, SEND_LEN);
    assert_eq!(producer.write(&[0])?, 0);

    // a head past the tail: more was read than was ever written
    let producer = Producer::new(Arc::clone(&shared), RECEIVE);
    shared.atomic::<AtomicU32>(region::RECEIVE_HEAD).store(1, Ordering::Relaxed);
    assert!(producer.space().is_err());
    Ok(())
}
