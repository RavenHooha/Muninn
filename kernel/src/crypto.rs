//! The arithmetic TLS is made of: SHA-256, HMAC, HKDF, ChaCha20 and
//! Poly1305.
//!
//! Every one of these is a function that either agrees with the rest of
//! the world exactly or is useless, and a wrong one does not look wrong
//! - it produces bytes of the right length that no server will accept,
//! or worse, that one server accepts and another does not. So each is
//! checked against the vectors published with it, which is the only way
//! to know a hash is the hash.
//!
//! Written plainly rather than quickly. Nothing here is constant-time by
//! construction beyond avoiding table lookups and branches on secrets -
//! ChaCha20 and Poly1305 are chosen partly because they are hard to get
//! wrong in that way, where AES in software is mostly tables and is
//! where timing attacks live.

// ---- SHA-256 ----------------------------------------------------------

const K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1,
    0x923f82a4, 0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3,
    0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786,
    0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147,
    0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13,
    0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
    0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a,
    0x5b9cca4f, 0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208,
    0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

pub struct Sha256 {
    state: [u32; 8],
    buffer: [u8; 64],
    held: usize,
    total: u64,
}

impl Default for Sha256 {
    fn default() -> Self {
        Self::new()
    }
}

impl Sha256 {
    pub const fn new() -> Sha256 {
        Sha256 {
            state: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
                0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
            ],
            buffer: [0; 64],
            held: 0,
            total: 0,
        }
    }

    fn block(&mut self, data: &[u8]) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                data[i * 4], data[i * 4 + 1], data[i * 4 + 2], data[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let mut v = self.state;
        for i in 0..64 {
            let s1 = v[4].rotate_right(6) ^ v[4].rotate_right(11) ^ v[4].rotate_right(25);
            let choice = (v[4] & v[5]) ^ ((!v[4]) & v[6]);
            let t1 = v[7]
                .wrapping_add(s1)
                .wrapping_add(choice)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = v[0].rotate_right(2) ^ v[0].rotate_right(13) ^ v[0].rotate_right(22);
            let majority = (v[0] & v[1]) ^ (v[0] & v[2]) ^ (v[1] & v[2]);
            let t2 = s0.wrapping_add(majority);
            v[7] = v[6];
            v[6] = v[5];
            v[5] = v[4];
            v[4] = v[3].wrapping_add(t1);
            v[3] = v[2];
            v[2] = v[1];
            v[1] = v[0];
            v[0] = t1.wrapping_add(t2);
        }
        for i in 0..8 {
            self.state[i] = self.state[i].wrapping_add(v[i]);
        }
    }

    pub fn update(&mut self, mut data: &[u8]) {
        self.total = self.total.wrapping_add(data.len() as u64);
        if self.held > 0 {
            let want = 64 - self.held;
            let take = want.min(data.len());
            self.buffer[self.held..self.held + take].copy_from_slice(&data[..take]);
            self.held += take;
            data = &data[take..];
            if self.held == 64 {
                let block = self.buffer;
                self.block(&block);
                self.held = 0;
            }
        }
        while data.len() >= 64 {
            let (block, rest) = data.split_at(64);
            self.block(block);
            data = rest;
        }
        if !data.is_empty() {
            self.buffer[..data.len()].copy_from_slice(data);
            self.held = data.len();
        }
    }

    pub fn finish(mut self) -> [u8; 32] {
        // The padding: a one bit, then zeroes, then the length in bits -
        // and the length is of everything, which is why it is counted as
        // it goes rather than measured at the end.
        let bits = self.total.wrapping_mul(8);
        self.update(&[0x80]);
        while self.held != 56 {
            self.update(&[0]);
        }
        // `update` counted those as data; the length written has to be
        // the real one.
        let block = self.buffer;
        let mut last = block;
        last[56..64].copy_from_slice(&bits.to_be_bytes());
        self.block(&last);

        let mut out = [0u8; 32];
        for i in 0..8 {
            out[i * 4..i * 4 + 4].copy_from_slice(&self.state[i].to_be_bytes());
        }
        out
    }
}

pub fn sha256(data: &[u8]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(data);
    h.finish()
}

// ---- HMAC and HKDF ----------------------------------------------------

