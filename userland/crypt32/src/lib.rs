//! `crypt32.dll`: certificate stores, chains and the SSL policy - the
//! part of Windows a TLS client asks whether to believe a server.
//!
//! Unity's player does its own TLS (UnityTLS, built on mbedTLS, inside
//! UnityPlayer.dll) for UnityWebRequest and for the .NET HttpClient its
//! IL2CPP runtime provides, and asks Windows one question: does this
//! server's chain lead to a root this machine trusts, for this host
//! name? Read off UnityPlayer.dll (X509VerifyWindows.cpp, in
//! `unitytls_x509verify_default_ca`), the conversation is:
//!
//! 1. `CertOpenStore(CERT_STORE_PROV_MEMORY)`;
//! 2. `CertAddEncodedCertificateToStore(..., CERT_STORE_ADD_ALWAYS)` for
//!    each certificate the server sent, keeping the first's context;
//! 3. `CertGetCertificateChain(NULL, leaf, NULL, store, para, 0)` with
//!    the purposes "server authentication or either Server Gated Crypto"
//!    (USAGE_MATCH_TYPE_OR), no revocation checking;
//! 4. `CertVerifyCertificateChainPolicy(CERT_CHAIN_POLICY_SSL)` with
//!    AUTHTYPE_SERVER and the host name - then again with
//!    CERT_CHAIN_POLICY_ALLOW_UNKNOWN_CA, and with that and the date
//!    flags, to collect every problem rather than only the first;
//! 5. each element's TrustStatus, and `CryptEncodeObject(
//!    X509_PUBLIC_KEY_INFO)` of each certificate's key, which it hashes
//!    against a list of keys it refuses;
//! 6. the frees.
//!
//! Any problem at all and Unity refuses the connection. So what matters
//! is that every one of those answers is true: real signatures checked,
//! real dates against the machine's clock, real names, and a root store
//! that is the user's own Windows' (rootstore.rs). The chain engine is
//! chain.rs, the policy policy.rs.
//!
//! Exports beyond Unity's eight - creating, duplicating and enumerating
//! contexts, the system stores by name, duplicating a chain - are the
//! ones a program uses with these and cost nothing more to make true.
//!
//! Chromium asks for more, and other things: it judges servers itself,
//! and wants the machine's stores to read - which certificates are in
//! them, what each is for (lookup.rs) - a signature checked now and then
//! (signature.rs), and its own secrets sealed (protect.rs).

#![no_std]
#![allow(non_snake_case)]
#![allow(clippy::missing_safety_doc)]

#[macro_use]
extern crate alloc;

// The kernel's arithmetic and hashes, shared by path: one implementation
// of each, whose published vectors run at every boot.
#[path = "../../../kernel/src/asn1.rs"]
#[allow(dead_code)]
mod asn1;
#[path = "../../../kernel/src/bigint.rs"]
#[allow(dead_code)]
mod bigint;
#[path = "../../../kernel/src/crypto.rs"]
#[allow(dead_code)]
mod crypto;
#[path = "../../../kernel/src/ecdsa.rs"]
#[allow(dead_code)]
mod ecdsa;
#[path = "../../../kernel/src/ecdsa_vectors.rs"]
#[allow(dead_code)]
mod ecdsa_vectors;
#[path = "../../../kernel/src/rsa.rs"]
#[allow(dead_code)]
mod rsa;
#[path = "../../../kernel/src/sha512.rs"]
#[allow(dead_code)]
mod sha512;

mod cert;
mod chain;
mod clock;
mod ctl;
mod digest;
mod hive;
mod lookup;
mod mem;
mod names;
mod namestr;
mod policy;
mod protect;
mod rootstore;
mod seal;
mod signature;
mod store;
mod sys;
mod verify;

use alloc::vec::Vec;
use core::ffi::c_void;
use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use rootstore::View;
use store::{Closed, Ctx, Kind};
use sys::fail;

#[global_allocator]
static HEAP: sys::Heap = sys::Heap;

const ERROR_FILE_NOT_FOUND: u32 = 2;
const ERROR_NOT_SUPPORTED: u32 = 50;
const ERROR_MORE_DATA: u32 = 234;
const E_ACCESSDENIED: u32 = 0x8007_0005;
const E_INVALIDARG: u32 = 0x8007_0057;
const CRYPT_E_EXISTS: u32 = 0x8009_2005;
const CRYPT_E_NOT_FOUND: u32 = 0x8009_2004;
const CRYPT_E_PENDING_CLOSE: u32 = 0x8009_200F;
const CRYPT_E_ASN1_ERROR: u32 = 0x8009_3100;
const CRYPT_E_ASN1_EOD: u32 = 0x8009_3102;
const CRYPT_E_ASN1_BADTAG: u32 = 0x8009_310B;

#[unsafe(no_mangle)]
pub extern "system" fn DllMain(_module: *mut c_void, _reason: u32, _reserved: *mut c_void) -> i32 {
    1
}

