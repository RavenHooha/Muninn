//! Whether one certificate's signature was made by another's key.
//!
//! The arithmetic is the kernel's (rsa.rs, ecdsa.rs, bigint.rs, the
//! hashes), shared by path rather than copied, so there is one
//! implementation of each to get right and its published vectors run at
//! every boot. What is here is the choosing: which hash, which padding,
//! which curve - and the refusals.
//!
//! Refused, and why:
//!
//! - SHA-1, MD5 and MD2 signatures: forgeable (SHA-1 collisions since
//!   2017; MD5 was used to forge an authority in 2008). Not computed,
//!   so not verified: IS_NOT_SIGNATURE_VALID with HAS_WEAK_SIGNATURE,
//!   which no caller flag overrides. Stricter than Windows, which still
//!   accepts them under a root outside Microsoft's program.
//! - RSA keys under 2048 bits: verified, and reported weak
//!   (HAS_WEAK_SIGNATURE) when good. The CA/Browser Forum has
//!   required 2048 since 2014.
//! - RSA keys over 4096 bits: unsupported (the arithmetic stops there),
//!   so a signature by one does not verify.
//! - A key and a scheme that do not belong together: an EC key with an
//!   RSA signature, a P-256 key with a P-384 point. Each key verifies
//!   only the one kind of signature it was made for.

use crate::asn1::{self, Reader};
use crate::cert::{Cert, Key};
use crate::rsa::Hash;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Signed {
    Good,
    /// Did not verify.
    Bad,
    /// Verified, but with a key too small to be trusted: the signature
    /// is good and the key is weak. Reported HAS_WEAK_SIGNATURE.
    Weak,
    /// Over a forgeable hash (SHA-1, MD5, MD2), which is not computed
    /// here: never verified, so never believed. Reported
    /// IS_NOT_SIGNATURE_VALID and HAS_WEAK_SIGNATURE, and no caller flag
    /// makes it good. (It used to be Weak alone, which the
    /// IGNORE_WEAK_SIGNATURE flag let through unverified - found by the
    /// review.)
    Forgeable,
    /// An algorithm or key this cannot check.
    Unsupported,
}

const RSA_MD2: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x02];
const RSA_MD5: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x04];
const ECDSA_SHA1: &[u8] = &[0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x04, 0x01];
/// 1.3.14.3.2.29, the old OIW spelling of sha1WithRSA.
const OIW_RSA_SHA1: &[u8] = &[0x2B, 0x0E, 0x03, 0x02, 0x1D];

enum Scheme {
    Pkcs1(Hash),
    Pss(Hash, usize),
    Ecdsa(Hash),
}

/// Whether the hash in an algorithm identifier is one of the forgeable
/// ones.
pub fn weak_algorithm(oid: &[u8]) -> bool {
    oid == asn1::RSA_SHA1 || oid == RSA_MD5 || oid == RSA_MD2 || oid == ECDSA_SHA1 || oid == OIW_RSA_SHA1
}

fn scheme(cert: &Cert) -> Result<Scheme, Signed> {
    let oid = cert.bytes(cert.signature_algorithm);
    let parameters = cert.signature_parameters.map(|p| cert.bytes(p));
    if weak_algorithm(oid) {
        return Err(Signed::Forgeable);
    }
    // PKCS#1 v1.5 names NULL parameters; RFC 4055 lets them be absent.
    let null_or_none = parameters.is_none() || parameters == Some(&[asn1::NULL, 0][..]);
    if oid == asn1::RSA_SHA256 && null_or_none {
        return Ok(Scheme::Pkcs1(Hash::Sha256));
    }
    if oid == asn1::RSA_SHA384 && null_or_none {
        return Ok(Scheme::Pkcs1(Hash::Sha384));
    }
    if oid == asn1::RSA_SHA512 && null_or_none {
        return Ok(Scheme::Pkcs1(Hash::Sha512));
    }
    // ECDSA's identifiers carry no parameters at all (RFC 5758).
    if parameters.is_none() {
        if oid == asn1::ECDSA_SHA256 {
            return Ok(Scheme::Ecdsa(Hash::Sha256));
        }
        if oid == asn1::ECDSA_SHA384 {
            return Ok(Scheme::Ecdsa(Hash::Sha384));
        }
        if oid == asn1::ECDSA_SHA512 {
            return Ok(Scheme::Ecdsa(Hash::Sha512));
        }
    }
    if oid == asn1::RSA_PSS {
        return pss(parameters.ok_or(Signed::Unsupported)?);
    }
    Err(Signed::Unsupported)
}