pub fn hmac_sha256(key: &[u8], message: &[&[u8]]) -> [u8; 32] {
    let mut shortened = [0u8; 64];
    if key.len() > 64 {
        shortened[..32].copy_from_slice(&sha256(key));
    } else {
        shortened[..key.len()].copy_from_slice(key);
    }
    let mut inner_key = [0x36u8; 64];
    let mut outer_key = [0x5cu8; 64];
    for i in 0..64 {
        inner_key[i] ^= shortened[i];
        outer_key[i] ^= shortened[i];
    }
    let mut inner = Sha256::new();
    inner.update(&inner_key);
    for part in message {
        inner.update(part);
    }
    let digest = inner.finish();
    let mut outer = Sha256::new();
    outer.update(&outer_key);
    outer.update(&digest);
    outer.finish()
}

pub fn hkdf_extract(salt: &[u8], material: &[u8]) -> [u8; 32] {
    hmac_sha256(salt, &[material])
}

pub fn hkdf_expand(key: &[u8], info: &[u8], out: &mut [u8]) {
    let mut previous = [0u8; 32];
    let mut have = 0usize;
    let mut counter = 1u8;
    while have < out.len() {
        let block = if counter == 1 {
            hmac_sha256(key, &[info, &[counter]])
        } else {
            hmac_sha256(key, &[&previous, info, &[counter]])
        };
        let take = (out.len() - have).min(32);
        out[have..have + take].copy_from_slice(&block[..take]);
        previous = block;
        have += take;
        counter += 1;
    }
}

/// TLS 1.3's own way of labelling a derived key.
///
/// The label is spelled out as a structure - a length, "tls13 " and the
/// name, then the transcript - so that two different uses of the same
/// secret cannot produce the same key. Getting the structure wrong gives
/// keys of the right length that decrypt nothing.
pub fn expand_label(secret: &[u8], label: &str, context: &[u8], out: &mut [u8]) {
    // At most three short names together.
    let mut info = alloc::vec::Vec::with_capacity(label.len() + context.len() + 16);
    info.extend_from_slice(&(out.len() as u16).to_be_bytes());
    info.push((6 + label.len()) as u8);
    info.extend_from_slice(b"tls13 ");
    info.extend_from_slice(label.as_bytes());
    info.push(context.len() as u8);
    info.extend_from_slice(context);
    hkdf_expand(secret, &info, out);
}

/// `Derive-Secret`, which is `expand_label` over a transcript hash.
pub fn derive_secret(secret: &[u8], label: &str, transcript: &[u8]) -> [u8; 32] {
    let mut out = [0u8; 32];
    expand_label(secret, label, transcript, &mut out);
    out
}

// ---- ChaCha20 ---------------------------------------------------------

fn quarter(state: &mut [u32; 16], a: usize, b: usize, c: usize, d: usize) {
    state[a] = state[a].wrapping_add(state[b]);
    state[d] = (state[d] ^ state[a]).rotate_left(16);
    state[c] = state[c].wrapping_add(state[d]);
    state[b] = (state[b] ^ state[c]).rotate_left(12);
    state[a] = state[a].wrapping_add(state[b]);
    state[d] = (state[d] ^ state[a]).rotate_left(8);
    state[c] = state[c].wrapping_add(state[d]);
    state[b] = (state[b] ^ state[c]).rotate_left(7);
}

/// One sixty-four byte block of the keystream.
pub fn chacha20_block(key: &[u8; 32], counter: u32, nonce: &[u8; 12]) -> [u8; 64] {
    let mut state = [0u32; 16];
    state[0] = 0x6170_7865;
    state[1] = 0x3320_646e;
    state[2] = 0x7962_2d32;
    state[3] = 0x6b20_6574;
    for i in 0..8 {
        state[4 + i] = u32::from_le_bytes([
            key[i * 4], key[i * 4 + 1], key[i * 4 + 2], key[i * 4 + 3],
        ]);
    }
    state[12] = counter;
    for i in 0..3 {
        state[13 + i] = u32::from_le_bytes([
            nonce[i * 4], nonce[i * 4 + 1], nonce[i * 4 + 2], nonce[i * 4 + 3],
        ]);
    }
    let mut working = state;
    // Twenty rounds, which is ten of these: four columns then four
    // diagonals.
    for _ in 0..10 {
        quarter(&mut working, 0, 4, 8, 12);
        quarter(&mut working, 1, 5, 9, 13);
        quarter(&mut working, 2, 6, 10, 14);
        quarter(&mut working, 3, 7, 11, 15);
        quarter(&mut working, 0, 5, 10, 15);
        quarter(&mut working, 1, 6, 11, 12);
        quarter(&mut working, 2, 7, 8, 13);
        quarter(&mut working, 3, 4, 9, 14);
    }
    let mut out = [0u8; 64];
    for i in 0..16 {
        let word = working[i].wrapping_add(state[i]);
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_le_bytes());
    }
    out
}

