//! The two ciphers behind `CryptProtectData` and `CryptProtectMemory`,
//! apart from where their keys come from (protect.rs), so that they can
//! be run and checked on the host. Both are made of the kernel's SHA-256
//! and ChaCha20-Poly1305 (crypto.rs), whose published vectors run at
//! every boot.

use crate::crypto;
use alloc::vec::Vec;

// ---- data, to be kept -------------------------------------------------

/// What a protected blob starts with. It is this project's own form:
/// Windows cannot read one of these, nor this one of Windows'.
const MAGIC: &[u8; 8] = b"MuninnDP";
const VERSION: u32 = 1;
/// The magic, the version, the caller's flags, which key, a salt.
const HEADER: usize = 8 + 4 + 4 + 16 + 32;
const TAG: usize = 16;

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Refused {
    /// Not one of these blobs, or one that has been changed, or the
    /// wrong entropy: they look the same, and should.
    Invalid,
    /// Sealed under another key: another machine's, or this one's before
    /// its key file was lost.
    OtherKey,
}

/// A name for a key that says nothing about it.
fn key_name(key: &[u8; 32]) -> [u8; 16] {
    let mut out = [0u8; 16];
    out.copy_from_slice(&crypto::hmac_sha256(key, &[b"Muninn DP key name"])[..16]);
    out
}

/// The key for one blob: from the machine's key, the blob's own salt and
/// the caller's entropy. The salt is 32 random bytes, so no two blobs
/// share a key and the nonce can be a constant.
fn blob_key(key: &[u8; 32], salt: &[u8], entropy: &[u8]) -> [u8; 32] {
    let secret = crypto::hkdf_extract(salt, key);
    // The entropy is hashed so that its length cannot run into anything.
    let mut info = Vec::from(&b"Muninn DP blob"[..]);
    info.extend_from_slice(&crypto::sha256(entropy));
    let mut out = [0u8; 32];
    crypto::hkdf_expand(&secret, &info, &mut out);
    out
}

/// Seals data with its description, a UTF-16 string. The header is not
/// secret and cannot be changed either: it is what the tag covers beside
/// the ciphertext.
pub fn protect(key: &[u8; 32], salt: &[u8; 32], flags: u32, entropy: &[u8], description: &[u16], data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEADER + 4 + description.len() * 2 + data.len() + TAG);
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&VERSION.to_le_bytes());
    out.extend_from_slice(&flags.to_le_bytes());
    out.extend_from_slice(&key_name(key));
    out.extend_from_slice(salt);
    out.extend_from_slice(&(description.len() as u32).to_le_bytes());
    for unit in description {
        out.extend_from_slice(&unit.to_le_bytes());
    }
    out.extend_from_slice(data);
    let length = out.len() - HEADER;
    out.resize(out.len() + TAG, 0);
    let (header, body) = out.split_at_mut(HEADER);
    let _ = crypto::seal(&blob_key(key, salt, entropy), &[0; 12], header, body, length);
    out
}

/// Opens one: the description and the data, or why not. Nothing is given
/// back that did not verify.
pub fn unprotect(key: &[u8; 32], entropy: &[u8], blob: &[u8]) -> Result<(Vec<u16>, Vec<u8>), Refused> {
    if blob.len() < HEADER + 4 + TAG || &blob[..8] != MAGIC || blob[8..12] != VERSION.to_le_bytes() {
        return Err(Refused::Invalid);
    }
    let (header, sealed) = blob.split_at(HEADER);
    if header[16..32] != key_name(key) {
        return Err(Refused::OtherKey);
    }
    let mut body = Vec::from(sealed);
    let length = crypto::open(&blob_key(key, &header[32..64], entropy), &[0; 12], header, &mut body)
        .ok_or(Refused::Invalid)?;
    body.truncate(length);
    let count = u32::from_le_bytes([body[0], body[1], body[2], body[3]]) as usize;
    let end = count.checked_mul(2).and_then(|n| n.checked_add(4)).filter(|&n| n <= length).ok_or(Refused::Invalid)?;
    let description = body[4..end].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    let data = body[end..].to_vec();
    wipe(&mut body);
    Ok((description, data))
}

/// Overwrites what should not be left lying in freed memory. Volatile,
/// so the compiler cannot see that nobody reads it and leave it out.
pub fn wipe(bytes: &mut [u8]) {
    for b in bytes {
        unsafe { (b as *mut u8).write_volatile(0) };
    }
}

// ---- memory, to be used again soon ------------------------------------

/// The multiple a block must be, CRYPTPROTECTMEMORY_BLOCK_SIZE.
pub const BLOCK: usize = 16;

/// Enciphers memory where it lies, or deciphers it.
///
/// The length may not change, so there is nowhere to put a nonce or a
/// tag, and a plain stream cipher would then be the same stream over
/// every block: two of them combined would give away both. This is a
/// four-round Feistel network over the whole of the memory instead
/// (Luby and Rackoff, 1988), each round's function being HMAC-SHA-256 of
/// one half stretched by ChaCha20 over the other. Any change to the
/// input changes all of the output. The same bytes enciphered twice do
/// come out the same, as they do on Windows, and there is no telling
/// whether what is deciphered was ever enciphered.
pub fn memory(key: &[u8; 32], bytes: &mut [u8], enciphering: bool) {
    let half = bytes.len() / 2;
    let (left, right) = bytes.split_at_mut(half);
    for step in 0..4u8 {
        let round = if enciphering { step } else { 3 - step };
        let (from, onto) = if round % 2 == 0 { (&*right, &mut *left) } else { (&*left, &mut *right) };
        let length = (from.len() as u64).to_le_bytes();
        let stream = crypto::hmac_sha256(key, &[b"Muninn memory", &[round], &length, from]);
        crypto::chacha20(&stream, 0, &[0; 12], onto);
    }
}
