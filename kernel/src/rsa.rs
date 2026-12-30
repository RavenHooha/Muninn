//! RSA signature verification, both of the padding schemes in use.
//!
//! Verifying is the easy direction: raise the signature to the public
//! exponent modulo the public modulus and look at what comes out. All
//! the difficulty is in *what* to look at, because the number that comes
//! out is not the hash, it is the hash wrapped in padding, and almost
//! every RSA break in the last thirty years has been a verifier that was
//! relaxed about the padding.
//!
//! The famous one: with a small exponent, if a verifier searches the
//! decrypted block for the hash rather than checking the block is
//! exactly what it should be, a signature can be forged with no private
//! key at all - because a cube root can be arranged to have the right
//! bytes in the right place and rubbish after them. Bleichenbacher
//! showed it in 2006 and implementations were still falling to it in
//! 2019. So: this builds the block it expects and compares the whole
//! thing, byte for byte. There is no searching anywhere in this file.
//!
//! Two schemes, because both are in use. PKCS#1 v1.5 is what nearly
//! every certificate is signed with. PSS is what TLS 1.3 requires for
//! the handshake signature, and a server will use it there even when its
//! certificate is signed the older way - so a verifier needs both or it
//! fails at one step or the other.

use crate::bigint::{self, Modulus};

/// Which hash a signature is over.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Hash {
    Sha256,
    Sha384,
    Sha512,
}

impl Hash {
    pub fn length(&self) -> usize {
        match self {
            Hash::Sha256 => 32,
            Hash::Sha384 => 48,
            Hash::Sha512 => 64,
        }
    }

    /// Hashes into the front of `out` and returns that many bytes.
    pub fn digest(&self, pieces: &[&[u8]], out: &mut [u8; 64]) -> usize {
        match self {
            Hash::Sha256 => {
                let mut h = crate::crypto::Sha256::new();
                for piece in pieces {
                    h.update(piece);
                }
                out[..32].copy_from_slice(&h.finish());
                32
            }
            Hash::Sha384 => {
                let mut h = crate::sha512::Sha512::sha384();
                for piece in pieces {
                    h.update(piece);
                }
                let mut digest = [0u8; 48];
                h.finish(&mut digest);
                out[..48].copy_from_slice(&digest);
                48
            }
            Hash::Sha512 => {
                let mut h = crate::sha512::Sha512::sha512();
                for piece in pieces {
                    h.update(piece);
                }
                let mut digest = [0u8; 64];
                h.finish(&mut digest);
                out[..64].copy_from_slice(&digest);
                64
            }
        }
    }

    /// The DigestInfo prefix PKCS#1 v1.5 puts in front of the hash: a
    /// SEQUENCE holding the algorithm and the digest. Written out rather
    /// than built, because it is a constant and building it would mean
    /// an encoder nothing else here needs.
    fn digest_info(&self) -> &'static [u8] {
        match self {
            Hash::Sha256 => &[
                0x30, 0x31, 0x30, 0x0d, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03,
                0x04, 0x02, 0x01, 0x05, 0x00, 0x04, 0x20,
            ],
            Hash::Sha384 => &[
                0x30, 0x41, 0x30, 0x0d, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03,
                0x04, 0x02, 0x02, 0x05, 0x00, 0x04, 0x30,
            ],
            Hash::Sha512 => &[
                0x30, 0x51, 0x30, 0x0d, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03,
                0x04, 0x02, 0x03, 0x05, 0x00, 0x04, 0x40,
            ],
        }
    }
}

pub struct PublicKey {
    pub modulus: Modulus,
    /// Big-endian, as it came out of the certificate. Almost always
    /// three bytes holding 65537.
    pub exponent: [u8; 8],
    pub exponent_length: usize,
}

impl PublicKey {
    pub fn new(modulus_bytes: &[u8], exponent_bytes: &[u8]) -> Option<PublicKey> {
        // An exponent of one would make every signature equal to its own
        // hash block, and an even exponent is not a valid RSA exponent.
        // Both are refused rather than producing a key that verifies
        // things it should not.
        if exponent_bytes.is_empty() || exponent_bytes.len() > 8 {
            return None;
        }
        let mut exponent = [0u8; 8];
        exponent[..exponent_bytes.len()].copy_from_slice(exponent_bytes);
        let mut value = 0u64;
        for &byte in exponent_bytes {
            value = (value << 8) | byte as u64;
        }
        if value < 3 || value & 1 == 0 {
            return None;
        }
        let modulus = Modulus::from_bytes(modulus_bytes)?;
        // Below a thousand bits an RSA key is not a security boundary.
        if modulus.bits() < 1024 {
            return None;
        }
        Some(PublicKey {
            modulus,
            exponent,
            exponent_length: exponent_bytes.len(),
        })
    }

    pub fn bytes(&self) -> usize {
        // The encoded length of a signature is the modulus length in
        // bytes, rounded up - not the significant byte count.
        (self.modulus.bits() + 7) / 8
    }