// ---- stores -----------------------------------------------------------------

const CERT_STORE_PROV_MEMORY: usize = 2;
const CERT_STORE_PROV_SYSTEM_A: usize = 9;
const CERT_STORE_PROV_SYSTEM_W: usize = 10;
const CERT_STORE_PROV_COLLECTION: usize = 11;
const CERT_STORE_PROV_SYSTEM_REGISTRY_A: usize = 12;
const CERT_STORE_PROV_SYSTEM_REGISTRY_W: usize = 13;
const CERT_STORE_PROV_PHYSICAL_W: usize = 14;
const CERT_STORE_DEFER_CLOSE_UNTIL_LAST_FREE_FLAG: u32 = 0x4;
const CERT_STORE_DELETE_FLAG: u32 = 0x10;
const CERT_STORE_OPEN_EXISTING_FLAG: u32 = 0x4000;
const CERT_SYSTEM_STORE_RELOCATE_FLAG: u32 = 0x8000_0000;
const CERT_SYSTEM_STORE_CURRENT_USER: u32 = 1 << 16;

enum Provider {
    Memory,
    Collection,
    System { wide: bool, view: View },
    Physical,
    Other,
}

unsafe fn ascii_lower(text: *const u8, room: usize) -> Vec<u8> {
    let mut out = Vec::new();
    for n in 0..room {
        let c = unsafe { text.add(n).read() };
        if c == 0 {
            break;
        }
        out.push(c.to_ascii_lowercase());
    }
    out
}

unsafe fn provider(p: *const u8) -> Provider {
    let n = p as usize;
    if n > 0xFFFF {
        let word = unsafe { ascii_lower(p, 32) };
        return match &word[..] {
            b"memory" => Provider::Memory,
            b"collection" => Provider::Collection,
            b"system" => Provider::System { wide: true, view: View::Logical },
            b"systemregistry" => Provider::System { wide: true, view: View::Registry },
            b"physical" => Provider::Physical,
            _ => Provider::Other,
        };
    }
    match n {
        CERT_STORE_PROV_MEMORY => Provider::Memory,
        CERT_STORE_PROV_COLLECTION => Provider::Collection,
        CERT_STORE_PROV_SYSTEM_A => Provider::System { wide: false, view: View::Logical },
        CERT_STORE_PROV_SYSTEM_W => Provider::System { wide: true, view: View::Logical },
        CERT_STORE_PROV_SYSTEM_REGISTRY_A => Provider::System { wide: false, view: View::Registry },
        CERT_STORE_PROV_SYSTEM_REGISTRY_W => Provider::System { wide: true, view: View::Registry },
        CERT_STORE_PROV_PHYSICAL_W => Provider::Physical,
        _ => Provider::Other,
    }
}

/// A store's name in lower case. None for one that is not ASCII, which
/// no store here is called.
unsafe fn store_name(name: *const c_void, wide: bool) -> Option<alloc::string::String> {
    let mut out = alloc::string::String::new();
    for n in 0..260 {
        let c = unsafe {
            if wide { (name as *const u16).add(n).read_unaligned() } else { (name as *const u8).add(n).read() as u16 }
        };
        if c == 0 {
            return Some(out);
        }
        out.push(char::from_u32(c as u32).filter(|c| c.is_ascii())?.to_ascii_lowercase());
    }
    None
}

/// Opens a store.
///
/// A memory store is real and writable. A collection is real: other
/// stores, read as one (CertAddStoreToCollection). The system stores are
/// this machine's, as read from its Windows, and read-only; which
/// certificates each name and location shows is rootstore.rs's to say
/// (`view`). There are no private keys behind any of them.
///
/// A name that is no store of Windows' is ERROR_FILE_NOT_FOUND when the
/// caller says it must exist, and otherwise an empty one - which cannot
/// be written to either, as Windows' new one could. Every other provider
/// (files, the registry by handle, PKCS#7) is ERROR_NOT_SUPPORTED.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn CertOpenStore(
    provider_id: *const u8, _encoding: u32, _crypt_provider: usize, flags: u32, parameter: *const c_void,
) -> *mut c_void {
    let null = core::ptr::null_mut();
    let deferred = flags & CERT_STORE_DEFER_CLOSE_UNTIL_LAST_FREE_FLAG != 0;
    let location = flags >> 16 & 0xFF;
    let roots = rootstore::get;
    let contents = match unsafe { provider(provider_id) } {
        Provider::Memory => return store::new_store(Kind::Memory, 0, deferred) as *mut c_void,
        Provider::Collection => return store::new_store(Kind::Collection, 0, deferred) as *mut c_void,
        Provider::Other => return fail(ERROR_NOT_SUPPORTED, null),
        _ if parameter.is_null() => return fail(E_INVALIDARG, null),
        // Another registry to look in, by handle; and to delete a store
        // is to write to it.
        _ if flags & CERT_SYSTEM_STORE_RELOCATE_FLAG != 0 => return fail(ERROR_NOT_SUPPORTED, null),
        _ if flags & CERT_STORE_DELETE_FLAG != 0 => return fail(E_ACCESSDENIED, null),
        Provider::System { wide, view } => {
            unsafe { store_name(parameter, wide) }.and_then(|name| rootstore::view(roots(), &name, location, view))
        }
        Provider::Physical => unsafe { store_name(parameter, true) }.and_then(|name| {
            let (name, part) = name.split_once('\\')?;
            rootstore::physical(roots(), name, part, location)
        }),
    };
    if contents.is_none() && flags & CERT_STORE_OPEN_EXISTING_FLAG != 0 {
        return fail(ERROR_FILE_NOT_FOUND, null);
    }
    // CERT_ACCESS_STATE_*: a system store, and whose.
    let access = 0x2 | if matches!(location, 2 | 8 | 9) { 0x4 } else { 0 } | if matches!(location, 7 | 8) { 0x8 } else { 0 };
    let s = store::new_store(Kind::System, access, deferred);
    for ctx in contents.unwrap_or_default() {
        // A context of the store's own, so its lifetime is the store's
        // and not the root store's.
        let Some(copy) = store::copy(unsafe { &*ctx }) else { continue };
        store::insert(unsafe { &*s }, copy);
        store::release(copy);
    }
    s as *mut c_void
}

