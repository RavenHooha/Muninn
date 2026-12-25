//! Certificate contexts and stores, in the layouts CryptoAPI hands out.
//!
//! A context is one allocation: the public CERT_CONTEXT first, so the
//! pointer a caller holds is the allocation, then the CERT_INFO it points
//! at, the parsed certificate and everything the CERT_INFO's pointers
//! point into. It counts its references; the last free releases it.
//!
//! A store is a list of contexts. It holds a reference on each, and
//! each context holds one on its store (CERT_CONTEXT names its store),
//! so a store outlives its close for as long as a context from it is
//! still held - which is what Windows documents for CertCloseStore
//! without CERT_CLOSE_STORE_FORCE_FLAG.

use crate::cert::{self, Cert};
use crate::sys::Lock;
use alloc::boxed::Box;
use alloc::vec::Vec;
use core::ffi::c_void;
use core::sync::atomic::{AtomicUsize, Ordering};

#[repr(C)]
pub struct Blob {
    pub size: u32,
    pub data: *const u8,
}

#[repr(C)]
pub struct Algorithm {
    pub oid: *const u8,
    pub parameters: Blob,
}

#[repr(C)]
pub struct BitBlob {
    pub size: u32,
    pub data: *const u8,
    pub unused_bits: u32,
}

#[repr(C)]
pub struct PublicKeyInfo {
    pub algorithm: Algorithm,
    pub key: BitBlob,
}

#[repr(C)]
pub struct Extension {
    pub oid: *const u8,
    pub critical: i32,
    pub value: Blob,
}

/// CERT_INFO, 208 bytes on x64.
#[repr(C)]
pub struct CertInfo {
    pub version: u32,
    pub serial: Blob,
    pub signature_algorithm: Algorithm,
    pub issuer: Blob,
    pub not_before: u64,
    pub not_after: u64,
    pub subject: Blob,
    pub public_key: PublicKeyInfo,
    pub issuer_unique_id: BitBlob,
    pub subject_unique_id: BitBlob,
    pub extension_count: u32,
    pub extensions: *const Extension,
}

/// CERT_CONTEXT, 40 bytes on x64.
#[repr(C)]
pub struct CertContext {
    pub encoding: u32,
    pub encoded: *const u8,
    pub encoded_size: u32,
    pub info: *const CertInfo,
    pub store: *mut Store,
}

const CONTEXT_MAGIC: u64 = 0x7478_6574_6e6f_4343; // "CContext"
const STORE_MAGIC: u64 = 0x6572_6f74_5374_7243; // "CrtStore"

#[repr(C)]
pub struct Ctx {
    pub public: CertContext,
    magic: u64,
    refs: AtomicUsize,
    info: CertInfo,
    pub cert: Cert,
    // What the CERT_INFO points into, beside the certificate's own bytes.
    serial_le: Vec<u8>,
    texts: Vec<Vec<u8>>,
    extensions: Vec<Extension>,
}

unsafe impl Send for Ctx {}
unsafe impl Sync for Ctx {}

pub const X509_ASN_ENCODING: u32 = 0x1;

/// Makes a context for a parsed certificate, with one reference, in no
/// store yet.
pub fn new_context(cert: Cert) -> *mut Ctx {
    let mut ctx = Box::new(Ctx {
        public: CertContext {
            encoding: X509_ASN_ENCODING,
            encoded: core::ptr::null(),
            encoded_size: 0,
            info: core::ptr::null(),
            store: core::ptr::null_mut(),
        },
        magic: CONTEXT_MAGIC,
        refs: AtomicUsize::new(1),
        info: unsafe { core::mem::zeroed() },
        cert,
        serial_le: Vec::new(),
        texts: Vec::new(),
        extensions: Vec::new(),
    });
    // CryptoAPI keeps integers least significant byte first.
    let serial = ctx.cert.bytes(ctx.cert.serial).to_vec();
    ctx.serial_le = serial.iter().rev().copied().collect();
    // The OIDs as the dotted text CERT_INFO carries, NUL-terminated.
    let mut texts: Vec<Vec<u8>> = Vec::new();
    {
        let c = &ctx.cert;
        let mut make = |body: &[u8]| {
            let mut t = cert::oid_text(body).unwrap_or_else(|| Vec::from(&b"0.0"[..]));
            t.push(0);
            texts.push(t);
        };
        make(c.bytes(c.signature_algorithm));
        make(c.bytes(c.key_algorithm));
        for e in &c.extensions {
            make(c.bytes(e.oid));
        }
    }
    ctx.texts = texts;
    let signature_text = ctx.texts[0].as_ptr();
    let key_text = ctx.texts[1].as_ptr();
    let extension_texts: Vec<*const u8> = ctx.texts[2..].iter().map(|t| t.as_ptr()).collect();

    let base = ctx.cert.der.as_ptr();
    let at = |span: cert::Span| unsafe { base.add(span.at as usize) };
    let blob = |span: Option<cert::Span>| match span {
        Some(s) => Blob { size: s.len, data: at(s) },
        None => Blob { size: 0, data: core::ptr::null() },
    };
    let c = &ctx.cert;
    let extensions: Vec<Extension> = c
        .extensions
        .iter()
        .zip(extension_texts.iter())
        .map(|(e, &oid)| Extension { oid, critical: e.critical as i32, value: blob(Some(e.value)) })
        .collect();
    let info = CertInfo {
        version: c.version,
        serial: Blob { size: ctx.serial_le.len() as u32, data: ctx.serial_le.as_ptr() },
        signature_algorithm: Algorithm { oid: signature_text, parameters: blob(c.signature_parameters) },
        issuer: blob(Some(c.issuer)),
        not_before: crate::sys::unix_to_filetime(c.not_before),
        not_after: crate::sys::unix_to_filetime(c.not_after),
        subject: blob(Some(c.subject)),
        public_key: PublicKeyInfo {
            algorithm: Algorithm { oid: key_text, parameters: blob(c.key_parameters) },
            key: BitBlob { size: c.key_bits.len, data: at(c.key_bits), unused_bits: c.key_unused_bits as u32 },
        },
        issuer_unique_id: BitBlob { size: 0, data: core::ptr::null(), unused_bits: 0 },
        subject_unique_id: BitBlob { size: 0, data: core::ptr::null(), unused_bits: 0 },
        extension_count: extensions.len() as u32,
        extensions: core::ptr::null(),
    };
    ctx.extensions = extensions;
    ctx.info = info;
    ctx.info.extensions = if ctx.extensions.is_empty() { core::ptr::null() } else { ctx.extensions.as_ptr() };
    ctx.public.encoded = ctx.cert.der.as_ptr();
    ctx.public.encoded_size = ctx.cert.der.len() as u32;
    let raw = Box::into_raw(ctx);
    unsafe { (*raw).public.info = &(*raw).info };
    raw
}

