//! Finding certificates in a store, and reading what is said about one:
//! its properties, the purposes it is for, its names, its dates.
//!
//! This is the part of crypt32 Chromium's certificate verifier stands on
//! (net/cert/internal/trust_store_win.cc). It walks the machine's
//! stores, looks certificates up by name and by hash, and asks each
//! root which purposes it is for; from the answers it decides on its own
//! what to trust. So nothing here may say more than is known: a purpose
//! list that does not decode is a failure and not an empty one, because
//! "no list" means "every purpose".

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use core::ffi::c_void;

use crate::cert::{self, Cert};
use crate::namestr::{self, Party, Wanted};
use crate::store::{self, Blob, CertInfo, Ctx, PublicKeyInfo};
use crate::sys::{self, fail};
use crate::{ascii_lower, chain, chain_box, digest, rootstore, verify};
use crate::{CRYPT_E_ASN1_BADTAG, CRYPT_E_NOT_FOUND, ERROR_MORE_DATA, ERROR_NOT_SUPPORTED, E_INVALIDARG};

// ---- properties -------------------------------------------------------------

const SHA1_HASH: u32 = 3;
const MD5_HASH: u32 = 4;
const ENHKEY_USAGE: u32 = 9;
const FRIENDLY_NAME: u32 = 11;
const ACCESS_STATE: u32 = 14;
const SIGNATURE_HASH: u32 = 15;
const KEY_IDENTIFIER: u32 = 20;
const SHA256_HASH: u32 = 107;
const SHA1_SHA256_HASH: u32 = 129;

/// The value of a property, from the certificate where it is something
/// that can be worked out and otherwise as it was filed. A hash is
/// always worked out: what a store says a certificate's hash is is not
/// evidence of it.
pub fn property(ctx: &Ctx, id: u32) -> Option<Vec<u8>> {
    let c = &ctx.cert;
    match id {
        SHA1_HASH => return Some(c.thumbprint.to_vec()),
        MD5_HASH => return Some(digest::md5(&c.der).to_vec()),
        SHA256_HASH => return Some(crate::crypto::sha256(&c.der).to_vec()),
        SHA1_SHA256_HASH => {
            let mut both = c.thumbprint.to_vec();
            both.extend_from_slice(&crate::crypto::sha256(&c.der));
            return Some(both);
        }
        SIGNATURE_HASH => return verify::signature_hash(c),
        ACCESS_STATE => {
            let store = ctx.public.store;
            let access = if store.is_null() { 0 } else { unsafe { (*store).access } };
            return Some(access.to_le_bytes().to_vec());
        }
        _ => {}
    }
    if let Some((_, value)) = ctx.properties.lock().iter().find(|(i, _)| *i == id) {
        return Some(value.clone());
    }
    if id == KEY_IDENTIFIER {
        return Some(match c.subject_key_id {
            Some(s) => c.bytes(s).to_vec(),
            None => digest::sha1(c.spki_bytes()).to_vec(),
        });
    }
    None
}

/// Answers a call that returns `value` in a buffer of the caller's: the
/// size alone if there is no buffer, ERROR_MORE_DATA and the size if it
/// is too small.
unsafe fn hand_over(value: &[u8], into: *mut u8, size: *mut u32) -> i32 {
    let room = unsafe { size.read_unaligned() } as usize;
    unsafe { size.write_unaligned(value.len() as u32) };
    if into.is_null() {
        return 1;
    }
    if room < value.len() {
        return fail(ERROR_MORE_DATA, 0);
    }
    unsafe { core::ptr::copy_nonoverlapping(value.as_ptr(), into, value.len()) };
    1
}

/// `CertGetCertificateContextProperty`. What a certificate does not have
/// is CRYPT_E_NOT_FOUND, and that is always the answer about a private
/// key: there are none here (rootstore.rs leaves out what Windows filed
/// about its own).
#[unsafe(no_mangle)]
pub unsafe extern "system" fn CertGetCertificateContextProperty(
    context: *const c_void, id: u32, into: *mut u8, size: *mut u32,
) -> i32 {
    let Some(ctx) = (unsafe { store::context(context) }) else { return fail(E_INVALIDARG, 0) };
    if size.is_null() {
        return fail(E_INVALIDARG, 0);
    }
    match property(ctx, id) {
        Some(value) => unsafe { hand_over(&value, into, size) },
        None => {
            unsafe { size.write_unaligned(0) };
            fail(CRYPT_E_NOT_FOUND, 0)
        }
    }
}

