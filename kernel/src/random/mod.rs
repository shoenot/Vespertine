use core::future::poll_fn;
use core::mem;
use core::pin::pin;
use core::sync::atomic::{
    AtomicBool,
    AtomicU64,
    Ordering,
};
use core::task::Poll;

use hal::entropy::{
    cycles,
    rdrand,
    rdseed,
};
use hal::interrupts::TrapFrame;
use hal::timer::ns_to_ticks;
use vrand::{
    Blake2s256,
    ChaCha20,
    secure_zero,
};

use crate::cpu::current_core_mut;
use crate::executor::async_sleep::sleep_until_ticks;
use crate::interrupts::IrqGuard;
use crate::klogln;
use crate::object::InvocationResult;
use crate::object::invoke::InvokeContext;
use crate::sync::SpinLock;
use crate::time::{
    get_rtc_unix_timestamp,
    get_time,
};

const READY_BITS: usize = 256;
const SMALL_REQUEST: usize = 128;

struct Pool {
    hasher: Blake2s256,
    credited: usize,
}

static POOL: SpinLock<Pool> = SpinLock::new(Pool { hasher: Blake2s256::new(), credited: 0 });
static BASE_KEY: SpinLock<[u8; 32]> = SpinLock::new([0; 32]);
static GENERATION: AtomicU64 = AtomicU64::new(0); // only written while holding BASE_KEY
static READY: AtomicBool = AtomicBool::new(false);

pub fn mix(data: &[u8]) { POOL.lock().hasher.update(data); }

pub fn mix_credited(data: &[u8], bits: usize) {
    let mut pool = POOL.lock();
    pool.hasher.update(data);
    pool.credited = pool.credited.saturating_add(bits);
}

fn extract() -> ([u8; 32], usize) {
    let mut pool = POOL.lock();
    let old = mem::replace(&mut pool.hasher, Blake2s256::new());
    let mut seed = old.finalize();

    let mut next = Blake2s256::keyed_hash(&seed, b"vespertine pool").unwrap();
    let key = Blake2s256::keyed_hash(&seed, b"vespertine base").unwrap();
    pool.hasher = Blake2s256::new_keyed(&next).unwrap();

    let credited = mem::take(&mut pool.credited);
    secure_zero(&mut seed);
    secure_zero(&mut next);
    (key, credited)
}

/// force: true only for the boot seed
pub fn reseed(force: bool) {
    // only extract once enough credited entropy has built up
    if !force && !READY.load(Ordering::Acquire) && POOL.lock().credited < READY_BITS {
        return;
    }

    if let Some(v) = rdrand() {
        mix(&v.to_le_bytes())
    };
    let (mut key, credited) = extract();
    {
        let mut base = BASE_KEY.lock();
        *base = key;
        GENERATION.fetch_add(1, Ordering::Release);
    }
    secure_zero(&mut key);

    if credited >= READY_BITS && !READY.swap(true, Ordering::AcqRel) {
        klogln!(Info, "Random", "Entropy pool initialized");
    }
}

pub fn is_ready() -> bool { READY.load(Ordering::Acquire) }

pub struct CoreRng {
    generation: u64,
    generator: Option<ChaCha20>,
}

impl CoreRng {
    pub const fn new() -> Self { Self { generation: 0, generator: None } }
}

fn derive_core(core_id: usize) -> (u64, ChaCha20) {
    let (generation, mut generator) = {
        let base = BASE_KEY.lock();
        let generation = GENERATION.load(Ordering::Relaxed);
        let mut nonce = [0u8; 12];
        nonce[..8].copy_from_slice(&(core_id as u64).to_le_bytes());
        nonce[8..].copy_from_slice(&(generation as u32).to_le_bytes());
        (generation, ChaCha20::new(&base, &nonce))
    };
    generator.ratchet();
    (generation, generator)
}

fn with_core<R>(f: impl FnOnce(&mut ChaCha20) -> R) -> R {
    let _irq = IrqGuard::new();
    let core = current_core_mut();
    if core.rng.generation != GENERATION.load(Ordering::Acquire) {
        let (generation, generator) = derive_core(core.logical_id);
        core.rng.generation = generation;
        core.rng.generator = Some(generator);
    }
    f(core.rng.generator.as_mut().unwrap())
}

pub fn fill_bytes(dest: &mut [u8]) {
    if dest.len() <= SMALL_REQUEST {
        with_core(|g| {
            g.fill_bytes(dest);
            g.ratchet();
        });
        return;
    }

    let mut key = [0u8; 32];
    with_core(|g| {
        g.fill_bytes(&mut key);
        g.ratchet();
    });
    let mut bulk = ChaCha20::new(&key, &[0; 12]);
    secure_zero(&mut key);
    bulk.fill_bytes(dest);
}

pub fn next_u64() -> u64 {
    let mut b = [0u8; 8];
    fill_bytes(&mut b);
    let v = u64::from_le_bytes(b);
    secure_zero(&mut b);
    v
}

pub struct InterruptPool {
    state: [u64; 4],
    count: u32,
}

impl InterruptPool {
    pub const fn new() -> Self { Self { state: [0; 4], count: 0 } }
}

