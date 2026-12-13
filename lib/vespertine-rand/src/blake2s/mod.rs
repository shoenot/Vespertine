use crate::secure_zero;

#[cfg(test)]
mod tests;

const IV: [u32; 8] = [
    0x6A09E667, 0xBB67AE85, 0x3C6EF372, 0xA54FF53A,
    0x510E527F, 0x9B05688C, 0x1F83D9AB, 0x5BE0CD19,
];

#[rustfmt::skip]
const SIGMA: [[usize; 16]; 10] = [
    [ 0,  1,  2,  3,  4,  5,  6,  7,  8,  9, 10, 11, 12, 13, 14, 15],
    [14, 10,  4,  8,  9, 15, 13,  6,  1, 12,  0,  2, 11,  7,  5,  3],
    [11,  8, 12,  0,  5,  2, 15, 13, 10, 14,  3,  6,  7,  1,  9,  4],
    [ 7,  9,  3,  1, 13, 12, 11, 14,  2,  6,  5, 10,  4,  0, 15,  8],
    [ 9,  0,  5,  7,  2,  4, 10, 15, 14,  1, 11, 12,  6,  8,  3, 13],
    [ 2, 12,  6, 10,  0, 11,  8,  3,  4, 13,  7,  5, 15, 14,  1,  9],
    [12,  5,  1, 15, 14, 13,  4, 10,  0,  7,  6,  3,  9,  2,  8, 11],
    [13, 11,  7, 14, 12,  1,  3,  9,  5,  0, 15,  4,  8,  6,  2, 10],
    [ 6, 15, 14,  9, 11,  3,  0,  8, 12,  2, 13,  7,  1,  4, 10,  5],
    [10,  2,  8,  4,  7,  6,  1,  5, 15, 11,  9, 14,  3, 12, 13,  0],
];

const BLOCK_SIZE: usize = 64;
const DIGEST_SIZE: usize = 32;

pub type Blake2s128 = Blake2s<16>;
pub type Blake2s160 = Blake2s<20>;
pub type Blake2s224 = Blake2s<28>;
pub type Blake2s256 = Blake2s<32>;

pub struct Blake2s<const N: usize = 32> {
    state: [u32; 8],
    buffer: [u8; 64],
    buffered: usize,
    count: u64,
}

impl<const N: usize> Blake2s<N> {
    /// new unkeyed hasher
    pub const fn new() -> Self {
        assert!(N >= 1 && N <= 32);

        let mut state = IV;
        state[0] ^= 0x0101_0000 | N as u32;

        Self {
            state,
            buffer: [0; 64],
            buffered: 0,
            count: 0,
        }
    }

    /// new keyed hasher
    /// returns None if the key exceeds 32 bytes
    /// an empty key is equivalent to unkeyed hashing
    pub fn new_keyed(key: &[u8]) -> Option<Self> {
        if key.len() > DIGEST_SIZE { return None };

        let mut hasher = Self::new();
        if !key.is_empty() {
            hasher.state[0] ^= (key.len() as u32) << 8;

            hasher.buffer[..key.len()].copy_from_slice(key);
            hasher.buffered = BLOCK_SIZE;
        }
        Some(hasher)
    }

    /// feed additional bytes into the hasher
    pub fn update(&mut self, mut data: &[u8]) {
        while !data.is_empty() {
            if self.buffered == BLOCK_SIZE {
                self.count += BLOCK_SIZE as u64;
                compress(false, self.count, &mut self.state, self.buffer);

                secure_zero(&mut self.buffer);
                self.buffered = 0;
            }

            let len = (BLOCK_SIZE - self.buffered).min(data.len());

            self.buffer[self.buffered..self.buffered + len].copy_from_slice(&data[..len]);

            self.buffered += len;
            data = &data[len..];
        }
    }

    /// consume the hasher and return the 256-bit digest
    pub fn finalize(mut self) -> [u8; N] {
        self.count += self.buffered as u64;
        self.buffer[self.buffered..].fill(0);
        compress(true, self.count, &mut self.state, self.buffer);

        let mut digest = [0u8; N];

        for (i, byte) in digest.iter_mut().enumerate() {
            *byte = (self.state[i / 4] >> ((i % 4) * 8)) as u8;
        }
        digest
    }

    /// compute an unkeyed digest in one call
    pub fn hash(data: &[u8]) -> [u8; N] {
        let mut hasher = Self::new();
        hasher.update(data);
        hasher.finalize()
    }

    /// compute a keyed digest in one call
    /// returns None if the key exceeds 32 bytes
    pub fn keyed_hash(key: &[u8], data: &[u8]) -> Option<[u8; N]> {
        let mut hasher = Self::new_keyed(key)?;
        hasher.update(data);
        Some(hasher.finalize())
    }

}

impl Default for Blake2s {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> Drop for Blake2s<N> {
    fn drop(&mut self) {
        secure_zero(&mut self.state);
        secure_zero(&mut self.buffer);
    }
}

#[inline(always)]
fn mix(v: &mut [u32; 16], a: usize, b: usize, c: usize, d: usize, x: u32, y: u32) {
    v[a] = v[a].wrapping_add(v[b]).wrapping_add(x);
    v[d] = (v[d] ^ v[a]).rotate_right(16);

    v[c] = v[c].wrapping_add(v[d]);
    v[b] = (v[b] ^ v[c]).rotate_right(12);

    v[a] = v[a].wrapping_add(v[b]).wrapping_add(y);
    v[d] = (v[d] ^ v[a]).rotate_right(8);

    v[c] = v[c].wrapping_add(v[d]);
    v[b] = (v[b] ^ v[c]).rotate_right(7);
}

fn compress(last: bool, count: u64, state: &mut [u32; 8], buffer: [u8; 64]) {
    let mut m = [0u32; 16];
    let mut v = [0u32; 16];

    for (word, bytes) in m.iter_mut().zip(buffer.chunks_exact(4)) {
        *word = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    }

    v[..8].copy_from_slice(state);
    v[8..].copy_from_slice(&IV);

    v[12] ^= count as u32;
    v[13] ^= (count >> 32) as u32;

    if last {
        v[14] = !v[14];
    }

    for s in &SIGMA {
        mix(&mut v, 0, 4,  8, 12, m[s[0]],  m[s[1]]);
        mix(&mut v, 1, 5,  9, 13, m[s[2]],  m[s[3]]);
        mix(&mut v, 2, 6, 10, 14, m[s[4]],  m[s[5]]);
        mix(&mut v, 3, 7, 11, 15, m[s[6]],  m[s[7]]);

        mix(&mut v, 0, 5, 10, 15, m[s[8]],  m[s[9]]);
        mix(&mut v, 1, 6, 11, 12, m[s[10]], m[s[11]]);
        mix(&mut v, 2, 7,  8, 13, m[s[12]], m[s[13]]);
        mix(&mut v, 3, 4,  9, 14, m[s[14]], m[s[15]]);
    }

    for i in 0..8 {
        state[i] ^= v[i] ^ v[i + 8];
    }

    secure_zero(&mut m);
    secure_zero(&mut v);
}