// ---- purposes ----------------------------------------------------------------

const EXT_ONLY: u32 = 0x2;
const PROP_ONLY: u32 = 0x4;

/// The purposes a certificate is for: Ok(None) for every purpose, and
/// Err when the extension or the property is there and does not decode.
///
/// Both the certificate's own extension and the property its store files
/// beside it can limit it, and what is left is what both allow.
pub fn purposes(ctx: &Ctx, flags: u32) -> Result<Option<Vec<Vec<u8>>>, ()> {
    let c = &ctx.cert;
    let extension = if flags & PROP_ONLY != 0 && flags & EXT_ONLY == 0 {
        None
    } else {
        match &c.ext_key_usage {
            Some(list) => Some(list.iter().map(|&s| c.bytes(s).to_vec()).collect::<Vec<_>>()),
            None if c.extensions.iter().any(|e| c.bytes(e.oid) == cert::OID_EXT_KEY_USAGE) => return Err(()),
            None => None,
        }
    };
    let filed = if flags & EXT_ONLY != 0 && flags & PROP_ONLY == 0 {
        None
    } else {
        match property(ctx, ENHKEY_USAGE) {
            Some(value) => Some(rootstore::decode_purposes(&value).ok_or(())?),
            None => None,
        }
    };
    Ok(match (extension, filed) {
        (Some(mut e), Some(f)) => {
            e.retain(|oid| f.contains(oid));
            Some(e)
        }
        (one, other) => one.or(other),
    })
}

/// `CertGetEnhancedKeyUsage`: the purposes as a CERT_ENHKEY_USAGE, a
/// count and an array of strings, all in the caller's buffer.
///
/// An empty list means two opposite things, and the documentation has
/// the caller tell them apart by the last error: CRYPT_E_NOT_FOUND for
/// "nothing limits it, it is good for everything", 0 for "it is good for
/// nothing". Both are successes, and both are set here every time.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn CertGetEnhancedKeyUsage(
    context: *const c_void, flags: u32, usage: *mut u8, size: *mut u32,
) -> i32 {
    let Some(ctx) = (unsafe { store::context(context) }) else { return fail(E_INVALIDARG, 0) };
    if size.is_null() {
        return fail(E_INVALIDARG, 0);
    }
    let Ok(found) = purposes(ctx, flags) else { return fail(CRYPT_E_ASN1_BADTAG, 0) };
    let any = found.is_none();
    let mut texts: Vec<Vec<u8>> = Vec::new();
    for oid in found.unwrap_or_default() {
        // One that cannot be written down cannot be left out either: the
        // list would then be shorter than it is.
        let Some(mut text) = cert::oid_text(&oid) else { return fail(CRYPT_E_ASN1_BADTAG, 0) };
        text.push(0);
        texts.push(text);
    }
    const HEAD: usize = 16;
    let need = HEAD + texts.len() * 8 + texts.iter().map(|t| t.len()).sum::<usize>();
    let room = unsafe { size.read_unaligned() } as usize;
    unsafe { size.write_unaligned(need as u32) };
    if !usage.is_null() {
        if room < need {
            return fail(ERROR_MORE_DATA, 0);
        }
        unsafe {
            let list = usage.add(HEAD) as *mut *const u8;
            let mut at = usage.add(HEAD + texts.len() * 8);
            (usage as *mut u64).write_unaligned(texts.len() as u64);
            (usage.add(8) as *mut *const c_void)
                .write_unaligned(if texts.is_empty() { core::ptr::null() } else { list as *const c_void });
            for (i, text) in texts.iter().enumerate() {
                core::ptr::copy_nonoverlapping(text.as_ptr(), at, text.len());
                list.add(i).write_unaligned(at);
                at = at.add(text.len());
            }
        }
    }
    fail(if any { CRYPT_E_NOT_FOUND } else { 0 }, 1)
}

