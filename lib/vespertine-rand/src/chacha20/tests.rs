use super::{ChaCha20, quarter_round};

/// RFC 8439, Section 2.1.1.
#[test]
fn rfc8439_quarter_round() {
    let mut state = [0u32; 16];

    state[0] = 0x11111111;
    state[1] = 0x01020304;
    state[2] = 0x9b8d6f43;
    state[3] = 0x01234567;

    quarter_round(&mut state, 0, 1, 2, 3);

    assert_eq!(state[0], 0xea2a92f4);
    assert_eq!(state[1], 0xcb1cf8ce);
    assert_eq!(state[2], 0x4581472e);
    assert_eq!(state[3], 0x5881c4bb);
}

/// RFC 8439, Section 2.3.2.
#[test]
fn rfc8439_block() {
    let key: [u8; 32] = core::array::from_fn(|i| i as u8);

    let nonce = [
        0x00, 0x00, 0x00, 0x09,
        0x00, 0x00, 0x00, 0x4a,
        0x00, 0x00, 0x00, 0x00,
    ];

    #[rustfmt::skip]
    let expected: [u8; 64] = [
        0x10, 0xf1, 0xe7, 0xe4, 0xd1, 0x3b, 0x59, 0x15,
        0x50, 0x0f, 0xdd, 0x1f, 0xa3, 0x20, 0x71, 0xc4,
        0xc7, 0xd1, 0xf4, 0xc7, 0x33, 0xc0, 0x68, 0x03,
        0x04, 0x22, 0xaa, 0x9a, 0xc3, 0xd4, 0x6c, 0x4e,
        0xd2, 0x82, 0x64, 0x46, 0x07, 0x9f, 0xaa, 0x09,
        0x14, 0xc2, 0xd7, 0x05, 0xd9, 0x8b, 0x02, 0xa2,
        0xb5, 0x12, 0x9c, 0xd1, 0xde, 0x16, 0x4e, 0xb9,
        0xcb, 0xd0, 0x83, 0xe8, 0xa2, 0x50, 0x3c, 0x4e,
    ];

    let mut cipher = ChaCha20::new(&key, &nonce);
    cipher.set_counter(1);

    let mut output = [0u8; 64];
    cipher.fill_bytes(&mut output);

    assert_eq!(output, expected);
}

/// RFC 8439, Appendix A.1, Test Vector #1.
#[test]
fn rfc8439_zero_block() {
    #[rustfmt::skip]
    let expected: [u8; 64] = [
        0x76, 0xb8, 0xe0, 0xad, 0xa0, 0xf1, 0x3d, 0x90,
        0x40, 0x5d, 0x6a, 0xe5, 0x53, 0x86, 0xbd, 0x28,
        0xbd, 0xd2, 0x19, 0xb8, 0xa0, 0x8d, 0xed, 0x1a,
        0xa8, 0x36, 0xef, 0xcc, 0x8b, 0x77, 0x0d, 0xc7,
        0xda, 0x41, 0x59, 0x7c, 0x51, 0x57, 0x48, 0x8d,
        0x77, 0x24, 0xe0, 0x3f, 0xb8, 0xd8, 0x4a, 0x37,
        0x6a, 0x43, 0xb8, 0xf4, 0x15, 0x18, 0xa1, 0x1c,
        0xc3, 0x87, 0xb6, 0x69, 0xb2, 0xee, 0x65, 0x86,
    ];

    let mut cipher = ChaCha20::new(&[0; 32], &[0; 12]);

    let mut output = [0u8; 64];
    cipher.fill_bytes(&mut output);

    assert_eq!(output, expected);
}

/// RFC 8439, Section 2.4.2.
#[test]
fn rfc8439_encryption() {
    let key: [u8; 32] = core::array::from_fn(|i| i as u8);

    let nonce = [
        0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x4a,
        0x00, 0x00, 0x00, 0x00,
    ];

    let plaintext = b"Ladies and Gentlemen of the class of '99: \
        If I could offer you only one tip for the future, \
        sunscreen would be it.";

    #[rustfmt::skip]
    let expected: [u8; 114] = [
        0x6e, 0x2e, 0x35, 0x9a, 0x25, 0x68, 0xf9, 0x80,
        0x41, 0xba, 0x07, 0x28, 0xdd, 0x0d, 0x69, 0x81,
        0xe9, 0x7e, 0x7a, 0xec, 0x1d, 0x43, 0x60, 0xc2,
        0x0a, 0x27, 0xaf, 0xcc, 0xfd, 0x9f, 0xae, 0x0b,
        0xf9, 0x1b, 0x65, 0xc5, 0x52, 0x47, 0x33, 0xab,
        0x8f, 0x59, 0x3d, 0xab, 0xcd, 0x62, 0xb3, 0x57,
        0x16, 0x39, 0xd6, 0x24, 0xe6, 0x51, 0x52, 0xab,
        0x8f, 0x53, 0x0c, 0x35, 0x9f, 0x08, 0x61, 0xd8,
        0x07, 0xca, 0x0d, 0xbf, 0x50, 0x0d, 0x6a, 0x61,
        0x56, 0xa3, 0x8e, 0x08, 0x8a, 0x22, 0xb6, 0x5e,
        0x52, 0xbc, 0x51, 0x4d, 0x16, 0xcc, 0xf8, 0x06,
        0x81, 0x8c, 0xe9, 0x1a, 0xb7, 0x79, 0x37, 0x36,
        0x5a, 0xf9, 0x0b, 0xbf, 0x74, 0xa3, 0x5b, 0xe6,
        0xb4, 0x0b, 0x8e, 0xed, 0xf2, 0x78, 0x5e, 0x42,
        0x87, 0x4d,
    ];

    let mut cipher = ChaCha20::new(&key, &nonce);
    cipher.set_counter(1);

    let mut data = *plaintext;
    cipher.apply_keystream(&mut data);

    assert_eq!(data, expected);

    // Reset and decrypt.
    cipher.set_counter(1);
    cipher.apply_keystream(&mut data);

    assert_eq!(&data, plaintext);
}