/// RSASSA-PSS-params (RFC 4055): the hash, MGF1 over the same hash, a
/// salt length, trailer 1. Every field's default is SHA-1, so a missing
/// hash is a weak signature rather than an absent one.
fn pss(parameters: &[u8]) -> Result<Scheme, Signed> {
    let mut outer = Reader::new(parameters);
    let mut fields = outer.sequence().ok_or(Signed::Unsupported)?;
    if !outer.done() {
        return Err(Signed::Unsupported);
    }
    let hash_oid = |body: &[u8]| -> Option<Hash> {
        let mut r = Reader::new(body);
        let mut id = r.sequence()?;
        if !r.done() {
            return None;
        }
        let oid = id.expect(asn1::OID)?;
        // Parameters NULL or absent.
        if !id.done() {
            let null = id.expect(asn1::NULL)?;
            if !null.is_empty() || !id.done() {
                return None;
            }
        }
        if oid == asn1::SHA256 {
            Some(Hash::Sha256)
        } else if oid == asn1::SHA384 {
            Some(Hash::Sha384)
        } else if oid == asn1::SHA512 {
            Some(Hash::Sha512)
        } else {
            None
        }
    };
    let Some(hash_field) = fields.maybe(0xA0) else { return Err(Signed::Forgeable) };
    let hash = hash_oid(hash_field).ok_or(Signed::Unsupported)?;
    let Some(mgf_field) = fields.maybe(0xA1) else { return Err(Signed::Forgeable) };
    {
        let mut r = Reader::new(mgf_field);
        let mut mgf = r.sequence().ok_or(Signed::Unsupported)?;
        if !r.done() || mgf.expect(asn1::OID) != Some(asn1::MGF1) {
            return Err(Signed::Unsupported);
        }
        let inner = mgf.element().ok_or(Signed::Unsupported)?;
        if !mgf.done() || hash_oid(inner.whole) != Some(hash) {
            return Err(Signed::Unsupported);
        }
    }
    let salt = match fields.maybe(0xA2) {
        Some(body) => {
            let mut r = Reader::new(body);
            let digits = r.expect(asn1::INTEGER).and_then(asn1::unsigned).ok_or(Signed::Unsupported)?;
            if !r.done() || digits.len() > 2 {
                return Err(Signed::Unsupported);
            }
            digits.iter().fold(0usize, |v, &b| (v << 8) | b as usize)
        }
        None => 20,
    };
    if let Some(body) = fields.maybe(0xA3) {
        let mut r = Reader::new(body);
        if r.expect(asn1::INTEGER) != Some(&[1][..]) || !r.done() {
            return Err(Signed::Unsupported);
        }
    }
    if !fields.done() {
        return Err(Signed::Unsupported);
    }
    Ok(Scheme::Pss(hash, salt))
}

/// The bits of an RSA key's modulus, or None for a key that is not one.
pub fn rsa_bits(cert: &Cert) -> Option<usize> {
    if cert.key != Key::Rsa {
        return None;
    }
    let (modulus, _) = rsa_parts(cert)?;
    let mut bits = modulus.len() * 8;
    if let Some(&first) = modulus.first() {
        bits -= first.leading_zeros() as usize;
    }
    Some(bits)
}

fn rsa_parts(cert: &Cert) -> Option<(&[u8], &[u8])> {
    let mut inner = Reader::new(cert.bytes(cert.key_bits));
    let mut pair = inner.sequence()?;
    let modulus = asn1::unsigned(pair.expect(asn1::INTEGER)?)?;
    let exponent = asn1::unsigned(pair.expect(asn1::INTEGER)?)?;
    Some((modulus, exponent))
}