/// `CertGetIntendedKeyUsage`: the bits of the key usage extension, first
/// byte first. FALSE with the last error 0 when there is no such
/// extension, as documented; the caller's bytes are zeros then.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn CertGetIntendedKeyUsage(
    _encoding: u32, info: *const CertInfo, into: *mut u8, length: u32,
) -> i32 {
    if info.is_null() || (into.is_null() && length > 0) {
        return fail(E_INVALIDARG, 0);
    }
    for i in 0..length as usize {
        unsafe { into.add(i).write(0) };
    }
    let info = unsafe { &*info };
    if info.extensions.is_null() {
        return fail(0, 0);
    }
    for i in 0..info.extension_count as usize {
        let e = unsafe { &*info.extensions.add(i) };
        if e.oid.is_null() || unsafe { ascii_lower(e.oid, 16) } != b"2.5.29.15" || e.value.data.is_null() {
            continue;
        }
        let value = unsafe { bytes(&e.value) };
        let mut reader = crate::asn1::Reader::new(value);
        return match reader.expect(crate::asn1::BIT_STRING) {
            Some(bits) if reader.done() && !bits.is_empty() => {
                for (i, &b) in bits[1..].iter().take(length as usize).enumerate() {
                    unsafe { into.add(i).write(b) };
                }
                1
            }
            _ => fail(CRYPT_E_ASN1_BADTAG, 0),
        };
    }
    fail(0, 0)
}

// ---- dates and names -----------------------------------------------------------

/// `CertVerifyTimeValidity`: -1 before the certificate is valid, 1
/// after, 0 while it is. No time given is now.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn CertVerifyTimeValidity(time: *const u64, info: *const CertInfo) -> i32 {
    let mut at = 0u64;
    unsafe {
        if time.is_null() {
            sys::GetSystemTimeAsFileTime(&mut at);
        } else {
            at = time.read_unaligned();
        }
        if at < (*info).not_before {
            -1
        } else if at > (*info).not_after {
            1
        } else {
            0
        }
    }
}

unsafe fn bytes<'a>(b: &Blob) -> &'a [u8] {
    if b.data.is_null() { &[] } else { unsafe { core::slice::from_raw_parts(b.data, b.size as usize) } }
}

/// `CertCompareCertificateName`: whether two encoded names are the same,
/// byte for byte - which is how Windows compares them too, and how an
/// issuer is matched to a subject.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn CertCompareCertificateName(_encoding: u32, a: *const Blob, b: *const Blob) -> i32 {
    if a.is_null() || b.is_null() {
        return 0;
    }
    unsafe { (bytes(&*a) == bytes(&*b)) as i32 }
}

const NAME_ISSUER: u32 = 0x1;
const NAME_SEARCH_ALL: u32 = 0x2;
/// id-ce-issuerAltName, 2.5.29.18.
const ISSUER_ALT_NAME: &[u8] = &[0x55, 0x1D, 0x12];

/// The contents of the GeneralNames in an extension.
fn alternatives<'a>(c: &'a Cert, oid: &[u8]) -> Option<&'a [u8]> {
    let e = c.extensions.iter().find(|e| c.bytes(e.oid) == oid)?;
    let mut reader = crate::asn1::Reader::new(c.bytes(e.value));
    let names = reader.expect(crate::asn1::SEQUENCE)?;
    reader.done().then_some(names)
}

/// The strings `CertGetNameStringW` finds, one unless it is asked for
/// all the DNS names.
pub fn name_strings(ctx: &Ctx, kind: u32, flags: u32, style: u32, oid: &[u8]) -> Vec<String> {
    let c = &ctx.cert;
    let party = if flags & NAME_ISSUER != 0 {
        Party { name: c.issuer_bytes(), alt: alternatives(c, ISSUER_ALT_NAME) }
    } else {
        Party { name: c.subject_bytes(), alt: alternatives(c, cert::OID_SUBJECT_ALT_NAME) }
    };
    if flags & NAME_SEARCH_ALL != 0 {
        return if kind == 6 { namestr::all_dns(&party, flags) } else { Vec::new() };
    }
    let wanted = match kind {
        1 => Wanted::Email,
        2 => Wanted::Rdn(style),
        3 => Wanted::Attribute(oid),
        4 => Wanted::SimpleDisplay,
        5 => {
            // The name somebody gave it, a UTF-16 string.
            if let Some(v) = property(ctx, FRIENDLY_NAME) {
                let units = v.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).take_while(|&u| u != 0);
                return vec![char::decode_utf16(units).map(|c| c.unwrap_or('\u{FFFD}')).collect()];
            }
            Wanted::SimpleDisplay
        }
        6 => Wanted::Dns,
        7 => Wanted::Url,
        8 => Wanted::Principal,
        _ => return Vec::new(),
    };
    namestr::find(&party, &wanted, flags).into_iter().collect()
}

