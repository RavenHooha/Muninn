//! SHA-512 and SHA-384, which certificates are signed with.
//!
//! `crypto.rs` has SHA-256 because that is what TLS 1.3 uses for its key
//! schedule. Certificates are a separate question: a chain commonly has
//! a leaf signed with SHA-256 and a root signed with SHA-384, and a
//! verifier that only knows one of them rejects honest chains.
//!
//! Same construction as SHA-256, widened: 64-bit words, 80 rounds, a
//! 128-byte block, and different rotation amounts. SHA-384 is SHA-512
//! with a different starting state, truncated to 48 bytes - and the
//! different starting state is the whole of why it is not just a
//! truncation anybody could do themselves, since truncating SHA-512
//! would let someone who has the full digest extend the message.
//!
//! Checked against the vectors in FIPS 180-4.

const K: [u64; 80] = [
    0x428a2f98d728ae22, 0x7137449123ef65cd, 0xb5c0fbcfec4d3b2f, 0xe9b5dba58189dbbc,
    0x3956c25bf348b538, 0x59f111f1b605d019, 0x923f82a4af194f9b, 0xab1c5ed5da6d8118,
    0xd807aa98a3030242, 0x12835b0145706fbe, 0x243185be4ee4b28c, 0x550c7dc3d5ffb4e2,
    0x72be5d74f27b896f, 0x80deb1fe3b1696b1, 0x9bdc06a725c71235, 0xc19bf174cf692694,
    0xe49b69c19ef14ad2, 0xefbe4786384f25e3, 0x0fc19dc68b8cd5b5, 0x240ca1cc77ac9c65,
    0x2de92c6f592b0275, 0x4a7484aa6ea6e483, 0x5cb0a9dcbd41fbd4, 0x76f988da831153b5,
    0x983e5152ee66dfab, 0xa831c66d2db43210, 0xb00327c898fb213f, 0xbf597fc7beef0ee4,
    0xc6e00bf33da88fc2, 0xd5a79147930aa725, 0x06ca6351e003826f, 0x142929670a0e6e70,
    0x27b70a8546d22ffc, 0x2e1b21385c26c926, 0x4d2c6dfc5ac42aed, 0x53380d139d95b3df,
    0x650a73548baf63de, 0x766a0abb3c77b2a8, 0x81c2c92e47edaee6, 0x92722c851482353b,
    0xa2bfe8a14cf10364, 0xa81a664bbc423001, 0xc24b8b70d0f89791, 0xc76c51a30654be30,
    0xd192e819d6ef5218, 0xd69906245565a910, 0xf40e35855771202a, 0x106aa07032bbd1b8,
    0x19a4c116b8d2d0c8, 0x1e376c085141ab53, 0x2748774cdf8eeb99, 0x34b0bcb5e19b48a8,
    0x391c0cb3c5c95a63, 0x4ed8aa4ae3418acb, 0x5b9cca4f7763e373, 0x682e6ff3d6b2b8a3,
    0x748f82ee5defb2fc, 0x78a5636f43172f60, 0x84c87814a1f0ab72, 0x8cc702081a6439ec,
    0x90befffa23631e28, 0xa4506cebde82bde9, 0xbef9a3f7b2c67915, 0xc67178f2e372532b,
    0xca273eceea26619c, 0xd186b8c721c0c207, 0xeada7dd6cde0eb1e, 0xf57d4f7fee6ed178,
    0x06f067aa72176fba, 0x0a637dc5a2c898a6, 0x113f9804bef90dae, 0x1b710b35131c471b,
    0x28db77f523047d84, 0x32caab7b40c72493, 0x3c9ebe0a15c9bebc, 0x431d67c49c100d4c,
    0x4cc5d4becb3e42b6, 0x597f299cfc657e2a, 0x5fcb6fab3ad6faec, 0x6c44198c4a475817,
];

pub struct Sha512 {
    state: [u64; 8],
    buffer: [u8; 128],
    held: usize,
    total: u128,
    /// 48 for SHA-384, 64 for SHA-512.
    width: usize,
}