/// Encrypts or decrypts in place - the same operation either way, which
/// is both the convenience and the danger of a stream cipher: a nonce
/// used twice with one key gives away both messages.
pub fn chacha20(key: &[u8; 32], counter: u32, nonce: &[u8; 12], data: &mut [u8]) {
    for (i, chunk) in data.chunks_mut(64).enumerate() {
        let stream = chacha20_block(key, counter.wrapping_add(i as u32), nonce);
        for (b, s) in chunk.iter_mut().zip(stream.iter()) {
            *b ^= *s;
        }
    }
}

// ---- Poly1305 ---------------------------------------------------------

/// The authenticator. Arithmetic modulo 2^130 - 5, in five limbs of
/// twenty-six bits so that a multiply cannot overflow sixty-four.
pub struct Poly1305 {
    r: [u32; 5],
    h: [u32; 5],
    pad: [u32; 4],
    buffer: [u8; 16],
    held: usize,
}

impl Poly1305 {
    pub fn new(key: &[u8; 32]) -> Poly1305 {
        // `r` is clamped: some bits are cleared so that the arithmetic
        // cannot carry further than the representation allows.
        let w = |at: usize| {
            u32::from_le_bytes([key[at], key[at + 1], key[at + 2], key[at + 3]])
        };
        Poly1305 {
            r: [
                w(0) & 0x3ff_ffff,
                ((w(3) >> 2) & 0x3ff_ff03),
                ((w(6) >> 4) & 0x3ff_c0ff),
                ((w(9) >> 6) & 0x3f0_3fff),
                ((w(12) >> 8) & 0x00f_ffff),
            ],
            h: [0; 5],
            pad: [w(16), w(20), w(24), w(28)],
            buffer: [0; 16],
            held: 0,
        }
    }

    fn block(&mut self, data: &[u8], final_block: bool) {
        let high = if final_block { 0 } else { 1 << 24 };
        let w = |at: usize| {
            u32::from_le_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]])
        };
        self.h[0] += w(0) & 0x3ff_ffff;
        self.h[1] += (w(3) >> 2) & 0x3ff_ffff;
        self.h[2] += (w(6) >> 4) & 0x3ff_ffff;
        self.h[3] += (w(9) >> 6) & 0x3ff_ffff;
        self.h[4] += (w(12) >> 8) | high;

        let r = self.r;
        // Five times five products, with the wrap-around multiplied by
        // five - which is where the 2^130 - 5 comes in.
        let s = [0u32, r[1] * 5, r[2] * 5, r[3] * 5, r[4] * 5];
        let mut d = [0u64; 5];
        for i in 0..5 {
            let mut sum = 0u64;
            for j in 0..5 {
                let factor = if j <= i { r[i - j] } else { s[5 + i - j] };
                sum += u64::from(self.h[j]) * u64::from(factor);
            }
            d[i] = sum;
        }
        let mut carry = 0u64;
        for i in 0..5 {
            let value = d[i] + carry;
            self.h[i] = (value & 0x3ff_ffff) as u32;
            carry = value >> 26;
        }
        self.h[0] += (carry as u32) * 5;
        self.h[1] += self.h[0] >> 26;
        self.h[0] &= 0x3ff_ffff;
    }

    pub fn update(&mut self, mut data: &[u8]) {
        if self.held > 0 {
            let take = (16 - self.held).min(data.len());
            self.buffer[self.held..self.held + take].copy_from_slice(&data[..take]);
            self.held += take;
            data = &data[take..];
            if self.held == 16 {
                let block = self.buffer;
                self.block(&block, false);
                self.held = 0;
            }
        }
        while data.len() >= 16 {
            let (block, rest) = data.split_at(16);
            self.block(block, false);
            data = rest;
        }
        if !data.is_empty() {
            self.buffer[..data.len()].copy_from_slice(data);
            self.held = data.len();
        }
    }

    pub fn finish(mut self) -> [u8; 16] {
        if self.held > 0 {
            let held = self.held;
            self.buffer[held] = 1;
            for b in self.buffer[held + 1..].iter_mut() {
                *b = 0;
            }
            let block = self.buffer;
            self.block(&block, true);
        }
        // Fully carry, then subtract the modulus if it fits - in
        // constant time, by computing both and choosing with a mask.
        let mut carry = self.h[1] >> 26;
        self.h[1] &= 0x3ff_ffff;
        for i in 2..5 {
            self.h[i] += carry;
            carry = self.h[i] >> 26;
            self.h[i] &= 0x3ff_ffff;
        }
        self.h[0] += carry * 5;
        self.h[1] += self.h[0] >> 26;
        self.h[0] &= 0x3ff_ffff;

        let mut g = [0u32; 5];
        let mut borrow = 5u32;
        for i in 0..5 {
            let value = self.h[i] + borrow;
            g[i] = value & 0x3ff_ffff;
            borrow = value >> 26;
        }
        g[4] = g[4].wrapping_sub(1 << 26);
        let mask = (g[4] >> 31).wrapping_sub(1);
        for i in 0..5 {
            self.h[i] = (self.h[i] & !mask) | (g[i] & mask);
        }

        // Back into four thirty-two bit words, then add the second half
        // of the key.
        let mut words = [0u32; 4];
        words[0] = self.h[0] | (self.h[1] << 26);
        words[1] = (self.h[1] >> 6) | (self.h[2] << 20);
        words[2] = (self.h[2] >> 12) | (self.h[3] << 14);
        words[3] = (self.h[3] >> 18) | (self.h[4] << 8);
        let mut out = [0u8; 16];
        let mut carry = 0u64;
        for i in 0..4 {
            let sum = u64::from(words[i]) + u64::from(self.pad[i]) + carry;
            out[i * 4..i * 4 + 4].copy_from_slice(&(sum as u32).to_le_bytes());
            carry = sum >> 32;
        }
        out
    }
}