/// `CertGetNameStringW` (namestr.rs has the finding). The answer is how
/// many characters there are with the zero at the end, so 1 is "there is
/// no such name"; a buffer too small gets what fits, and its zero.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn CertGetNameStringW(
    context: *const c_void, kind: u32, flags: u32, parameter: *const c_void, into: *mut u16, room: u32,
) -> u32 {
    let mut out: Vec<u16> = Vec::new();
    if let Some(ctx) = unsafe { store::context(context) } {
        let mut style = namestr::SIMPLE;
        let mut oid = Vec::new();
        if !parameter.is_null() {
            match kind {
                2 => style = unsafe { (parameter as *const u32).read_unaligned() },
                3 => oid = cert::oid_body(&unsafe { ascii_lower(parameter as *const u8, 128) }).unwrap_or_default(),
                _ => {}
            }
        }
        for (i, name) in name_strings(ctx, kind, flags, style, &oid).iter().enumerate() {
            if i > 0 {
                out.push(0);
            }
            out.extend(name.encode_utf16());
        }
        // A list ends with a second zero, unless it is an empty one.
        if flags & NAME_SEARCH_ALL != 0 && !out.is_empty() {
            out.push(0);
        }
    }
    out.push(0);
    if into.is_null() || room == 0 {
        return out.len() as u32;
    }
    let n = out.len().min(room as usize);
    unsafe {
        core::ptr::copy_nonoverlapping(out.as_ptr(), into, n);
        into.add(n - 1).write_unaligned(0);
    }
    n as u32
}

// ---- finding --------------------------------------------------------------------

const COMPARE_ANY: u32 = 0;
const COMPARE_SHA1: u32 = 1;
const COMPARE_NAME: u32 = 2;
const COMPARE_MD5: u32 = 4;
const COMPARE_PROPERTY: u32 = 5;
const COMPARE_PUBLIC_KEY: u32 = 6;
const COMPARE_STR_A: u32 = 7;
const COMPARE_STR_W: u32 = 8;
const COMPARE_ENHKEY_USAGE: u32 = 10;
const COMPARE_SUBJECT_CERT: u32 = 11;
const COMPARE_ISSUER_OF: u32 = 12;
const COMPARE_EXISTING: u32 = 13;
const COMPARE_SIGNATURE_HASH: u32 = 14;
const COMPARE_KEY_IDENTIFIER: u32 = 15;
const COMPARE_HAS_PRIVATE_KEY: u32 = 21;
const COMPARE_SHA256: u32 = 22;
const COMPARE_SHA1_SHA256: u32 = 23;
const ISSUER_SIDE: u32 = 4;
const SUBJECT_SIDE: u32 = 7;

const FIND_OPTIONAL_USAGE: u32 = 0x1;
const FIND_NO_USAGE: u32 = 0x8;
const FIND_OR_USAGE: u32 = 0x10;
const FIND_VALID_USAGE: u32 = 0x20;

type Test = Box<dyn Fn(&Ctx) -> bool>;