impl Sha512 {
    pub const fn sha512() -> Sha512 {
        Sha512 {
            state: [
                0x6a09e667f3bcc908, 0xbb67ae8584caa73b, 0x3c6ef372fe94f82b,
                0xa54ff53a5f1d36f1, 0x510e527fade682d1, 0x9b05688c2b3e6c1f,
                0x1f83d9abfb41bd6b, 0x5be0cd19137e2179,
            ],
            buffer: [0; 128],
            held: 0,
            total: 0,
            width: 64,
        }
    }

    /// The SHA-384 starting state: the fractional parts of the square
    /// roots of the ninth through sixteenth primes, where SHA-512 uses
    /// the first eight.
    pub const fn sha384() -> Sha512 {
        Sha512 {
            state: [
                0xcbbb9d5dc1059ed8, 0x629a292a367cd507, 0x9159015a3070dd17,
                0x152fecd8f70e5939, 0x67332667ffc00b31, 0x8eb44a8768581511,
                0xdb0c2e0d64f98fa7, 0x47b5481dbefa4fa4,
            ],
            buffer: [0; 128],
            held: 0,
            total: 0,
            width: 48,
        }
    }

    fn block(&mut self, data: &[u8]) {
        let mut w = [0u64; 80];
        for i in 0..16 {
            let mut word = 0u64;
            for byte in 0..8 {
                word = (word << 8) | data[i * 8 + byte] as u64;
            }
            w[i] = word;
        }
        for i in 16..80 {
            let s0 = w[i - 15].rotate_right(1) ^ w[i - 15].rotate_right(8) ^ (w[i - 15] >> 7);
            let s1 = w[i - 2].rotate_right(19) ^ w[i - 2].rotate_right(61) ^ (w[i - 2] >> 6);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let mut v = self.state;
        for i in 0..80 {
            let s1 = v[4].rotate_right(14) ^ v[4].rotate_right(18) ^ v[4].rotate_right(41);
            let choose = (v[4] & v[5]) ^ (!v[4] & v[6]);
            let one = v[7]
                .wrapping_add(s1)
                .wrapping_add(choose)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = v[0].rotate_right(28) ^ v[0].rotate_right(34) ^ v[0].rotate_right(39);
            let majority = (v[0] & v[1]) ^ (v[0] & v[2]) ^ (v[1] & v[2]);
            let two = s0.wrapping_add(majority);

            v[7] = v[6];
            v[6] = v[5];
            v[5] = v[4];
            v[4] = v[3].wrapping_add(one);
            v[3] = v[2];
            v[2] = v[1];
            v[1] = v[0];
            v[0] = one.wrapping_add(two);
        }
        for i in 0..8 {
            self.state[i] = self.state[i].wrapping_add(v[i]);
        }
    }

    pub fn update(&mut self, mut data: &[u8]) {
        self.total += data.len() as u128;
        if self.held > 0 {
            let room = 128 - self.held;
            let take = room.min(data.len());
            let held = self.held;
            self.buffer[held..held + take].copy_from_slice(&data[..take]);
            self.held += take;
            data = &data[take..];
            if self.held == 128 {
                let block = self.buffer;
                self.block(&block);
                self.held = 0;
            }
        }
        while data.len() >= 128 {
            let (block, rest) = data.split_at(128);
            self.block(block);
            data = rest;
        }
        if !data.is_empty() {
            self.buffer[..data.len()].copy_from_slice(data);
            self.held = data.len();
        }
    }

    /// Writes the digest and returns how many bytes it is - 48 or 64.
    pub fn finish(mut self, out: &mut [u8]) -> usize {
        let bits = (self.total as u128) * 8;
        // The padding: a one bit, zeros, then the length in the last
        // sixteen bytes. Sixteen, not eight, because the standard allows
        // a message of up to 2^128 bits - nothing here is near that and
        // the field is that wide anyway.
        let mut tail = [0u8; 256];
        let mut length = 0;
        tail[length] = 0x80;
        length += 1;
        while (self.held + length) % 128 != 112 {
            tail[length] = 0;
            length += 1;
        }
        tail[length..length + 16].copy_from_slice(&bits.to_be_bytes());
        length += 16;
        self.update(&tail[..length]);

        let mut digest = [0u8; 64];
        for i in 0..8 {
            digest[i * 8..i * 8 + 8].copy_from_slice(&self.state[i].to_be_bytes());
        }
        let width = self.width.min(out.len());
        out[..width].copy_from_slice(&digest[..width]);
        self.width
    }
}

pub fn sha384(data: &[u8]) -> [u8; 48] {
    let mut h = Sha512::sha384();
    h.update(data);
    let mut out = [0u8; 48];
    h.finish(&mut out);
    out
}

pub fn sha512(data: &[u8]) -> [u8; 64] {
    let mut h = Sha512::sha512();
    h.update(data);
    let mut out = [0u8; 64];
    h.finish(&mut out);
    out
}

/// The vectors from FIPS 180-4, plus a message long enough to cross
/// several blocks - which is where a wrong length field hides, since a
/// one-block hash can be right while the counter is broken.
pub fn hashes_agree() -> bool {
    let abc384 = sha384(b"abc");
    let want384: [u8; 48] = [
        0xcb, 0x00, 0x75, 0x3f, 0x45, 0xa3, 0x5e, 0x8b, 0xb5, 0xa0, 0x3d, 0x69,
        0x9a, 0xc6, 0x50, 0x07, 0x27, 0x2c, 0x32, 0xab, 0x0e, 0xde, 0xd1, 0x63,
        0x1a, 0x8b, 0x60, 0x5a, 0x43, 0xff, 0x5b, 0xed, 0x80, 0x86, 0x07, 0x2b,
        0xa1, 0xe7, 0xcc, 0x23, 0x58, 0xba, 0xec, 0xa1, 0x34, 0xc8, 0x25, 0xa7,
    ];
    if abc384 != want384 {
        return false;
    }

    let abc512 = sha512(b"abc");
    let want512: [u8; 64] = [
        0xdd, 0xaf, 0x35, 0xa1, 0x93, 0x61, 0x7a, 0xba, 0xcc, 0x41, 0x73, 0x49,
        0xae, 0x20, 0x41, 0x31, 0x12, 0xe6, 0xfa, 0x4e, 0x89, 0xa9, 0x7e, 0xa2,
        0x0a, 0x9e, 0xee, 0xe6, 0x4b, 0x55, 0xd3, 0x9a, 0x21, 0x92, 0x99, 0x2a,
        0x27, 0x4f, 0xc1, 0xa8, 0x36, 0xba, 0x3c, 0x23, 0xa3, 0xfe, 0xeb, 0xbd,
        0x45, 0x4d, 0x44, 0x23, 0x64, 0x3c, 0xe8, 0x0e, 0x2a, 0x9a, 0xc9, 0x4f,
        0xa5, 0x4c, 0xa4, 0x9f,
    ];
    if abc512 != want512 {
        return false;
    }

    // A million letter a's is the standard long vector. That is slower
    // than is wanted at every boot, so a thousand is used instead and
    // its answer was taken from an implementation known to be right.
    let long = [b'a'; 1000];
    let want_long: [u8; 48] = [
        0xf5, 0x44, 0x80, 0x68, 0x9c, 0x6b, 0x0b, 0x11, 0xd0, 0x30, 0x32, 0x85,
        0xd9, 0xa8, 0x1b, 0x21, 0xa9, 0x3b, 0xca, 0x6b, 0xa5, 0xa1, 0xb4, 0x47,
        0x27, 0x65, 0xdc, 0xa4, 0xda, 0x45, 0xee, 0x32, 0x80, 0x82, 0xd4, 0x69,
        0xc6, 0x50, 0xcd, 0x3b, 0x61, 0xb1, 0x6d, 0x32, 0x66, 0xab, 0x8c, 0xed,
    ];
    sha384(&long) == want_long
}