/// ChaCha20-Poly1305 as TLS uses it: the authenticator's key is the
/// first block of the cipher's keystream, and the cipher starts at one.
fn poly_key(key: &[u8; 32], nonce: &[u8; 12]) -> [u8; 32] {
    let block = chacha20_block(key, 0, nonce);
    let mut out = [0u8; 32];
    out.copy_from_slice(&block[..32]);
    out
}

/// The tag over the additional data and the ciphertext, each padded to
/// sixteen bytes, then both lengths.
fn tag(key: &[u8; 32], nonce: &[u8; 12], aad: &[u8], ciphertext: &[u8]) -> [u8; 16] {
    let mut poly = Poly1305::new(&poly_key(key, nonce));
    poly.update(aad);
    let pad = (16 - (aad.len() % 16)) % 16;
    poly.update(&[0u8; 16][..pad]);
    poly.update(ciphertext);
    let pad = (16 - (ciphertext.len() % 16)) % 16;
    poly.update(&[0u8; 16][..pad]);
    let mut lengths = [0u8; 16];
    lengths[..8].copy_from_slice(&(aad.len() as u64).to_le_bytes());
    lengths[8..].copy_from_slice(&(ciphertext.len() as u64).to_le_bytes());
    poly.update(&lengths);
    poly.finish()
}

/// Encrypts in place and appends the tag. Returns the whole length.
pub fn seal(key: &[u8; 32], nonce: &[u8; 12], aad: &[u8], buffer: &mut [u8], length: usize)
    -> Option<usize>
{
    if buffer.len() < length + 16 {
        return None;
    }
    chacha20(key, 1, nonce, &mut buffer[..length]);
    let t = tag(key, nonce, aad, &buffer[..length]);
    buffer[length..length + 16].copy_from_slice(&t);
    Some(length + 16)
}

/// Checks the tag and decrypts in place. None if it does not verify -
/// and nothing is decrypted in that case, because a forged message that
/// gets decrypted first is a forged message that gets used.
pub fn open(key: &[u8; 32], nonce: &[u8; 12], aad: &[u8], buffer: &mut [u8]) -> Option<usize> {
    if buffer.len() < 16 {
        return None;
    }
    let length = buffer.len() - 16;
    let expected = tag(key, nonce, aad, &buffer[..length]);
    // Compared without a branch on the contents, so that how long the
    // comparison takes says nothing about how much of it matched.
    let mut differ = 0u8;
    for i in 0..16 {
        differ |= expected[i] ^ buffer[length + i];
    }
    if differ != 0 {
        return None;
    }
    chacha20(key, 1, nonce, &mut buffer[..length]);
    Some(length)
}
