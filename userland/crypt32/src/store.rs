//! Certificate contexts and stores, in the layouts CryptoAPI hands out.
//!
//! A context is one allocation: the public CERT_CONTEXT first, so the
//! pointer a caller holds is the allocation, then the CERT_INFO it points
//! at, the parsed certificate and everything the CERT_INFO's pointers
//! point into. It counts its references; the last free releases it.
//!
//! Beside the certificate a context carries its properties: what Windows
//! filed with it - a friendly name, the purposes a root is trusted for -
//! by property number, as the bytes Windows keeps.
//!
//! A store is a list of contexts. It holds a reference on each, and
//! each context holds one on its store (CERT_CONTEXT names its store),
//! so a store outlives its close for as long as a context from it is
//! still held - which is what Windows documents for CertCloseStore
//! without CERT_CLOSE_STORE_FORCE_FLAG.
//!
//! A collection is a store with no contexts of its own: a list of other
//! stores, read as one, the highest priority first. It keeps its members
//! open, so a program may close a store it has just added - Chromium
//! does - and still find the certificates through the collection.

use crate::cert::{self, Cert};
use crate::sys::Lock;
use alloc::boxed::Box;
use alloc::vec::Vec;
use core::ffi::c_void;
use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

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
    pub properties: Lock<Properties>,
}

/// Properties by number.
pub type Properties = Vec<(u32, Vec<u8>)>;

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
        properties: Lock::new(Vec::new()),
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

/// A second context for the same certificate, with the same properties,
/// in no store.
pub fn copy(ctx: &Ctx) -> Option<*mut Ctx> {
    let made = new_context(cert::parse(&ctx.cert.der)?);
    let properties = ctx.properties.lock().clone();
    unsafe { *(*made).properties.lock() = properties };
    Some(made)
}

/// Gives a context the properties of a list that it does not have.
pub fn add_properties(ctx: &Ctx, more: Properties) {
    let mut own = ctx.properties.lock();
    for (id, value) in more {
        if !own.iter().any(|(i, _)| *i == id) {
            own.push((id, value));
        }
    }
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
    // The store is held across this: when the context's last user lets
    // go of it, another thread may be emptying the store it is in.
    let store = unsafe { (*ctx).public.store };
    if !store.is_null() {
        unsafe { (*store).refs.fetch_add(1, Ordering::AcqRel) };
    }
    if unsafe { (*ctx).refs.fetch_sub(1, Ordering::AcqRel) } == 1 {
        unsafe {
            (*ctx).magic = 0;
            drop(Box::from_raw(ctx));
        }
        if !store.is_null() {
            release_store(store);
        }
    }
    if !store.is_null() {
        settle(unsafe { &*store });
        release_store(store);
    }
}

// ---- stores ---------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// The program's own, written by it and gone with it.
    Memory,
    /// A view of the machine's certificates, read-only.
    System,
    /// Other stores, read as one.
    Collection,
}

struct Member {
    store: *mut Store,
    /// Whether what is added to the collection may go here.
    takes_additions: bool,
    priority: u32,
}

pub struct Store {
    magic: u64,
    /// One for the contents, one for each context that names it.
    refs: AtomicUsize,
    /// One for the open handle, one for each collection it is in. The
    /// contents go when this reaches zero.
    opens: AtomicUsize,
    /// Its handle has been closed; a second close is refused rather than
    /// taking a reference the handle no longer holds.
    closed: AtomicBool,
    /// CERT_STORE_DEFER_CLOSE_UNTIL_LAST_FREE_FLAG: after the close the
    /// contents stay for as long as anyone holds a context from here, so
    /// that a program handed one certificate can still find the others
    /// that came with it.
    deferred: bool,
    pub kind: Kind,
    /// CERT_ACCESS_STATE_PROP_ID for a context from here.
    pub access: u32,
    certs: Lock<Vec<*mut Ctx>>,
    members: Lock<Vec<Member>>,
}

unsafe impl Send for Store {}
unsafe impl Sync for Store {}