/// What `CertFindCertificateInStore` is to look for, as a test. The
/// values searched for are copied, so the test outlives the caller's.
unsafe fn test(kind: u32, flags: u32, p: *const c_void) -> Result<Test, u32> {
    let compare = kind >> 16;
    if p.is_null() && !matches!(compare, COMPARE_ANY | COMPARE_ENHKEY_USAGE | COMPARE_HAS_PRIVATE_KEY) {
        return Err(E_INVALIDARG);
    }
    let side = kind & 0xFFFF;
    let by_property = |id: u32| -> Test {
        let wanted = unsafe { bytes(&*(p as *const Blob)) }.to_vec();
        Box::new(move |c| property(c, id).is_some_and(|v| v == wanted))
    };
    Ok(match compare {
        COMPARE_ANY => Box::new(|_| true),
        COMPARE_SHA1 => by_property(SHA1_HASH),
        COMPARE_MD5 => by_property(MD5_HASH),
        COMPARE_SHA256 => by_property(SHA256_HASH),
        COMPARE_SHA1_SHA256 => by_property(SHA1_SHA256_HASH),
        COMPARE_SIGNATURE_HASH => by_property(SIGNATURE_HASH),
        COMPARE_KEY_IDENTIFIER => by_property(KEY_IDENTIFIER),
        COMPARE_NAME if side == ISSUER_SIDE || side == SUBJECT_SIDE => {
            let wanted = unsafe { bytes(&*(p as *const Blob)) }.to_vec();
            Box::new(move |c| {
                wanted == if side == ISSUER_SIDE { c.cert.issuer_bytes() } else { c.cert.subject_bytes() }
            })
        }
        COMPARE_STR_A | COMPARE_STR_W if side == ISSUER_SIDE || side == SUBJECT_SIDE => {
            let mut wanted = String::new();
            for i in 0..4096 {
                let unit = unsafe {
                    if compare == COMPARE_STR_A {
                        (p as *const u8).add(i).read() as u16
                    } else {
                        (p as *const u16).add(i).read_unaligned()
                    }
                };
                if unit == 0 {
                    break;
                }
                wanted.push(char::from_u32(unit as u32).unwrap_or('\u{FFFD}'));
            }
            let wanted = wanted.to_lowercase();
            Box::new(move |c| {
                let name = if side == ISSUER_SIDE { c.cert.issuer_bytes() } else { c.cert.subject_bytes() };
                namestr::name_text(name, namestr::SIMPLE).to_lowercase().contains(&wanted)
            })
        }
        COMPARE_PROPERTY => {
            let id = unsafe { (p as *const u32).read_unaligned() };
            Box::new(move |c| property(c, id).is_some())
        }
        COMPARE_PUBLIC_KEY => {
            let key = unsafe { &*(p as *const PublicKeyInfo) };
            let oid = cert::oid_body(&unsafe { ascii_lower(key.algorithm.oid, 128) }).ok_or(E_INVALIDARG)?;
            let bits = unsafe { bytes(&Blob { size: key.key.size, data: key.key.data }) }.to_vec();
            Box::new(move |c| c.cert.bytes(c.cert.key_algorithm) == oid && c.cert.bytes(c.cert.key_bits) == bits)
        }
        COMPARE_SUBJECT_CERT => {
            let info = unsafe { &*(p as *const CertInfo) };
            let issuer = unsafe { bytes(&info.issuer) }.to_vec();
            // CERT_INFO's serial number is least significant byte first.
            let serial: Vec<u8> = unsafe { bytes(&info.serial) }.iter().rev().copied().collect();
            Box::new(move |c| c.cert.issuer_bytes() == issuer && c.cert.bytes(c.cert.serial) == serial)
        }
        COMPARE_ISSUER_OF => {
            let issuer = unsafe { store::context(p) }.ok_or(E_INVALIDARG)?.cert.issuer_bytes().to_vec();
            Box::new(move |c| c.cert.subject_bytes() == issuer)
        }
        COMPARE_EXISTING => {
            let der = unsafe { store::context(p) }.ok_or(E_INVALIDARG)?.cert.der.clone();
            Box::new(move |c| c.cert.der == der)
        }
        COMPARE_HAS_PRIVATE_KEY => Box::new(|_| false),
        COMPARE_ENHKEY_USAGE => {
            let wanted = if p.is_null() { Vec::new() } else { unsafe { usage_list(p) }.ok_or(E_INVALIDARG)? };
            Box::new(move |c| usage_matches(c, flags, &wanted))
        }
        _ => return Err(E_INVALIDARG),
    })
}

/// The identifiers in a CERT_ENHKEY_USAGE. One that is not an object
/// identifier stays in the list, as something nothing matches.
unsafe fn usage_list(p: *const c_void) -> Option<Vec<Vec<u8>>> {
    let count = unsafe { (p as *const u32).read_unaligned() } as usize;
    let list = unsafe { (p as *const *const *const u8).add(1).read_unaligned() };
    if count > 1024 || (count > 0 && list.is_null()) {
        return None;
    }
    let mut out = Vec::new();
    for i in 0..count {
        let text = unsafe { list.add(i).read_unaligned() };
        let oid = if text.is_null() { None } else { cert::oid_body(&unsafe { ascii_lower(text, 128) }) };
        out.push(oid.unwrap_or_else(|| vec![0xFF]));
    }
    Some(out)
}