/// `CertOpenSystemStoreW`: the current user's view of a system store.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn CertOpenSystemStoreW(crypt_provider: usize, name: *const u16) -> *mut c_void {
    let system = CERT_STORE_PROV_SYSTEM_W as *const u8;
    unsafe { CertOpenStore(system, 0, crypt_provider, CERT_SYSTEM_STORE_CURRENT_USER, name as *const c_void) }
}

const CERT_CLOSE_STORE_CHECK_FLAG: u32 = 0x2;

/// Closes a store. With the check flag it is FALSE and
/// CRYPT_E_PENDING_CLOSE if the program still holds a certificate from
/// it - closed all the same, as documented. The force flag, which on
/// Windows frees those certificates under the program's hands, changes
/// nothing here: they last until they are freed.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn CertCloseStore(handle: *mut c_void, flags: u32) -> i32 {
    if handle.is_null() {
        return 1;
    }
    match unsafe { store::store(handle) }.map(store::close) {
        Some(Closed::Pending) if flags & CERT_CLOSE_STORE_CHECK_FLAG != 0 => fail(CRYPT_E_PENDING_CLOSE, 0),
        Some(Closed::Done | Closed::Pending) => 1,
        _ => fail(E_INVALIDARG, 0),
    }
}

const CERT_PHYSICAL_STORE_ADD_ENABLE_FLAG: u32 = 0x1;

/// Puts a store into a collection, which keeps it open: the caller may
/// close its own handle on it straight away.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn CertAddStoreToCollection(
    collection: *mut c_void, sibling: *mut c_void, flags: u32, priority: u32,
) -> i32 {
    match unsafe { (store::store(collection), store::store(sibling)) } {
        (Some(c), Some(s)) if c.kind == Kind::Collection => {
            if store::join(c, s, flags & CERT_PHYSICAL_STORE_ADD_ENABLE_FLAG != 0, priority) {
                1
            } else {
                fail(E_INVALIDARG, 0)
            }
        }
        _ => fail(E_INVALIDARG, 0),
    }
}

const CERT_STORE_ADD_NEW: u32 = 1;
const CERT_STORE_ADD_USE_EXISTING: u32 = 2;
const CERT_STORE_ADD_ALWAYS: u32 = 4;
const CERT_STORE_ADD_REPLACE_EXISTING_INHERIT_PROPERTIES: u32 = 5;
const CERT_STORE_ADD_NEWER: u32 = 6;
const CERT_STORE_ADD_NEWER_INHERIT_PROPERTIES: u32 = 7;

unsafe fn decode(encoding: u32, encoded: *const u8, length: u32) -> Result<cert::Cert, u32> {
    if encoding & store::X509_ASN_ENCODING == 0 || encoded.is_null() {
        return Err(E_INVALIDARG);
    }
    if length == 0 {
        return Err(CRYPT_E_ASN1_EOD);
    }
    let bytes = unsafe { core::slice::from_raw_parts(encoded, length as usize) };
    cert::parse(bytes).ok_or(CRYPT_E_ASN1_BADTAG)
}