pub fn new_store(kind: Kind, access: u32, deferred: bool) -> *mut Store {
    Box::into_raw(Box::new(Store {
        magic: STORE_MAGIC,
        refs: AtomicUsize::new(1),
        opens: AtomicUsize::new(1),
        closed: AtomicBool::new(false),
        deferred,
        kind,
        access,
        certs: Lock::new(Vec::new()),
        members: Lock::new(Vec::new()),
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

/// How a close went.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Closed {
    Done,
    /// Closed, with contexts from it still held by the program.
    Pending,
    /// It was closed before.
    Already,
}

/// Closes the handle. The contents go with it, unless a collection still
/// has the store.
pub fn close(store: &Store) -> Closed {
    if store.closed.swap(true, Ordering::AcqRel) {
        return Closed::Already;
    }
    let held = store.certs.lock().iter().any(|&c| unsafe { (*c).refs.load(Ordering::Acquire) } > 1);
    let_go(store);
    if held { Closed::Pending } else { Closed::Done }
}

/// Drops one hold on the contents.
fn let_go(store: &Store) {
    if store.opens.fetch_sub(1, Ordering::AcqRel) != 1 {
        return;
    }
    if store.deferred {
        settle(store);
    } else {
        empty(store);
    }
}

/// Empties a store with nobody left to read it.
fn empty(store: &Store) {
    let contexts: Vec<*mut Ctx> = core::mem::take(&mut *store.certs.lock());
    let members: Vec<Member> = core::mem::take(&mut *store.members.lock());
    for ctx in contexts {
        release(ctx);
    }
    for m in members {
        let_go(unsafe { &*m.store });
        release_store(m.store);
    }
    release_store(store as *const Store as *mut Store);
}

/// Empties a store closed with its contents deferred, once no context
/// from it is held by anyone but itself.
fn settle(store: &Store) {
    if !store.deferred || store.opens.load(Ordering::Acquire) != 0 {
        return;
    }
    {
        let list = store.certs.lock();
        if list.iter().any(|&c| unsafe { (*c).refs.load(Ordering::Acquire) } > 1) {
            return;
        }
        // Only one of several threads arriving here at once may empty it.
        if store.opens.compare_exchange(0, usize::MAX / 2, Ordering::AcqRel, Ordering::Relaxed).is_err() {
            return;
        }
    }
    empty(store);
}

/// Whether `from` is `wanted` or a collection that leads to it.
fn reaches(from: *const Store, wanted: *const Store) -> bool {
    from == wanted || unsafe { &*from }.members.lock().iter().any(|m| reaches(m.store, wanted))
}

/// Puts a store in a collection, after those of the same or a higher
/// priority. False if that would put the collection inside itself.
pub fn join(collection: &Store, store: &Store, takes_additions: bool, priority: u32) -> bool {
    if reaches(store, collection) {
        return false;
    }
    let s = store as *const Store as *mut Store;
    store.opens.fetch_add(1, Ordering::AcqRel);
    store.refs.fetch_add(1, Ordering::AcqRel);
    let mut members = collection.members.lock();
    let at = members.iter().position(|m| m.priority < priority).unwrap_or(members.len());
    members.insert(at, Member { store: s, takes_additions, priority });
    true
}

/// The store something added to this one goes into: itself, or a
/// collection's first member that takes additions. None when nothing
/// here can be written to.
pub fn writable(store: &Store) -> Option<&Store> {
    match store.kind {
        Kind::Memory => Some(store),
        Kind::System => None,
        Kind::Collection => store
            .members
            .lock()
            .iter()
            .filter(|m| m.takes_additions)
            .find_map(|m| writable(unsafe { &*m.store })),
    }
}

/// Gives every context in a store to `f`, a collection's members in
/// their order and each store once, until it says to stop.
pub fn walk(store: &Store, f: &mut dyn FnMut(*mut Ctx) -> bool) {
    let mut seen = Vec::new();
    visit(store, &mut seen, f);
}

fn visit(store: &Store, seen: &mut Vec<*const Store>, f: &mut dyn FnMut(*mut Ctx) -> bool) -> bool {
    if seen.contains(&(store as *const Store)) {
        return true;
    }
    seen.push(store);
    for &c in store.certs.lock().iter() {
        if !f(c) {
            return false;
        }
    }
    store.members.lock().iter().all(|m| visit(unsafe { &*m.store }, seen, f))
}

/// The contexts in a store, each with a reference taken for the caller.
pub fn snapshot(store: &Store) -> Vec<*mut Ctx> {
    let mut out = Vec::new();
    walk(store, &mut |c| {
        out.push(add_ref(c));
        true
    });
    out
}

/// The first context after `previous` (or the first of all) that `wanted`
/// takes, with a reference for the caller. None when there is no more, or
/// `previous` is not in the store.
pub fn next(store: &Store, previous: Option<&Ctx>, wanted: &dyn Fn(&Ctx) -> bool) -> Option<*mut Ctx> {
    let mut passed = previous.is_none();
    let mut found = None;
    walk(store, &mut |c| {
        if passed && wanted(unsafe { &*c }) {
            found = Some(add_ref(c));
            return false;
        }
        passed |= previous.is_some_and(|p| p as *const Ctx == c as *const Ctx);
        true
    });
    found
}