// ---------------------------------------------------------
// Additional interface tests (not from RFC 8439).
// ---------------------------------------------------------

#[test]
fn streaming() {
    let key = [0x42; 32];
    let nonce = [0xab; 12];

    let mut expected = [0u8; 257];
    ChaCha20::new(&key, &nonce).fill_bytes(&mut expected);

    for chunk_size in 1..=128 {
        let mut cipher = ChaCha20::new(&key, &nonce);
        let mut output = [0u8; 257];

        for chunk in output.chunks_mut(chunk_size) {
            cipher.fill_bytes(chunk);
        }

        assert_eq!(output, expected);
    }
}

#[test]
fn counter_reset() {
    let mut cipher = ChaCha20::new(&[0; 32], &[0; 12]);

    let mut expected = [0u8; 64];
    let mut output = [0u8; 64];

    cipher.set_counter(42);
    cipher.fill_bytes(&mut expected);

    // Partially consume the next block.
    cipher.fill_bytes(&mut [0u8; 13]);

    // Reset must invalidate the cached keystream.
    cipher.set_counter(42);
    cipher.fill_bytes(&mut output);

    assert_eq!(output, expected);
}

#[test]
fn next_u64() {
    let mut cipher = ChaCha20::new(&[0; 32], &[0; 12]);

    // First eight bytes of RFC 8439's zero block.
    assert_eq!(cipher.next_u64(), 0x903df1a0ade0b876);

    // Next eight bytes.
    assert_eq!(cipher.next_u64(), 0x28bd8653e56a5d40);
}

#[test]
fn mixed_operations() {
    let key = [0x42; 32];
    let nonce = [0xab; 12];

    let mut expected = [0u8; 128];
    ChaCha20::new(&key, &nonce).fill_bytes(&mut expected);

    let mut cipher = ChaCha20::new(&key, &nonce);

    let mut prefix = [0u8; 13];
    cipher.fill_bytes(&mut prefix);
    assert_eq!(prefix, expected[..13]);

    let mut data = [0u8; 100];
    cipher.apply_keystream(&mut data);
    assert_eq!(data, expected[13..113]);

    let mut suffix = [0u8; 15];
    cipher.fill_bytes(&mut suffix);
    assert_eq!(suffix, expected[113..]);
}

#[test]
fn ratchet() {
    let key = [0x42; 32];
    let nonce = [0xab; 12];

    let mut cipher = ChaCha20::new(&key, &nonce);
    let mut reference = ChaCha20::new(&key, &nonce);

    // Start from a partially consumed block.
    cipher.fill_bytes(&mut [0u8; 17]);
    reference.fill_bytes(&mut [0u8; 17]);

    let mut material = [0u8; 44];
    reference.fill_bytes(&mut material);

    let new_key: [u8; 32] = material[..32].try_into().unwrap();
    let new_nonce: [u8; 12] = material[32..].try_into().unwrap();

    let mut reference = ChaCha20::new(&new_key, &new_nonce);

    cipher.ratchet();

    let mut actual = [0u8; 128];
    let mut expected = [0u8; 128];

    cipher.fill_bytes(&mut actual);
    reference.fill_bytes(&mut expected);

    assert_eq!(actual, expected);
}

#[test]
fn final_counter_block() {
    let mut cipher = ChaCha20::new(&[0; 32], &[0; 12]);
    cipher.set_counter(u32::MAX);

    // The final block must be fully readable,
    // including across multiple calls.
    cipher.fill_bytes(&mut [0u8; 32]);
    cipher.fill_bytes(&mut [0u8; 32]);
}

#[test]
#[should_panic(expected = "ChaCha20 counter exhausted")]
fn counter_exhaustion() {
    let mut cipher = ChaCha20::new(&[0; 32], &[0; 12]);
    cipher.set_counter(u32::MAX);

    cipher.fill_bytes(&mut [0u8; 64]);
    cipher.fill_bytes(&mut [0u8; 1]);
}

#[test]
fn counter_reset_after_exhaustion() {
    let mut cipher = ChaCha20::new(&[0; 32], &[0; 12]);
    cipher.set_counter(u32::MAX);

    cipher.fill_bytes(&mut [0u8; 64]);

    cipher.set_counter(0);

    assert_eq!(cipher.next_u64(), 0x903df1a0ade0b876);
}