/// Adds a certificate to a store with its properties, by the
/// dispositions Windows documents: NEW fails with CRYPT_E_EXISTS when the
/// same certificate is there; USE_EXISTING keeps the one there, and gives
/// it the properties it lacks; REPLACE_EXISTING replaces it, and in its
/// INHERIT_PROPERTIES form passes on the old one's; ALWAYS adds a second
/// copy; NEWER, and its INHERIT_PROPERTIES form, replace it only when the
/// new one's NotBefore is later.
///
/// The context in the store, with a reference for the caller.
unsafe fn add(
    handle: *mut c_void, parsed: cert::Cert, properties: store::Properties, disposition: u32,
) -> Result<*mut Ctx, u32> {
    let asked = unsafe { store::store(handle) }.ok_or(E_INVALIDARG)?;
    let s = store::writable(asked).ok_or(E_ACCESSDENIED)?;
    let mut inherited = Vec::new();
    // In a collection, the one there may be in another member; it is
    // only replaced in the member that is written to.
    let existing = store::next(asked, None, &|c| c.cert.thumbprint == parsed.thumbprint);
    if let Some(old) = existing {
        let old_ctx = unsafe { &*old };
        let refuse = match disposition {
            CERT_STORE_ADD_NEW => true,
            CERT_STORE_ADD_NEWER | CERT_STORE_ADD_NEWER_INHERIT_PROPERTIES => {
                old_ctx.cert.not_before >= parsed.not_before
            }
            _ => false,
        };
        if refuse {
            store::release(old);
            return Err(CRYPT_E_EXISTS);
        }
        if disposition == CERT_STORE_ADD_USE_EXISTING {
            store::add_properties(old_ctx, properties);
            return Ok(old);
        }
        if matches!(disposition,
                    CERT_STORE_ADD_REPLACE_EXISTING_INHERIT_PROPERTIES | CERT_STORE_ADD_NEWER_INHERIT_PROPERTIES)
        {
            inherited = old_ctx.properties.lock().clone();
        }
        if disposition != CERT_STORE_ADD_ALWAYS {
            store::remove(s, old);
        }
        store::release(old);
    }
    let ctx = store::new_context(parsed);
    store::add_properties(unsafe { &*ctx }, properties);
    store::add_properties(unsafe { &*ctx }, inherited);
    store::insert(s, ctx);
    Ok(ctx)
}