/// Whether a handle could be one of ours at all: past the first 64 KiB,
/// which nothing is allocated in, and aligned as every allocation here
/// is. A number like 0x1234 handed in as a handle is refused here rather
/// than read. (A pointer to freed memory or someone else's object cannot
/// be told apart this way; Windows does not try either.)
pub fn plausible(p: *const c_void) -> bool {
    let a = p as usize;
    a >= 0x10000 && a % 8 == 0 && a < 0x0000_8000_0000_0000
}

/// A context pointer a caller handed in, if it is one of ours.
pub unsafe fn context(public: *const c_void) -> Option<&'static Ctx> {
    if !plausible(public) {
        return None;
    }
    let ctx = public as *const Ctx;
    if unsafe { (*ctx).magic } != CONTEXT_MAGIC {
        return None;
    }
    Some(unsafe { &*ctx })
}

/// Makes a context the root store keeps for the life of the process
/// permanent: a caller that frees an element of a chain once too often
/// - a common bug - must not free a root every later chain is built on.
pub fn pin(ctx: *mut Ctx) {
    unsafe { (*ctx).refs.store(usize::MAX / 2, Ordering::Release) };
}

pub fn add_ref(ctx: *const Ctx) -> *mut Ctx {
    unsafe { (*ctx).refs.fetch_add(1, Ordering::AcqRel) };
    ctx as *mut Ctx
}

pub fn release(ctx: *const Ctx) {
    let ctx = ctx as *mut Ctx;
    if unsafe { (*ctx).refs.fetch_sub(1, Ordering::AcqRel) } == 1 {
        let store = unsafe { (*ctx).public.store };
        unsafe {
            (*ctx).magic = 0;
            drop(Box::from_raw(ctx));
        }
        if !store.is_null() {
            release_store(store);
        }
    }
}

// ---- stores ---------------------------------------------------------------

pub struct Store {
    magic: u64,
    /// One for the open handle, one for each context that names it.
    refs: AtomicUsize,
    /// Its handle has been closed; a second close is refused rather than
    /// taking a reference the handle no longer holds.
    closed: core::sync::atomic::AtomicBool,
    pub read_only: bool,
    pub certs: Lock<Vec<*mut Ctx>>,
}

unsafe impl Send for Store {}
unsafe impl Sync for Store {}

pub fn new_store(read_only: bool) -> *mut Store {
    Box::into_raw(Box::new(Store {
        magic: STORE_MAGIC,
        refs: AtomicUsize::new(1),
        closed: core::sync::atomic::AtomicBool::new(false),
        read_only,
        certs: Lock::new(Vec::new()),
    }))
}

pub unsafe fn store(handle: *mut c_void) -> Option<&'static Store> {
    if !plausible(handle) {
        return None;
    }
    let s = handle as *const Store;
    if unsafe { (*s).magic } != STORE_MAGIC {
        return None;
    }
    Some(unsafe { &*s })
}

fn release_store(store: *mut Store) {
    if unsafe { (*store).refs.fetch_sub(1, Ordering::AcqRel) } == 1 {
        unsafe {
            (*store).magic = 0;
            drop(Box::from_raw(store));
        }
    }
}

/// Puts a fresh context (one reference, the caller's) into a store. The
/// store takes its own reference, and the context names the store.
pub fn insert(store: &Store, ctx: *mut Ctx) {
    let s = store as *const Store as *mut Store;
    unsafe {
        (*ctx).public.store = s;
        (*s).refs.fetch_add(1, Ordering::AcqRel);
    }
    add_ref(ctx);
    store.certs.lock().push(ctx);
}

/// Takes a context out of a store and drops the store's reference.
pub fn remove(store: &Store, ctx: *mut Ctx) {
    let mut list = store.certs.lock();
    if let Some(i) = list.iter().position(|&c| c == ctx) {
        list.remove(i);
        drop(list);
        release(ctx);
    }
}

/// Closes the handle: the store drops its references on its contexts
/// and the handle's reference on itself.
pub fn close(store: &Store) -> bool {
    if store.closed.swap(true, Ordering::AcqRel) {
        return false;
    }
    let s = store as *const Store as *mut Store;
    let contexts: Vec<*mut Ctx> = core::mem::take(&mut *store.certs.lock());
    for ctx in contexts {
        release(ctx);
    }
    release_store(s);
    true
}

/// The contexts in a store, each with a reference taken for the caller.
pub fn snapshot(store: &Store) -> Vec<*mut Ctx> {
    let list = store.certs.lock();
    list.iter().map(|&c| add_ref(c)).collect()
}