fn usage_matches(c: &Ctx, flags: u32, wanted: &[Vec<u8>]) -> bool {
    let Ok(has) = purposes(c, if flags & FIND_VALID_USAGE != 0 { 0 } else { flags }) else { return false };
    if flags & FIND_VALID_USAGE == 0 {
        if flags & FIND_NO_USAGE != 0 {
            return has.is_none();
        }
        if has.is_none() {
            return flags & FIND_OPTIONAL_USAGE != 0;
        }
    }
    let Some(has) = has else { return true };
    if wanted.is_empty() {
        true
    } else if flags & FIND_OR_USAGE != 0 {
        wanted.iter().any(|w| has.contains(w))
    } else {
        wanted.iter().all(|w| has.contains(w))
    }
}

/// `CertFindCertificateInStore`: the next certificate after `previous`
/// that matches, with `previous` freed whatever happens. Searches by a
/// name's separate attributes, by key specification, by CERT_ID and by
/// where cross-certificates are published are not here, and are
/// E_INVALIDARG as a search type that is not valid is.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn CertFindCertificateInStore(
    handle: *mut c_void, _encoding: u32, flags: u32, kind: u32, parameter: *const c_void, previous: *const c_void,
) -> *const c_void {
    let null = core::ptr::null();
    let previous = unsafe { store::context(previous) };
    let found = match (unsafe { store::store(handle) }, unsafe { test(kind, flags, parameter) }) {
        (Some(s), Ok(wanted)) => store::next(s, previous, &*wanted).ok_or(CRYPT_E_NOT_FOUND),
        (None, _) => Err(E_INVALIDARG),
        (_, Err(code)) => Err(code),
    };
    if let Some(p) = previous {
        store::release(p);
    }
    match found {
        Ok(c) => c as *const c_void,
        Err(code) => fail(code, null),
    }
}

const CHAIN_FIND_BY_ISSUER: u32 = 1;
const CHAIN_FIND_COMPARE_KEY: u32 = 0x1;
const CHAIN_FIND_NO_KEY: u32 = 0x4000;

type ChainCallback = unsafe extern "system" fn(*const c_void, *mut c_void) -> i32;

/// `CertFindChainInStore`: a chain for the next certificate in the store
/// that one of the named authorities stands behind - how a program finds
/// a certificate to identify its user to a server with.
///
/// For that the certificate must have its private key, and none here
/// has, so without CERT_CHAIN_FIND_BY_ISSUER_NO_KEY_FLAG there is never
/// one: CRYPT_E_NOT_FOUND, "the user has no certificate", which is what
/// Chromium then tells the server. With the flag the search is real. The
/// chain says in its trust status what is wrong with it, as any chain
/// does.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn CertFindChainInStore(
    handle: *mut c_void, _encoding: u32, flags: u32, kind: u32, parameter: *const u8, previous: *const c_void,
) -> *const c_void {
    let null = core::ptr::null();
    // The certificate the last chain was for, to go on from. The chain
    // is freed whatever happens; its certificate is held on to.
    let last = unsafe { chain_box(previous) }.map(|b| {
        let leaf = store::add_ref(b.contexts[0]);
        crate::release_chain(b);
        leaf
    });
    let found = unsafe { find_chain(handle, flags, kind, parameter, last) };
    if let Some(l) = last {
        store::release(l);
    }
    match found {
        Ok(chain) => chain,
        Err(code) => fail(code, null),
    }
}

