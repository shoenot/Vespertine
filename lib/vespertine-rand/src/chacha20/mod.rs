#[cfg(test)]
mod tests;

use core::ptr;
use crate::secure_zero;

const BLOCK_SIZE: usize = 64;
const CONSTANTS: [u32; 4] = [0x6170_7865, 0x3320_646e, 0x7962_2d32, 0x6b20_6574];

pub struct ChaCha20 {
    state: [u32; 16],
    buffer: [u8; BLOCK_SIZE],
    offset: usize,
    exhausted: bool,
}

impl ChaCha20 {
    /// init new instance from 256bit key and 96bit nonce
    pub fn new(key: &[u8; 32], nonce: &[u8; 12]) -> Self {
        let mut state = [0u32; 16];

        state[0..4].copy_from_slice(&CONSTANTS);

        for (i, chunk) in key.chunks_exact(4).enumerate() {
            state[4 + i] = u32::from_le_bytes(chunk.try_into().unwrap());
        }

        state[12] = 0;
        state[13] = u32::from_le_bytes(nonce[0..4].try_into().unwrap());
        state[14] = u32::from_le_bytes(nonce[4..8].try_into().unwrap());
        state[15] = u32::from_le_bytes(nonce[8..12].try_into().unwrap());

        Self { state, buffer: [0u8; BLOCK_SIZE], offset: BLOCK_SIZE, exhausted: false }
    }

    /// set block counter and invalidate cached keystream
    pub fn set_counter(&mut self, counter: u32) {
        secure_zero(&mut self.buffer);

        self.state[12] = counter;
        self.offset = BLOCK_SIZE;
        self.exhausted = false;
    }

    /// generate next keystream block and increment block counter
    fn refill(&mut self) {
        assert!(!self.exhausted, "ChaCha20 counter exhausted");

        let mut x = self.state;

        for _ in 0..10 {
            quarter_round(&mut x, 0, 4, 8, 12);
            quarter_round(&mut x, 1, 5, 9, 13);
            quarter_round(&mut x, 2, 6, 10, 14);
            quarter_round(&mut x, 3, 7, 11, 15);

            quarter_round(&mut x, 0, 5, 10, 15);
            quarter_round(&mut x, 1, 6, 11, 12);
            quarter_round(&mut x, 2, 7, 8, 13);
            quarter_round(&mut x, 3, 4, 9, 14);
        }

        for i in 0..16 {
            let word = x[i]
                .wrapping_add(self.state[i])
                .to_le_bytes();

            self.buffer[i * 4..i * 4 + 4]
                .copy_from_slice(&word);
        }

        match self.state[12].checked_add(1) {
            Some(counter) => self.state[12] = counter,
            None => self.exhausted = true,
        }

        self.offset = 0;

        secure_zero(&mut x);
    }

    /// fill dest with raw keystream bytes
    pub fn fill_bytes(&mut self, mut dest: &mut [u8]) {
        while !dest.is_empty() {
            if self.offset >= BLOCK_SIZE { self.refill() };

            let available = BLOCK_SIZE - self.offset;
            let take = dest.len().min(available);

            dest[..take].copy_from_slice(&self.buffer[self.offset..self.offset + take]);
            self.offset += take;
            dest = &mut dest[take..];
        }
    }

    /// XOR data in place with the keystream
    pub fn apply_keystream(&mut self, mut data: &mut [u8]) {
        while !data.is_empty() {
            if self.offset >= BLOCK_SIZE { self.refill() };

            let available = BLOCK_SIZE - self.offset;
            let take = data.len().min(available);

            for (d, k) in data[..take].iter_mut().zip(&self.buffer[self.offset..self.offset + take]) {
                *d ^= *k;
            }
            
            self.offset += take;
            data = &mut data[take..];
        }
    }

    /// generate random u64
    pub fn next_u64(&mut self) -> u64 {
        let mut bytes = [0u8; 8];
        self.fill_bytes(&mut bytes);
        u64::from_le_bytes(bytes)
    }

    /// overwrite key and  nonce in the sate with fresh keystream bytes
    pub fn ratchet(&mut self) {
        let mut material = [0u8; 44];

        self.fill_bytes(&mut material);

        secure_zero(&mut self.state[4..]);

        for (i, chunk) in material[..32].chunks_exact(4).enumerate() {
            self.state[4 + i] = u32::from_le_bytes(chunk.try_into().unwrap());
        }

        for (i, chunk) in material[32..].chunks_exact(4).enumerate() {
            self.state[13 + i] = u32::from_le_bytes(chunk.try_into().unwrap());
        }

        self.state[12] = 0;
        self.exhausted = false;
        self.offset = BLOCK_SIZE;

        secure_zero(&mut self.buffer);
        secure_zero(&mut material);
    }
}

impl Drop for ChaCha20 {
    fn drop(&mut self) {
        secure_zero(&mut self.state);
        secure_zero(&mut self.buffer);
    }
}

#[inline(always)]
fn quarter_round(x: &mut [u32; 16], a: usize, b: usize, c: usize, d: usize) {
    x[a] = x[a].wrapping_add(x[b]);
    x[d] = (x[d] ^ x[a]).rotate_left(16);

    x[c] = x[c].wrapping_add(x[d]);
    x[b] = (x[b] ^ x[c]).rotate_left(12);

    x[a] = x[a].wrapping_add(x[b]);
    x[d] = (x[d] ^ x[a]).rotate_left(8);

    x[c] = x[c].wrapping_add(x[d]);
    x[b] = (x[b] ^ x[c]).rotate_left(7);
}
