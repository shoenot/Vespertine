use core::ffi::{
    CStr,
    c_char,
    c_int,
};

use vrand::Blake2s256;
use vrt::once::OnceCell;
use vstd::builtin::{
    random_bytes,
    random_u64,
};
use vstd::time::get_monotonic_time;

use crate::lwip::{
    ip_addr_to_v6_bytes,
    raw,
};

static TCP_SECRET: OnceCell<[u8; 32]> = OnceCell::new();

/// milliseconds since boot. lwIP's timers only compare differences, so wrapping at u32 is fine
#[unsafe(no_mangle)]
extern "C" fn sys_now() -> u32 { (get_monotonic_time().expect("reading the monotonic clock") / 1_000_000) as u32 }

#[unsafe(no_mangle)]
extern "C" fn vespertine_lwip_rand() -> u32 { random_u64() as u32 }

#[unsafe(no_mangle)]
unsafe extern "C" fn vespertine_lwip_assert(message: *const c_char, file: *const c_char, line: c_int) -> ! {
    // SAFETY: lwIP passes a string literal and __FILE__
    let (message, file) = unsafe { (CStr::from_ptr(message), CStr::from_ptr(file)) };
    panic!("lwIP assertion at {}:{line}: {}", file.to_str().unwrap_or("?"), message.to_str().unwrap_or("?"));
}

#[unsafe(no_mangle)]
unsafe extern "C" fn vespertine_lwip_tcp_isn(
    local_addr: *const raw::ip_addr_t,
    local_port: u16,
    remote_addr: *const raw::ip_addr_t,
    remote_port: u16,
) -> u32 {
    // SAFETY: lwIP passes pointers to ip addresses
    let (local_addr, remote_addr) = unsafe { (&*local_addr, &*remote_addr) };
    let local = ip_addr_to_v6_bytes(local_addr);
    let remote = ip_addr_to_v6_bytes(remote_addr);

    let mut connection = [0u8; 36];
    connection[..16].copy_from_slice(&local);
    connection[16..32].copy_from_slice(&remote);
    connection[32..34].copy_from_slice(&local_port.to_be_bytes());
    connection[34..].copy_from_slice(&remote_port.to_be_bytes());

    let secret = TCP_SECRET.get_or_init(|| {
        let mut bytes = [0u8; 32];
        random_bytes(&mut bytes);
        bytes
    });
    let digest = Blake2s256::keyed_hash(secret, &connection).expect("a 32-byte key is allowed");
    let offset = u32::from_le_bytes([digest[0], digest[1], digest[2], digest[3]]);

    // one tick every 4 us according to rfc 9293
    let ticks = (get_monotonic_time().expect("reading the monotonic clock") / 4_000) as u32;
    offset.wrapping_add(ticks)
}
