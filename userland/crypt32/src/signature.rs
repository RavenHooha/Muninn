//! `CryptVerifyCertificateSignatureEx`, and what a program asks for that
//! would need a private key or a signed message, which there are none of.

use core::ffi::c_void;

use crate::cert;
use crate::store::{self, Blob, PublicKeyInfo, X509_ASN_ENCODING};
use crate::sys::fail;
use crate::verify::{self, PublicKey, Signed};
use crate::{ascii_lower, chain_box, CRYPT_E_ASN1_BADTAG, ERROR_FILE_NOT_FOUND, ERROR_NOT_SUPPORTED, E_INVALIDARG};

const NTE_BAD_SIGNATURE: u32 = 0x8009_0006;
const NTE_BAD_ALGID: u32 = 0x8009_0008;
const CRYPT_E_NO_KEY_PROPERTY: u32 = 0x8009_200B;

const SUBJECT_BLOB: u32 = 1;
const SUBJECT_CERT: u32 = 2;
const ISSUER_PUBKEY: u32 = 1;
const ISSUER_CERT: u32 = 2;
const ISSUER_CHAIN: u32 = 3;

/// Whether a certificate - or anything else signed the same way, given
/// as its bytes - was signed with a key, given as itself, as a
/// certificate or as the certificate a chain is for. TRUE only when the
/// signature has been computed and is good. That is all TRUE says: not
/// that the key's owner may sign certificates, nor that anyone trusts
/// them, which is what `CertGetCertificateChain` is for.
///
/// - One that does not match is NTE_BAD_SIGNATURE.
/// - An algorithm that is not checked is NTE_BAD_ALGID, SHA-1, MD5 and
///   MD2 among them (verify.rs): Windows still checks those, and here it
///   is not called good for lack of having looked.
/// - Revocation lists by context and OCSP responses, and an unsigned
///   "signature" that is only a hash (no issuer), are not implemented:
///   E_INVALIDARG, before anything is looked at.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn CryptVerifyCertificateSignatureEx(
    _provider: usize, encoding: u32, subject_kind: u32, subject: *const c_void, issuer_kind: u32,
    issuer: *const c_void, _flags: u32, _extra: *mut c_void,
) -> i32 {
    if encoding & 0xFFFF != X509_ASN_ENCODING {
        return fail(ERROR_FILE_NOT_FOUND, 0);
    }
    if subject.is_null() || issuer.is_null() {
        return fail(E_INVALIDARG, 0);
    }
    let owner;
    let bits;
    let key = match issuer_kind {
        ISSUER_PUBKEY => {
            let info = unsafe { &*(issuer as *const PublicKeyInfo) };
            if info.algorithm.oid.is_null() || info.key.data.is_null() {
                return fail(E_INVALIDARG, 0);
            }
            let Some(oid) = cert::oid_body(&unsafe { ascii_lower(info.algorithm.oid, 128) }) else {
                return fail(E_INVALIDARG, 0);
            };
            let p = &info.algorithm.parameters;
            // RSA's parameters are a NULL. A key put together by hand may
            // leave them out.
            let parameters: &[u8] = if p.size == 0 || p.data.is_null() {
                &[crate::asn1::NULL, 0]
            } else {
                unsafe { core::slice::from_raw_parts(p.data, p.size as usize) }
            };
            bits = unsafe { core::slice::from_raw_parts(info.key.data, info.key.size as usize) };
            PublicKey { kind: cert::key_kind(&oid, Some(parameters), bits, info.key.unused_bits.min(255) as u8), bits }
        }
        ISSUER_CERT => {
            let Some(c) = (unsafe { store::context(issuer) }) else { return fail(E_INVALIDARG, 0) };
            PublicKey::of(&c.cert)
        }
        ISSUER_CHAIN => {
            let Some(b) = (unsafe { chain_box(issuer) }) else { return fail(E_INVALIDARG, 0) };
            owner = unsafe { &*b.contexts[0] };
            PublicKey::of(&owner.cert)
        }
        _ => return fail(E_INVALIDARG, 0),
    };
    let verdict = match subject_kind {
        SUBJECT_CERT => {
            let Some(c) = (unsafe { store::context(subject) }) else { return fail(E_INVALIDARG, 0) };
            verify::signed_with(&c.cert, key)
        }
        SUBJECT_BLOB => {
            let blob = unsafe { &*(subject as *const Blob) };
            if blob.data.is_null() {
                return fail(E_INVALIDARG, 0);
            }
            let whole = unsafe { core::slice::from_raw_parts(blob.data, blob.size as usize) };
            // A certificate is held to a certificate's rules; anything
            // else is only its three parts.
            match cert::parse(whole) {
                Some(c) => verify::signed_with(&c, key),
                None => match verify::signed_content(whole, key) {
                    Some(v) => v,
                    None => return fail(CRYPT_E_ASN1_BADTAG, 0),
                },
            }
        }
        _ => return fail(E_INVALIDARG, 0),
    };
    match verdict {
        // A good signature by a small key is a good signature; that the
        // key is too small is the chain's to say.
        Signed::Good | Signed::Weak => 1,
        Signed::Bad => fail(NTE_BAD_SIGNATURE, 0),
        Signed::Forgeable | Signed::Unsupported => fail(NTE_BAD_ALGID, 0),
    }
}

/// `CryptAcquireCertificatePrivateKey`: a handle on the private key that
/// goes with a certificate. None here has one.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn CryptAcquireCertificatePrivateKey(
    context: *const c_void, _flags: u32, _parameters: *mut c_void, key: *mut usize, spec: *mut u32,
    caller_frees: *mut i32,
) -> i32 {
    unsafe {
        if !key.is_null() {
            key.write_unaligned(0);
        }
        if !spec.is_null() {
            spec.write_unaligned(0);
        }
        if !caller_frees.is_null() {
            caller_frees.write_unaligned(0);
        }
        if key.is_null() || store::context(context).is_none() {
            return fail(E_INVALIDARG, 0);
        }
    }
    fail(CRYPT_E_NO_KEY_PROPERTY, 0)
}

/// `CryptQueryObject`: what kind of cryptographic thing a file or a
/// block of memory is, opened. Chromium uses it for one purpose, to read
/// the signer out of a program file's signature for its reports about
/// software that gets in its way. There is no reader for PKCS #7 here,
/// so it is ERROR_NOT_SUPPORTED, which Chromium takes for an unsigned
/// file.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "system" fn CryptQueryObject(
    _object_kind: u32, _object: *const c_void, _contents: u32, _formats: u32, _flags: u32, encoding: *mut u32,
    content: *mut u32, format: *mut u32, store: *mut *mut c_void, message: *mut *mut c_void,
    context: *mut *const c_void,
) -> i32 {
    unsafe {
        for out in [encoding, content, format] {
            if !out.is_null() {
                out.write_unaligned(0);
            }
        }
        for out in [store, message, context as *mut *mut c_void] {
            if !out.is_null() {
                out.write_unaligned(core::ptr::null_mut());
            }
        }
    }
    fail(ERROR_NOT_SUPPORTED, 0)
}

/// `CryptMsgGetParam`: a part of an open message. Nothing opens one, so
/// no handle is good.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn CryptMsgGetParam(
    _message: *mut c_void, _part: u32, _index: u32, _into: *mut c_void, _size: *mut u32,
) -> i32 {
    fail(E_INVALIDARG, 0)
}

/// `CryptMsgClose`: closing nothing is fine, and there is nothing else
/// to close.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn CryptMsgClose(message: *mut c_void) -> i32 {
    if message.is_null() { 1 } else { fail(E_INVALIDARG, 0) }
}