unsafe fn find_chain(
    handle: *mut c_void, flags: u32, kind: u32, p: *const u8, last: Option<*mut Ctx>,
) -> Result<*const c_void, u32> {
    let s = unsafe { store::store(handle) }.ok_or(E_INVALIDARG)?;
    if kind != CHAIN_FIND_BY_ISSUER {
        return Err(E_INVALIDARG);
    }
    if flags & CHAIN_FIND_NO_KEY == 0 || flags & CHAIN_FIND_COMPARE_KEY != 0 {
        return Err(CRYPT_E_NOT_FOUND);
    }
    // CERT_CHAIN_FIND_BY_ISSUER_PARA: the size, a purpose, a key
    // specification, flags for the key, how many authorities and their
    // names, a callback and its argument; then, if it is that long, where
    // to say which certificate in the chain an authority was found by.
    let word = |at: usize| unsafe { (p.add(at) as *const u32).read_unaligned() };
    let pointer = |at: usize| unsafe { (p.add(at) as *const usize).read_unaligned() };
    if p.is_null() || word(0) < 56 {
        return Err(E_INVALIDARG);
    }
    if word(16) != 0 {
        return Err(CRYPT_E_NOT_FOUND);
    }
    let purpose = match pointer(8) as *const u8 {
        t if t.is_null() => None,
        t => Some(cert::oid_body(&unsafe { ascii_lower(t, 128) }).ok_or(E_INVALIDARG)?),
    };
    let (count, names) = (word(24) as usize, pointer(32) as *const Blob);
    if count > 0 && names.is_null() {
        return Err(E_INVALIDARG);
    }
    let names: Vec<&[u8]> = (0..count).map(|i| unsafe { bytes(&*names.add(i)) }).collect();
    let callback: Option<ChainCallback> = unsafe { core::mem::transmute(pointer(40)) };
    let argument = pointer(48) as *mut c_void;

    let all = store::snapshot(s);
    let start = match last {
        None => 0,
        Some(l) => all.iter().position(|&c| c == l).map_or(all.len(), |i| i + 1),
    };
    let mut answer = Err(CRYPT_E_NOT_FOUND);
    for &ctx in &all[start..] {
        let suits = match (&purpose, purposes(unsafe { &*ctx }, 0)) {
            (_, Err(())) => false,
            (Some(p), Ok(Some(list))) => list.contains(p),
            _ => true,
        };
        if !suits || callback.is_some_and(|f| unsafe { f(ctx as *const c_void, argument) } == 0) {
            continue;
        }
        let request = chain::Request {
            time: sys::now(),
            match_or: false,
            purposes: Vec::new(),
            flags: 0,
            wants_policy: false,
        };
        let built = chain::build(ctx, &all, &request);
        let by = built.elements.iter().position(|e| names.contains(&unsafe { (*e.ctx).cert.issuer_bytes() }));
        if !names.is_empty() && by.is_none() {
            for e in built.elements {
                store::release(e.ctx);
            }
            continue;
        }
        if let (Some(i), true) = (by, word(0) >= 72) {
            unsafe {
                if pointer(56) != 0 {
                    (pointer(56) as *mut u32).write_unaligned(0);
                }
                if pointer(64) != 0 {
                    (pointer(64) as *mut u32).write_unaligned(i as u32 + 1);
                }
            }
        }
        answer = Ok(crate::make_chain(built, 0) as *const c_void);
        break;
    }
    for c in all {
        store::release(c);
    }
    answer
}

// ---- keeping up with changes -------------------------------------------------------

const CTRL_RESYNC: u32 = 1;
const CTRL_NOTIFY_CHANGE: u32 = 2;
const CTRL_COMMIT: u32 = 3;
const CTRL_AUTO_RESYNC: u32 = 4;
const CTRL_CANCEL_NOTIFY: u32 = 5;

/// `CertControlStore`: keeping an open store in step with what is on the
/// disk. The machine's stores come from a file nothing here writes to,
/// so an open one is always in step: there is nothing to read again, and
/// an event registered to be set when the store changes is rightly never
/// set. A collection passes this on to its members, which are either
/// those or have nothing on a disk. A memory store by itself is
/// ERROR_NOT_SUPPORTED, as documented for a kind of store without it.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn CertControlStore(
    handle: *mut c_void, _flags: u32, control: u32, _parameter: *const c_void,
) -> i32 {
    let Some(s) = (unsafe { store::store(handle) }) else { return fail(E_INVALIDARG, 0) };
    match control {
        CTRL_RESYNC | CTRL_NOTIFY_CHANGE | CTRL_COMMIT | CTRL_AUTO_RESYNC | CTRL_CANCEL_NOTIFY => {
            if s.kind == store::Kind::Memory { fail(ERROR_NOT_SUPPORTED, 0) } else { 1 }
        }
        _ => fail(ERROR_NOT_SUPPORTED, 0),
    }
}