    /// The raw RSA operation: signature to padded block.
    fn open(&self, signature: &[u8]) -> Option<alloc::vec::Vec<u8>> {
        let width = self.bytes();
        // A signature must be exactly as long as the modulus. Accepting
        // a shorter one means accepting a number with leading zeros,
        // which is a second encoding of the same signature.
        if signature.len() != width {
            return None;
        }
        let mut out = [0u32; bigint::MAX];
        if !bigint::mod_exp_bytes(
            &mut out,
            signature,
            &self.exponent[..self.exponent_length],
            &self.modulus,
        ) {
            return None;
        }
        // At most a key's length.
        let mut block = alloc::vec![0u8; width];
        bigint::bytes_from_limbs(&out[..self.modulus.length], &mut block);
        Some(block)
    }
}

/// Compares two slices without letting the time taken depend on where
/// they first differ. Not strictly needed for a signature, which is
/// public, but a verifier that leaks where a comparison failed is a
/// habit worth not having.
fn same(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut differ = 0u8;
    for i in 0..a.len() {
        differ |= a[i] ^ b[i];
    }
    differ == 0
}

/// PKCS#1 v1.5. The block is built and compared whole.
pub fn verify_pkcs1(key: &PublicKey, hash: Hash, message: &[&[u8]], signature: &[u8]) -> bool {
    let Some(block) = key.open(signature) else {
        return false;
    };
    let mut digest = [0u8; 64];
    let length = hash.digest(message, &mut digest);
    let info = hash.digest_info();

    // 0x00 0x01, then 0xFF to fill, then 0x00, then the DigestInfo. The
    // padding has to be at least eight bytes, which is where the minimum
    // modulus size comes from.
    let tail = info.len() + length;
    if block.len() < tail + 11 {
        return false;
    }
    let mut expected = alloc::vec![0xFFu8; block.len()];
    expected[0] = 0x00;
    expected[1] = 0x01;
    let start = block.len() - tail;
    expected[start - 1] = 0x00;
    expected[start..start + info.len()].copy_from_slice(info);
    expected[start + info.len()..].copy_from_slice(&digest[..length]);

    same(&block, &expected)
}

/// MGF1: a hash stretched to any length by counting into it.
fn mgf1(hash: Hash, seed: &[u8], out: &mut [u8]) {
    let mut counter: u32 = 0;
    let mut at = 0;
    while at < out.len() {
        let mut digest = [0u8; 64];
        let length = hash.digest(&[seed, &counter.to_be_bytes()], &mut digest);
        let take = length.min(out.len() - at);
        out[at..at + take].copy_from_slice(&digest[..take]);
        at += take;
        counter += 1;
    }
}

/// RSA-PSS. The salt length must be given; TLS 1.3 fixes it at the hash
/// length, and a certificate signed with PSS carries it in the
/// parameters.
pub fn verify_pss(
    key: &PublicKey,
    hash: Hash,
    message: &[&[u8]],
    signature: &[u8],
    salt_length: usize,
) -> bool {
    let Some(block) = key.open(signature) else {
        return false;
    };
    let hash_length = hash.length();
    // The encoded block is one bit shorter than the modulus, which
    // matters when the modulus length is a whole number of bytes plus
    // one bit - then the block is a byte shorter than the signature.
    let bits = key.modulus.bits() - 1;
    let encoded_length = (bits + 7) / 8;
    if encoded_length > block.len() {
        return false;
    }
    // Any leading bytes beyond the encoded length must be zero.
    let skipped = block.len() - encoded_length;
    for &byte in &block[..skipped] {
        if byte != 0 {
            return false;
        }
    }
    let encoded = &block[skipped..];

    if encoded_length < hash_length + salt_length + 2 {
        return false;
    }
    if encoded[encoded_length - 1] != 0xBC {
        return false;
    }

    let masked_length = encoded_length - hash_length - 1;
    let masked = &encoded[..masked_length];
    let their_hash = &encoded[masked_length..encoded_length - 1];

    // The top bits that the block does not use must be clear.
    let spare = 8 * encoded_length - bits;
    if spare > 0 && masked[0] >> (8 - spare) != 0 {
        return false;
    }

    // At most a key's length.
    let mut mask = alloc::vec![0u8; masked_length];
    mgf1(hash, their_hash, &mut mask);
    // At most a key's length.
    let mut db = alloc::vec![0u8; masked_length];
    for i in 0..masked_length {
        db[i] = masked[i] ^ mask[i];
    }
    if spare > 0 {
        db[0] &= 0xFF >> spare;
    }

    // Zeros, then a single 0x01, then the salt.
    let zeros = masked_length - salt_length - 1;
    for &byte in &db[..zeros] {
        if byte != 0 {
            return false;
        }
    }
    if db[zeros] != 0x01 {
        return false;
    }
    let salt = &db[zeros + 1..];

    let mut message_hash = [0u8; 64];
    let length = hash.digest(message, &mut message_hash);
    let mut recomputed = [0u8; 64];
    hash.digest(
        &[&[0u8; 8][..], &message_hash[..length], salt],
        &mut recomputed,
    );
    same(&recomputed[..hash_length], their_hash)
}
