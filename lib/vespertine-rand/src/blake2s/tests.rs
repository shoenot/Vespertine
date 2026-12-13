use super::Blake2s;

/// RFC 7693, Appendix E: deterministic Fibonacci sequence.
fn selftest_seq(out: &mut [u8], seed: u32) {
    let mut a = 0xDEAD4BADu32.wrapping_mul(seed);
    let mut b = 1u32;

    for byte in out {
        let t = a.wrapping_add(b);
        a = b;
        b = t;

        *byte = (t >> 24) as u8;
    }
}

/// Exercise a particular digest length.
fn selftest<const N: usize>(ctx: &mut Blake2s<32>) {
    const INPUT_LENGTHS: [usize; 6] = [
        0, 3, 64, 65, 255, 1024,
    ];

    let mut input = [0u8; 1024];
    let mut key = [0u8; N];

    for len in INPUT_LENGTHS {
        let input = &mut input[..len];

        selftest_seq(input, len as u32);

        // Unkeyed hash.
        let digest = Blake2s::<N>::hash(input);
        ctx.update(&digest);

        // Keyed hash.
        selftest_seq(&mut key, N as u32);

        let digest = Blake2s::<N>::keyed_hash(&key, input)
            .unwrap();

        ctx.update(&digest);
    }
}

/// RFC 7693, Appendix E: BLAKE2s self-test.
#[test]
fn rfc7693_selftest() {
    const EXPECTED: [u8; 32] = [
        0x6A, 0x41, 0x1F, 0x08, 0xCE, 0x25, 0xAD, 0xCD,
        0xFB, 0x02, 0xAB, 0xA6, 0x41, 0x45, 0x1C, 0xEC,
        0x53, 0xC5, 0x98, 0xB2, 0x4F, 0x4F, 0xC7, 0x87,
        0xFB, 0xDC, 0x88, 0x79, 0x7F, 0x4C, 0x1D, 0xFE,
    ];

    let mut ctx = Blake2s::<32>::new();

    selftest::<16>(&mut ctx);
    selftest::<20>(&mut ctx);
    selftest::<28>(&mut ctx);
    selftest::<32>(&mut ctx);

    assert_eq!(
        ctx.finalize(),
        EXPECTED,
        "RFC 7693 BLAKE2s self-test failed"
    );
}
