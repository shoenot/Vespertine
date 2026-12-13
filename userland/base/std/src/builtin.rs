use vsys::sys_get_random;

pub fn random_bytes(mut buf: &mut [u8]) {
    while !buf.is_empty() {
        let n = sys_get_random(buf).expect("GetRandom failed");
        buf = &mut buf[n..];
    }
}

pub fn random_u64() -> u64 {
    let mut buf = [0u8; size_of::<u64>()];
    random_bytes(&mut buf);
    u64::from_le_bytes(buf)
}