/// Whether the key is too small to be trusted at all.
pub fn weak_key(cert: &Cert) -> bool {
    matches!(rsa_bits(cert), Some(bits) if bits < 2048)
}

/// Whether `child`'s signature was made by `issuer`'s key.
pub fn signed_by(child: &Cert, issuer: &Cert) -> Signed {
    if !child.algorithms_agree {
        return Signed::Bad;
    }
    let scheme = match scheme(child) {
        Ok(s) => s,
        Err(e) => return e,
    };
    let tbs = child.bytes(child.tbs);
    let signature = child.bytes(child.signature);
    match (issuer.key, scheme) {
        // An RSA key under 2048 bits: the arithmetic is still done, and
        // a signature that verifies is reported weak, one that does not,
        // bad. (Under 1024 bits the key does not load: unsupported.)
        (Key::Rsa, Scheme::Pkcs1(hash)) => {
            let Some(key) = rsa_key(issuer) else { return Signed::Unsupported };
            let good = crate::rsa::verify_pkcs1(&key, hash, &[tbs], signature);
            if !good { Signed::Bad } else if weak_key(issuer) { Signed::Weak } else { Signed::Good }
        }
        (Key::Rsa, Scheme::Pss(hash, salt)) => {
            let Some(key) = rsa_key(issuer) else { return Signed::Unsupported };
            let good = crate::rsa::verify_pss(&key, hash, &[tbs], signature, salt);
            if !good { Signed::Bad } else if weak_key(issuer) { Signed::Weak } else { Signed::Good }
        }
        (Key::P256, Scheme::Ecdsa(hash)) | (Key::P384, Scheme::Ecdsa(hash)) => {
            let curve = if issuer.key == Key::P256 { crate::ecdsa::Curve::P256 } else { crate::ecdsa::Curve::P384 };
            let mut digest = [0u8; 64];
            let length = hash.digest(&[tbs], &mut digest);
            if crate::ecdsa::verify(curve, issuer.bytes(issuer.key_bits), &digest[..length], signature) {
                Signed::Good
            } else {
                Signed::Bad
            }
        }
        (Key::Other, _) => Signed::Unsupported,
        // A key used with a scheme it was not made for.
        _ => Signed::Bad,
    }
}

fn rsa_key(cert: &Cert) -> Option<alloc::boxed::Box<crate::rsa::PublicKey>> {
    let (modulus, exponent) = rsa_parts(cert)?;
    Some(alloc::boxed::Box::new(crate::rsa::PublicKey::new(modulus, exponent)?))
}

/// The hash Windows calls a certificate's "signature hash"
/// (CERT_SIGNATURE_HASH_PROP_ID): the to-be-signed part hashed with the
/// signature's own hash. Windows' list of certificates it refuses names
/// entries this way. Worked out by comparing the property Windows stores
/// beside each root against the root (it held for every root whose hash
/// can be computed here); None for algorithms not computed here.
pub fn signature_hash(cert: &Cert) -> Option<alloc::vec::Vec<u8>> {
    let oid = cert.bytes(cert.signature_algorithm);
    let tbs = cert.bytes(cert.tbs);
    let mut out = [0u8; 64];
    let n = if oid == asn1::RSA_SHA1 || oid == ECDSA_SHA1 || oid == OIW_RSA_SHA1 {
        out[..20].copy_from_slice(&crate::digest::sha1(tbs));
        20
    } else if oid == RSA_MD5 {
        out[..16].copy_from_slice(&crate::digest::md5(tbs));
        16
    } else {
        match scheme(cert) {
            Ok(Scheme::Pkcs1(h)) | Ok(Scheme::Pss(h, _)) | Ok(Scheme::Ecdsa(h)) => h.digest(&[tbs], &mut out),
            Err(_) => return None,
        }
    };
    Some(alloc::vec::Vec::from(&out[..n]))
}