#[inline(always)]
fn sipround(v: &mut [u64; 4]) {
    v[0] = v[0].wrapping_add(v[1]);
    v[1] = v[1].rotate_left(13);
    v[1] ^= v[0];
    v[0] = v[0].rotate_left(32);
    v[2] = v[2].wrapping_add(v[3]);
    v[3] = v[3].rotate_left(16);
    v[3] ^= v[2];
    v[0] = v[0].wrapping_add(v[3]);
    v[3] = v[3].rotate_left(21);
    v[3] ^= v[0];
    v[2] = v[2].wrapping_add(v[1]);
    v[1] = v[1].rotate_left(17);
    v[1] ^= v[2];
    v[2] = v[2].rotate_left(32);
}

pub fn add_interrupt_entropy(frame: &TrapFrame) {
    let core = current_core_mut();
    let p = &mut core.irq_entropy;

    let a = cycles();
    let b = frame.instruction_pointer ^ (frame.vector() as u64).rotate_left(56);
    p.state[3] ^= a;
    sipround(&mut p.state);
    p.state[0] ^= a;
    p.state[3] ^= b;
    sipround(&mut p.state);
    p.state[0] ^= b;

    p.count += 1;
    if p.count >= 64 {
        p.count = 0;
        let mut bytes = [0u8; 32];
        for (chunk, word) in bytes.chunks_exact_mut(8).zip(p.state) {
            chunk.copy_from_slice(&word.to_le_bytes());
        }
        mix_credited(&bytes, 1);
        secure_zero(&mut bytes);
    }
}

// boot init
pub fn init() {
    let mut credited = 0;
    for _ in 0..4 {
        if let Some(v) = rdseed() {
            mix_credited(&v.to_le_bytes(), 64);
            credited += 64;
        }
    }
    for _ in 0..4 {
        if let Some(v) = rdrand() {
            mix(&v.to_le_bytes());
        }
    }

    // these make each boot and each machine different
    mix(&cycles().to_le_bytes());
    mix(&get_rtc_unix_timestamp().to_le_bytes());
    mix(&(hal::cpu::current_hardware_id() as u64).to_le_bytes());
    if let Some(brand) = hal::cpu::cpu_brand_bytes() {
        mix(&brand);
    }
    hal::boot::for_each_memory_region(|r| {
        mix(&r.base.to_le_bytes());
        mix(&r.length.to_le_bytes());
    });
    mix(&cycles().to_le_bytes());

    reseed(true);
    if credited < READY_BITS {
        klogln!(Warn, "Random", "no RDSEED; seeded best-effort, waiting on interrupt entropy");
    }
}

pub async fn reseed_task() {
    let mut interval_s: usize = 1;
    loop {
        crate::executor::async_sleep::sleep_async(interval_s * 1000).await;
        if let Some(v) = rdseed() {
            mix_credited(&v.to_le_bytes(), 64);
        }
        reseed(false);
        if is_ready() {
            interval_s = (interval_s * 2).min(60);
        }
    }
}

const JITTER_NS: usize = 50_000;
const ROUNDS_PER_RESEED: usize = 32;

async fn jitter_round() {
    let deadline = get_time().saturating_add(ns_to_ticks(JITTER_NS));

    let mut sleep = pin!(sleep_until_ticks(deadline));
    poll_fn(|cx| {
        let _ = sleep.as_mut().poll(cx);
        Poll::Ready(())
    })
    .await;

    let mut state = [cycles(), 0, 0, 0];
    let mut spins: u64 = 0;
    while get_time() < deadline {
        state[3] ^= cycles();
        sipround(&mut state);
        spins = spins.wrapping_add(1);
    }

    let mut bytes = [0u8; 40];
    for (chunk, word) in bytes.chunks_exact_mut(8).zip(state.iter().chain([&spins])) {
        chunk.copy_from_slice(&word.to_le_bytes());
    }
    mix_credited(&bytes, 1);
    secure_zero(&mut bytes);
    secure_zero(&mut state);
}

async fn yield_now() {
    let mut yielded = false;
    poll_fn(|cx| {
        if yielded {
            return Poll::Ready(());
        }
        yielded = true;
        cx.waker().wake_by_ref();
        Poll::Pending
    })
    .await
}

pub async fn wait_ready() {
    while !is_ready() {
        for _ in 0..ROUNDS_PER_RESEED {
            jitter_round().await;
        }
        reseed(false); // only extracts once 256 bits are credited
        yield_now().await;
    }
}

pub const MAX_REQUEST: usize = 32 * 1024 * 1024;

pub fn fill_user(ctx: InvokeContext<'_>, buffer_ptr: usize, len: usize) -> InvocationResult<()> {
    let mut chunk = [0u8; SMALL_REQUEST];
    let mut done = 0;
    while done < len {
        let n = (len - done).min(chunk.len());
        fill_bytes(&mut chunk[..n]);
        let wrote = unsafe { ctx.write_buffer(buffer_ptr + done, &chunk[..n]) };
        secure_zero(&mut chunk);
        wrote?;
        done += n;
    }
    Ok(())
}