/// Hands a context to a caller that asked for it, or lets it go.
unsafe fn give(ctx: *mut Ctx, out: *mut *const c_void) -> i32 {
    if out.is_null() {
        store::release(ctx);
    } else {
        unsafe { out.write_unaligned(ctx as *const c_void) };
    }
    1
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn CertAddEncodedCertificateToStore(
    handle: *mut c_void, encoding: u32, encoded: *const u8, length: u32, disposition: u32,
    out: *mut *const c_void,
) -> i32 {
    if !out.is_null() {
        unsafe { out.write_unaligned(core::ptr::null()) };
    }
    if unsafe { store::store(handle) }.is_none()
        || !(CERT_STORE_ADD_NEW..=CERT_STORE_ADD_NEWER_INHERIT_PROPERTIES).contains(&disposition)
    {
        return fail(E_INVALIDARG, 0);
    }
    let added = unsafe { decode(encoding, encoded, length).and_then(|c| add(handle, c, Vec::new(), disposition)) };
    match added {
        Ok(ctx) => unsafe { give(ctx, out) },
        Err(code) => fail(code, 0),
    }
}

/// The same for a certificate that has a context already: a copy of it,
/// properties and all. Into no store, it is a copy that is in none.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn CertAddCertificateContextToStore(
    handle: *mut c_void, context: *const c_void, disposition: u32, out: *mut *const c_void,
) -> i32 {
    if !out.is_null() {
        unsafe { out.write_unaligned(core::ptr::null()) };
    }
    let Some(from) = (unsafe { store::context(context) }) else { return fail(E_INVALIDARG, 0) };
    if !(CERT_STORE_ADD_NEW..=CERT_STORE_ADD_NEWER_INHERIT_PROPERTIES).contains(&disposition) {
        return fail(E_INVALIDARG, 0);
    }
    let added = if handle.is_null() {
        store::copy(from).ok_or(CRYPT_E_ASN1_ERROR)
    } else {
        let properties = from.properties.lock().clone();
        match cert::parse(&from.cert.der) {
            Some(c) => unsafe { add(handle, c, properties, disposition) },
            None => Err(CRYPT_E_ASN1_ERROR),
        }
    };
    match added {
        Ok(ctx) => unsafe { give(ctx, out) },
        Err(code) => fail(code, 0),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn CertCreateCertificateContext(
    encoding: u32, encoded: *const u8, length: u32,
) -> *const c_void {
    match unsafe { decode(encoding, encoded, length) } {
        Ok(c) => store::new_context(c) as *const c_void,
        Err(code) => fail(code, core::ptr::null()),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn CertDuplicateCertificateContext(context: *const c_void) -> *const c_void {
    match unsafe { store::context(context) } {
        Some(c) => store::add_ref(c) as *const c_void,
        None => core::ptr::null(),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn CertFreeCertificateContext(context: *const c_void) -> i32 {
    if let Some(c) = unsafe { store::context(context) } {
        store::release(c);
    }
    1
}

/// The next certificate in a store after `previous` (which is freed), or
/// NULL with CRYPT_E_NOT_FOUND at the end.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn CertEnumCertificatesInStore(handle: *mut c_void, previous: *const c_void) -> *const c_void {
    let Some(s) = (unsafe { store::store(handle) }) else { return fail(E_INVALIDARG, core::ptr::null()) };
    let previous = unsafe { store::context(previous) };
    let next = store::next(s, previous, &|_| true);
    if let Some(p) = previous {
        store::release(p);
    }
    match next {
        Some(c) => c as *const c_void,
        None => fail(CRYPT_E_NOT_FOUND, core::ptr::null()),
    }
}

// ---- chains -------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy)]
pub struct TrustStatus {
    error: u32,
    info: u32,
}

/// CERT_CHAIN_ELEMENT, 56 bytes.
#[repr(C)]
pub struct ChainElement {
    size: u32,
    context: *const c_void,
    trust: TrustStatus,
    revocation: *mut c_void,
    issuance_usage: *mut c_void,
    application_usage: *mut c_void,
    extended_error: *const u16,
}

/// CERT_SIMPLE_CHAIN, 40 bytes.
#[repr(C)]
pub struct SimpleChain {
    size: u32,
    trust: TrustStatus,
    count: u32,
    elements: *mut *mut ChainElement,
    trust_list: *mut c_void,
    has_freshness: i32,
    freshness: u32,
}

/// CERT_CHAIN_CONTEXT, 72 bytes.
#[repr(C)]
pub struct ChainContext {
    size: u32,
    trust: TrustStatus,
    count: u32,
    chains: *mut *mut SimpleChain,
    lower_count: u32,
    lower: *mut *const ChainContext,
    has_freshness: i32,
    freshness: u32,
    create_flags: u32,
    id: [u8; 16],
}

const _: () = assert!(core::mem::size_of::<ChainElement>() == 56);
const _: () = assert!(core::mem::size_of::<SimpleChain>() == 40);
const _: () = assert!(core::mem::size_of::<ChainContext>() == 72);
const _: () = assert!(core::mem::size_of::<store::CertInfo>() == 208);
const _: () = assert!(core::mem::size_of::<store::CertContext>() == 40);

const CHAIN_MAGIC: u64 = 0x6e69_6168_4374_7243; // "CrtChain"

#[repr(C)]
struct ChainBox {
    public: ChainContext,
    magic: u64,
    refs: AtomicUsize,
    simple: SimpleChain,
    simple_list: [*mut SimpleChain; 1],
    elements: Vec<ChainElement>,
    element_list: Vec<*mut ChainElement>,
    contexts: Vec<*mut Ctx>,
    usage: chain::Usage,
}

unsafe fn chain_box(public: *const c_void) -> Option<&'static ChainBox> {
    if !store::plausible(public) {
        return None;
    }
    let b = public as *const ChainBox;
    if unsafe { (*b).magic } != CHAIN_MAGIC {
        return None;
    }
    Some(unsafe { &*b })
}

fn make_chain(built: chain::Built, flags: u32) -> *mut ChainBox {
    let count = built.elements.len();
    let mut b = alloc::boxed::Box::new(ChainBox {
        public: ChainContext {
            size: core::mem::size_of::<ChainContext>() as u32,
            trust: TrustStatus { error: built.error, info: built.info },
            count: 1,
            chains: core::ptr::null_mut(),
            lower_count: 0,
            lower: core::ptr::null_mut(),
            has_freshness: 0,
            freshness: 0,
            create_flags: flags,
            id: [0; 16],
        },
        magic: CHAIN_MAGIC,
        refs: AtomicUsize::new(1),
        simple: SimpleChain {
            size: core::mem::size_of::<SimpleChain>() as u32,
            trust: TrustStatus { error: built.error, info: built.info },
            count: count as u32,
            elements: core::ptr::null_mut(),
            trust_list: core::ptr::null_mut(),
            has_freshness: 0,
            freshness: 0,
        },
        simple_list: [core::ptr::null_mut()],
        elements: Vec::with_capacity(count),
        element_list: Vec::with_capacity(count),
        contexts: Vec::with_capacity(count),
        usage: built.usage,
    });
    for e in built.elements {
        b.elements.push(ChainElement {
            size: core::mem::size_of::<ChainElement>() as u32,
            context: e.ctx as *const c_void,
            trust: TrustStatus { error: e.error, info: e.info },
            revocation: core::ptr::null_mut(),
            issuance_usage: core::ptr::null_mut(),
            application_usage: core::ptr::null_mut(),
            extended_error: core::ptr::null(),
        });
        b.contexts.push(e.ctx);
    }
    // An id from a counter: unique within the process, which is all a
    // caller can rely on it for.
    static SERIAL: AtomicU32 = AtomicU32::new(1);
    b.public.id[..4].copy_from_slice(&SERIAL.fetch_add(1, Ordering::Relaxed).to_le_bytes());
    let raw = alloc::boxed::Box::into_raw(b);
    unsafe {
        let r = &mut *raw;
        for i in 0..r.elements.len() {
            let p: *mut ChainElement = &mut r.elements[i];
            r.element_list.push(p);
        }
        r.simple.elements = r.element_list.as_mut_ptr();
        r.simple_list[0] = &mut r.simple;
        r.public.chains = r.simple_list.as_mut_ptr();
    }
    raw
}

static CHAINS_LOGGED: AtomicU32 = AtomicU32::new(0);

/// Builds the chain for a certificate. TRUE with a chain whenever the
/// arguments are good - a chain with problems is still a chain, and the
/// problems are in its TrustStatus. FALSE only for bad arguments.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn CertGetCertificateChain(
    engine: *mut c_void, context: *const c_void, time: *const u64, extra: *mut c_void, parameters: *const u8,
    flags: u32, _reserved: *mut c_void, out: *mut *const c_void,
) -> i32 {
    if out.is_null() {
        return fail(E_INVALIDARG, 0);
    }
    unsafe { out.write_unaligned(core::ptr::null()) };
    // NULL is HCCE_CURRENT_USER; 1 and 2 the local machine's engines.
    // No engine can be created here, so nothing else is one.
    if engine as usize > 2 {
        return fail(E_INVALIDARG, 0);
    }
    let Some(leaf) = (unsafe { store::context(context) }) else { return fail(E_INVALIDARG, 0) };
    if parameters.is_null() {
        return fail(E_INVALIDARG, 0);
    }
    let read_u32 = |at: usize| unsafe { (parameters.add(at) as *const u32).read_unaligned() };
    let read_ptr = |at: usize| unsafe { (parameters.add(at) as *const usize).read_unaligned() };
    let size = read_u32(0) as usize;
    let mut request = chain::Request {
        time: if time.is_null() { sys::now() } else { sys::filetime_to_unix(unsafe { time.read_unaligned() }) },
        match_or: false,
        purposes: Vec::new(),
        flags,
        wants_policy: false,
    };
    // CERT_CHAIN_PARA: cbSize, then RequestedUsage (dwType, then the
    // CERT_ENHKEY_USAGE: a count and an array of OID strings), then -
    // in the longer form - RequestedIssuancePolicy the same shape.
    if size >= 32 {
        request.match_or = read_u32(8) == 1;
        let count = read_u32(16) as usize;
        let list = read_ptr(24) as *const *const u8;
        // More purposes than this is not a real request; refusing it is
        // better than checking some of them.
        if (count > 0 && list.is_null()) || count > 64 {
            return fail(E_INVALIDARG, 0);
        }
        for i in 0..count {
            let text = unsafe { list.add(i).read_unaligned() };
            let oid = if text.is_null() { None } else { cert::oid_body(&unsafe { ascii_lower(text, 128) }) };
            // An identifier that is not an OID can match nothing.
            request.purposes.push(oid.unwrap_or_else(|| vec![0xFF]));
        }
    }
    if size >= 56 && read_u32(40) > 0 {
        request.wants_policy = true;
    }
    // Where to look besides the machine's stores: the caller's store and
    // the certificate's own.
    let mut extra_contexts: Vec<*mut Ctx> = Vec::new();
    if !extra.is_null() {
        match unsafe { store::store(extra) } {
            Some(s) => extra_contexts.extend(store::snapshot(s)),
            None => return fail(E_INVALIDARG, 0),
        }
    }
    let own = leaf.public.store;
    if !own.is_null() && own as *mut c_void != extra {
        extra_contexts.extend(store::snapshot(unsafe { &*own }));
    }
    let leaf_ptr = leaf as *const Ctx as *mut Ctx;
    let built = chain::build(leaf_ptr, &extra_contexts, &request);
    for c in extra_contexts {
        store::release(c);
    }
    if CHAINS_LOGGED.fetch_add(1, Ordering::Relaxed) < 32 {
        let top = built.elements.last().map(|e| unsafe { common_name((*e.ctx).cert.subject_bytes()) }).unwrap_or_default();
        sys::Line::new("crypt32: a chain for ")
            .s(&common_name(leaf.cert.subject_bytes()))
            .s(": ")
            .n(built.elements.len() as u64)
            .s(" certificate(s) up to ")
            .s(&top)
            .s(", trust errors ")
            .x(built.error as u64)
            .out();
    }
    let raw = make_chain(built, flags);
    unsafe { out.write_unaligned(raw as *const c_void) };
    1
}

fn release_chain(b: &ChainBox) {
    let raw = b as *const ChainBox as *mut ChainBox;
    if b.refs.fetch_sub(1, Ordering::AcqRel) == 1 {
        unsafe {
            for &c in &(*raw).contexts {
                store::release(c);
            }
            (*raw).magic = 0;
            drop(alloc::boxed::Box::from_raw(raw));
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn CertFreeCertificateChain(chain: *const c_void) {
    if let Some(b) = unsafe { chain_box(chain) } {
        release_chain(b);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn CertDuplicateCertificateChain(chain: *const c_void) -> *const c_void {
    match unsafe { chain_box(chain) } {
        Some(b) => {
            b.refs.fetch_add(1, Ordering::AcqRel);
            chain
        }
        None => core::ptr::null(),
    }
}

/// CERT_CHAIN_POLICY_STATUS: size, error, chain index, element index,
/// an extra pointer.
#[repr(C)]
pub struct PolicyStatus {
    size: u32,
    error: u32,
    chain_index: i32,
    element_index: i32,
    extra: *mut c_void,
}

const CERT_CHAIN_POLICY_BASE: usize = 1;
const CERT_CHAIN_POLICY_SSL: usize = 4;

unsafe fn write_status(status: *mut PolicyStatus, error: u32, chain: i32, element: i32) {
    if status.is_null() {
        return;
    }
    // Written whatever cbSize says: the structure is never shorter than
    // these three fields, and a caller who forgot to set its size and
    // reads only dwError must see the verdict, not the zero it left.
    unsafe {
        (&raw mut (*status).error).write_unaligned(error);
        (&raw mut (*status).chain_index).write_unaligned(chain);
        (&raw mut (*status).element_index).write_unaligned(element);
    }
}

/// Checks a chain against a policy: TRUE when the policy could be
/// checked, with the verdict - 0 or the error - in the status.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn CertVerifyCertificateChainPolicy(
    policy_id: *const u8, chain: *const c_void, parameters: *const u8, status: *mut PolicyStatus,
) -> i32 {
    if status.is_null() {
        return fail(E_INVALIDARG, 0);
    }
    let Some(b) = (unsafe { chain_box(chain) }) else {
        unsafe { write_status(status, policy::CERT_E_CHAINING, -1, -1) };
        return fail(E_INVALIDARG, 0);
    };
    let Some(&leaf_ctx) = b.contexts.first() else {
        unsafe { write_status(status, policy::CERT_E_CHAINING, -1, -1) };
        return fail(E_INVALIDARG, 0);
    };
    // CERT_CHAIN_POLICY_PARA: cbSize, dwFlags, pvExtraPolicyPara.
    let para_size = if parameters.is_null() { 0 } else { unsafe { (parameters as *const u32).read_unaligned() } };
    let flags = if para_size >= 8 { unsafe { (parameters.add(4) as *const u32).read_unaligned() } } else { 0 };
    let errors: Vec<u32> = b.elements.iter().map(|e| e.trust.error).collect();
    let certs: Vec<&cert::Cert> = b.contexts.iter().map(|&c| unsafe { &(*c).cert }).collect();
    let view = policy::View {
        chain_error: b.public.trust.error,
        errors: &errors,
        certs: &certs,
        leaf: unsafe { &(*leaf_ctx).cert },
        usage: &b.usage,
    };
    let verdict = match policy_id as usize {
        CERT_CHAIN_POLICY_BASE => policy::base(&view, flags, 0, false),
        CERT_CHAIN_POLICY_SSL => {
            // SSL_EXTRA_CERT_CHAIN_POLICY_PARA: cbSize, dwAuthType,
            // fdwChecks, pwszServerName. Without it: a server, no name.
            let mut extra = policy::Ssl { auth_type: policy::AUTHTYPE_SERVER, checks: 0, server: None };
            let pointer = if para_size >= 16 { unsafe { (parameters.add(8) as *const usize).read_unaligned() } } else { 0 };
            if pointer != 0 {
                let p = pointer as *const u8;
                let extra_size = unsafe { (p as *const u32).read_unaligned() };
                if extra_size >= 8 {
                    extra.auth_type = unsafe { (p.add(4) as *const u32).read_unaligned() };
                }
                if extra_size >= 12 {
                    extra.checks = unsafe { (p.add(8) as *const u32).read_unaligned() };
                }
                if extra_size >= 24 {
                    let name = unsafe { (p.add(16) as *const *const u16).read_unaligned() };
                    if !name.is_null() {
                        let mut text = Vec::new();
                        for n in 0..1024 {
                            let c = unsafe { name.add(n).read_unaligned() };
                            if c == 0 {
                                break;
                            }
                            // A name outside ASCII cannot match: an
                            // internationalised name arrives as xn--.
                            text.push(if c < 0x80 { c as u8 } else { b' ' });
                        }
                        extra.server = Some(text);
                    }
                }
            }
            policy::ssl(&view, flags, &extra)
        }
        _ => {
            unsafe { write_status(status, policy::TRUST_E_FAIL, -1, -1) };
            return fail(ERROR_NOT_SUPPORTED, 0);
        }
    };
    unsafe { write_status(status, verdict.error, verdict.chain, verdict.element) };
    1
}

/// The subject's common name, for the log.
fn common_name(name: &[u8]) -> alloc::string::String {
    let mut outer = asn1::Reader::new(name);
    let Some(mut rdns) = outer.sequence() else { return alloc::string::String::from("?") };
    let mut found = alloc::string::String::from("(no common name)");
    while let Some(rdn) = rdns.expect(asn1::SET) {
        let mut attributes = asn1::Reader::new(rdn);
        while let Some(attribute) = attributes.expect(asn1::SEQUENCE) {
            let mut fields = asn1::Reader::new(attribute);
            if fields.expect(asn1::OID) == Some(asn1::COMMON_NAME) {
                if let Some(value) = fields.element() {
                    found = value.body.iter().map(|&c| if (0x20..0x7F).contains(&c) { c as char } else { '?' }).collect();
                }
            }
        }
    }
    found
}

// ---- encoding -------------------------------------------------------------------

const X509_PUBLIC_KEY_INFO: usize = 8;

fn der_length(out: &mut Vec<u8>, length: usize) {
    if length < 0x80 {
        out.push(length as u8);
    } else {
        let bytes = length.to_be_bytes();
        let skip = bytes.iter().take_while(|&&b| b == 0).count();
        out.push(0x80 | (8 - skip) as u8);
        out.extend_from_slice(&bytes[skip..]);
    }
}

fn der(tag: u8, body: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    der_length(&mut out, body.len());
    out.extend_from_slice(body);
    out
}

/// Encodes a structure. One is implemented, the one Unity asks for:
/// X509_PUBLIC_KEY_INFO, a CERT_PUBLIC_KEY_INFO as the DER
/// SubjectPublicKeyInfo - for a key from a certificate, exactly the
/// bytes in the certificate. Any other structure is ERROR_FILE_NOT_FOUND,
/// Windows' answer when it has no encoder for the type asked for.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn CryptEncodeObject(
    encoding: u32, structure: *const u8, info: *const c_void, encoded: *mut u8, length: *mut u32,
) -> i32 {
    if length.is_null() {
        return fail(E_INVALIDARG, 0);
    }
    if structure as usize != X509_PUBLIC_KEY_INFO {
        unsafe { length.write_unaligned(0) };
        return fail(ERROR_FILE_NOT_FOUND, 0);
    }
    if encoding & store::X509_ASN_ENCODING == 0 || info.is_null() {
        unsafe { length.write_unaligned(0) };
        return fail(E_INVALIDARG, 0);
    }
    let key = unsafe { &*(info as *const store::PublicKeyInfo) };
    if key.algorithm.oid.is_null() || key.key.unused_bits > 7 || (key.key.size > 0 && key.key.data.is_null()) {
        unsafe { length.write_unaligned(0) };
        return fail(E_INVALIDARG, 0);
    }
    let Some(oid) = cert::oid_body(&unsafe { ascii_lower(key.algorithm.oid, 256) }) else {
        unsafe { length.write_unaligned(0) };
        return fail(CRYPT_E_ASN1_ERROR, 0);
    };
    let mut algorithm = der(asn1::OID, &oid);
    if key.algorithm.parameters.size > 0 && !key.algorithm.parameters.data.is_null() {
        algorithm.extend_from_slice(unsafe {
            core::slice::from_raw_parts(key.algorithm.parameters.data, key.algorithm.parameters.size as usize)
        });
    }
    let mut bits = vec![key.key.unused_bits as u8];
    if key.key.size > 0 {
        bits.extend_from_slice(unsafe { core::slice::from_raw_parts(key.key.data, key.key.size as usize) });
    }
    let mut body = der(asn1::SEQUENCE, &algorithm);
    body.extend_from_slice(&der(asn1::BIT_STRING, &bits));
    let whole = der(asn1::SEQUENCE, &body);
    let room = unsafe { length.read_unaligned() } as usize;
    unsafe { length.write_unaligned(whole.len() as u32) };
    if encoded.is_null() {
        return 1;
    }
    if room < whole.len() {
        return fail(ERROR_MORE_DATA, 0);
    }
    unsafe { core::ptr::copy_nonoverlapping(whole.as_ptr(), encoded, whole.len()) };
    1
}

/// This library's own checks of what it computes: the published SHA-1
/// and MD5 vectors, the host-name and constraint rules, the DER reader.
/// A private export for HTTPSTEST, which prints the answer; 0 when all
/// pass, else a bit per failing group.
#[unsafe(no_mangle)]
pub extern "system" fn MuninnCrypt32SelfTest() -> u32 {
    let mut failed = 0;
    if !digest::agree() {
        failed |= 1;
    }
    if !names::agree() {
        failed |= 2;
    }
    if !asn1::parsing_agrees() {
        failed |= 4;
    }
    failed
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    sys::log("crypt32: a panic");
    // An illegal instruction, which the kernel reports with the name of
    // this library and the address, and which ends the program. Spinning
    // here left it running with nothing said.
    unsafe { core::arch::asm!("ud2", options(noreturn)) }
}
