//! HTTPS the way the game does it: TLS in the program, crypt32 deciding
//! whom to believe.
//!
//! Monsters & Memories' TLS is Unity's own (mbedTLS inside
//! UnityPlayer.dll); what it asks of the system is Winsock, random bytes
//! (BCryptGenRandom) and one question to crypt32 - does this chain lead
//! to a root this machine trusts, for this name - asked in a fixed
//! sequence of calls (see userland/crypt32/src/lib.rs). This program
//! puts the same pieces together: the kernel's TLS 1.3 client
//! (kernel/src/tls.rs, compiled into this program) over Winsock, its key
//! from the processor's generator, and every server's chain put to
//! crypt32 in exactly Unity's sequence, with Unity's own reading of the
//! answers (cases.rs) deciding.
//!
//! What it checks, in order:
//!
//! 1. crypt32's own arithmetic checks (SHA-1 and MD5 vectors, the name
//!    rules) and that it found a root store.
//! 2. The calls themselves: dispositions, refusals, the revocation
//!    answer, encoding a key - each the documented result.
//! 3. Thirty chains made for the purpose (tools/tlstest/mkpki.py), each
//!    with the exact verdict it must get: good ones trusted, and expired,
//!    wrong-name, untrusted, forged, distrusted, constrained and
//!    mis-purposed ones each refused for its own reason.
//! 4. Real HTTPS to the test servers tools/tlstest/serve.py runs on the
//!    emulator's host: a page from the good ones, and refusals from the
//!    expired, wrong-name and untrusted ones and from one whose records
//!    are tampered with in flight.
//! 5. Real HTTPS to example.com, with its real chain checked against the
//!    root store crypt32 found - on the laptop, the laptop's own
//!    Windows store.
//!
//! 3 and 4 need the emulator's test hive (its test root in the ROOT
//! store) and test servers; where they are not there - on the laptop -
//! they are reported absent rather than failed. 5 needs a way out.
//! A line per check; 0 when none failed.

#![no_std]
#![no_main]
#![allow(non_snake_case)]
#![allow(dead_code)]

#[macro_use]
extern crate alloc;

#[macro_export]
macro_rules! serial_println {
    ($($t:tt)*) => { $crate::say(&alloc::format!($($t)*)) };
}

#[path = "../../../kernel/src/asn1.rs"] mod asn1;
#[path = "../../../kernel/src/bigint.rs"] mod bigint;
#[path = "../../../kernel/src/crypto.rs"] mod crypto;
#[path = "../../../kernel/src/ecdsa.rs"] mod ecdsa;
#[path = "../../../kernel/src/ecdsa_vectors.rs"] mod ecdsa_vectors;
#[path = "../../../kernel/src/rsa.rs"] mod rsa;
#[path = "../../../kernel/src/sha512.rs"] mod sha512;
#[path = "../../../kernel/src/x25519.rs"] mod x25519;
#[path = "../../../kernel/src/x509.rs"] mod x509;
#[path = "../../../kernel/src/tls.rs"] mod tls;
#[path = "../../common/hwrandom.rs"] mod hwrandom;
#[path = "../../crypt32/src/clock.rs"] mod civil;
#[path = "../../crypt32/src/mem.rs"] mod mem;
mod cases;
mod shims;
use shims::{clock, random, roots, socket, time};

use alloc::string::String;
use alloc::vec::Vec;
use core::ffi::c_void;

type Handle = *mut c_void;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetStdHandle(which: u32) -> Handle;
    fn WriteConsoleA(handle: Handle, buffer: *const u8, to_write: u32, written: *mut u32, reserved: *mut c_void) -> i32;
    fn ExitProcess(code: u32) -> !;
    fn GetProcessHeap() -> Handle;
    fn HeapAlloc(heap: Handle, flags: u32, bytes: usize) -> *mut c_void;
    fn HeapFree(heap: Handle, flags: u32, at: *mut c_void) -> i32;
    fn GetLastError() -> u32;
    fn SetLastError(code: u32);
}

#[link(name = "ws2_32", kind = "raw-dylib")]
unsafe extern "system" {
    fn WSAStartup(wanted: u16, data: *mut u8) -> i32;
    fn getaddrinfo(node: *const u8, service: *const u8, hints: *const c_void, out: *mut *mut AddrInfo) -> i32;
    fn freeaddrinfo(info: *mut AddrInfo);
}

#[repr(C)]
struct AddrInfo {
    flags: i32,
    family: i32,
    socktype: i32,
    protocol: i32,
    addrlen: usize,
    canonname: *const u8,
    addr: *const u8,
    next: *mut AddrInfo,
}

#[link(name = "crypt32", kind = "raw-dylib")]
unsafe extern "system" {
    fn CertOpenStore(provider: *const u8, encoding: u32, crypt: usize, flags: u32, parameter: *const c_void) -> Handle;
    fn CertCloseStore(store: Handle, flags: u32) -> i32;
    fn CertAddEncodedCertificateToStore(store: Handle, encoding: u32, der: *const u8, length: u32, disposition: u32,
                                        out: *mut *const c_void) -> i32;
    fn CertFreeCertificateContext(context: *const c_void) -> i32;
    fn CertEnumCertificatesInStore(store: Handle, previous: *const c_void) -> *const c_void;
    fn CertGetCertificateChain(engine: Handle, context: *const c_void, time: *const u64, extra: Handle,
                               parameters: *const ChainPara, flags: u32, reserved: *mut c_void,
                               out: *mut *const c_void) -> i32;
    fn CertFreeCertificateChain(chain: *const c_void);
    fn CertDuplicateCertificateChain(chain: *const c_void) -> *const c_void;
    fn CertVerifyCertificateChainPolicy(policy: *const u8, chain: *const c_void, parameters: *const PolicyPara,
                                        status: *mut PolicyStatus) -> i32;
    fn CryptEncodeObject(encoding: u32, structure: *const u8, info: *const c_void, out: *mut u8, length: *mut u32) -> i32;
    fn MuninnCrypt32SelfTest() -> u32;
}

#[repr(C)]
struct EnhkeyUsage {
    count: u32,
    ids: *const *const u8,
}
#[repr(C)]
struct UsageMatch {
    kind: u32,
    usage: EnhkeyUsage,
}
#[repr(C)]
pub struct ChainPara {
    size: u32,
    usage: UsageMatch,
}
#[repr(C)]
struct SslExtra {
    size: u32,
    auth_type: u32,
    checks: u32,
    server: *const u16,
}
#[repr(C)]
pub struct PolicyPara {
    size: u32,
    flags: u32,
    extra: *const c_void,
}
#[repr(C)]
pub struct PolicyStatus {
    size: u32,
    error: u32,
    chain: i32,
    element: i32,
    extra: *mut c_void,
}

struct Heap;
unsafe impl core::alloc::GlobalAlloc for Heap {
    unsafe fn alloc(&self, layout: core::alloc::Layout) -> *mut u8 {
        if layout.align() > 16 {
            return core::ptr::null_mut();
        }
        unsafe { HeapAlloc(GetProcessHeap(), 0, layout.size().max(1)) as *mut u8 }
    }
    unsafe fn dealloc(&self, at: *mut u8, _: core::alloc::Layout) {
        unsafe { HeapFree(GetProcessHeap(), 0, at as *mut c_void) };
    }
}
#[global_allocator]
static HEAP: Heap = Heap;

static mut OUT: Handle = core::ptr::null_mut();
static mut PASSED: u32 = 0;
static mut FAILED: u32 = 0;
static mut ABSENT: u32 = 0;

pub fn say(text: &str) {
    let mut written = 0u32;
    let mut line = String::from(text);
    if !line.ends_with('\n') {
        line.push('\n');
    }
    unsafe { WriteConsoleA(OUT, line.as_ptr(), line.len() as u32, &mut written, core::ptr::null_mut()) };
}

fn check(good: bool, what: &str) -> bool {
    if good {
        unsafe { PASSED += 1 };
        say(&format!("httpstest: ok   {what}"));
    } else {
        unsafe { FAILED += 1 };
        say(&format!("httpstest: FAIL {what}"));
    }
    good
}

fn absent(what: &str, why: &str) {
    unsafe { ABSENT += 1 };
    say(&format!("httpstest: --   {what}: {why}"));
}

macro_rules! certificates {
    ($($name:literal),* $(,)?) => {
        fn der(label: &str) -> &'static [u8] {
            match label {
                $($name => include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../target/tlstest/", $name, ".der")),)*
                _ => &[],
            }
        }
    };
}

certificates!(
    "root", "intermediate", "ec_intermediate", "leaf", "ec_leaf", "expired", "not_yet", "pss", "client_only",
    "sha1", "weak_key", "critical", "bad_signature", "not_ca", "under_not_ca", "deep_intermediate", "deep_leaf",
    "constrained", "constrained_ok", "constrained_bad", "refused_intermediate", "under_refused", "listed",
    "stored_intermediate", "under_stored", "client_root", "under_client_root", "dated_root", "under_dated_new",
    "under_dated_old", "untrusted_root", "untrusted", "forged_root", "sha1_forged",
);

const X509_ASN_ENCODING: u32 = 1;
const ADD_NEW: u32 = 1;
const ADD_ALWAYS: u32 = 4;
const POLICY_BASE: usize = 1;
const POLICY_AUTHENTICODE: usize = 2;
const POLICY_SSL: usize = 4;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(core::iter::once(0)).collect()
}

fn memory_store() -> Handle {
    unsafe { CertOpenStore(2 as *const u8, 0, 0, 0, core::ptr::null()) }
}

fn add(store: Handle, der: &[u8], disposition: u32) -> Option<*const c_void> {
    let mut out: *const c_void = core::ptr::null();
    let ok = unsafe { CertAddEncodedCertificateToStore(store, X509_ASN_ENCODING, der.as_ptr(), der.len() as u32, disposition, &mut out) };
    if ok != 0 { Some(out) } else { None }
}

unsafe fn read<T: Copy>(at: usize) -> T {
    unsafe { (at as *const T).read_unaligned() }
}

/// The chain's elements: each context and its TrustStatus.dwErrorStatus,
/// read at the offsets Unity reads them.
fn elements(chain: *const c_void) -> Vec<(*const c_void, u32)> {
    let mut out = Vec::new();
    unsafe {
        let c = chain as usize;
        if read::<u32>(c + 0xC) == 0 {
            return out;
        }
        let simple: usize = read(read::<usize>(c + 0x10));
        let count: u32 = read(simple + 0xC);
        let list: usize = read(simple + 0x10);
        for i in 0..count as usize {
            let e: usize = read(list + 8 * i);
            out.push((read::<usize>(e + 8) as *const c_void, read::<u32>(e + 0x10)));
        }
    }
    out
}

fn policy(chain: *const c_void, which: usize, flags: u32, host: Option<&str>, checks: u32) -> u32 {
    let name = host.map(wide);
    let extra = SslExtra {
        size: core::mem::size_of::<SslExtra>() as u32,
        auth_type: 2,
        checks,
        server: name.as_ref().map(|n| n.as_ptr()).unwrap_or(core::ptr::null()),
    };
    let para = PolicyPara { size: 16, flags, extra: &extra as *const SslExtra as *const c_void };
    let mut status = PolicyStatus { size: 24, error: 0xDEAD, chain: 0, element: 0, extra: core::ptr::null_mut() };
    let ok = unsafe { CertVerifyCertificateChainPolicy(which as *const u8, chain, &para, &mut status) };
    if ok == 0 {
        return 0xFFFF_FFFF;
    }
    status.error
}

static USAGES: [&[u8]; 3] = [b"1.3.6.1.5.5.7.3.1\0", b"1.3.6.1.4.1.311.10.3.3\0", b"2.16.840.1.113730.4.1\0"];

fn chain_para(list: &[*const u8; 3]) -> ChainPara {
    ChainPara {
        size: core::mem::size_of::<ChainPara>() as u32,
        usage: UsageMatch { kind: 1, usage: EnhkeyUsage { count: 3, ids: list.as_ptr() } },
    }
}

struct Verdict {
    first: u32,
    unity: u32,
    errors: Vec<u32>,
    keys_encode: bool,
}

/// Unity's sequence, call for call (UnityPlayer.dll's
/// unitytls_x509verify_default_ca): a memory store, every certificate
/// added with CERT_STORE_ADD_ALWAYS, the chain with the three purposes
/// OR'd, the SSL policy as a server with the name - then, if that says
/// "not trusted", again with ALLOW_UNKNOWN_CA and with that and the date
/// flags - every element's status, every key re-encoded.
fn unity_verify(chain: &[&[u8]], host: &str, flags: u32) -> Option<Verdict> {
    let store = memory_store();
    if store.is_null() {
        return None;
    }
    let mut leaf: *const c_void = core::ptr::null();
    for (i, der) in chain.iter().enumerate() {
        let mut out: *const c_void = core::ptr::null();
        let want = if i == 0 { &mut out as *mut *const c_void } else { core::ptr::null_mut() };
        let ok = unsafe { CertAddEncodedCertificateToStore(store, X509_ASN_ENCODING, der.as_ptr(), der.len() as u32, ADD_ALWAYS, want) };
        if i == 0 {
            if ok == 0 {
                unsafe { CertCloseStore(store, 0) };
                return None;
            }
            leaf = out;
        }
    }
    let list = [USAGES[0].as_ptr(), USAGES[1].as_ptr(), USAGES[2].as_ptr()];
    let para = chain_para(&list);
    let mut context: *const c_void = core::ptr::null();
    let built = unsafe { CertGetCertificateChain(core::ptr::null_mut(), leaf, core::ptr::null(), store, &para, flags,
                                                 core::ptr::null_mut(), &mut context) };
    if built == 0 {
        unsafe {
            CertFreeCertificateContext(leaf);
            CertCloseStore(store, 0);
        }
        return None;
    }
    let first = policy(context, POLICY_SSL, 0, Some(host), 0);
    let (second, third) = if cases::unity_policy(first) == cases::U_NOT_TRUSTED {
        (Some(policy(context, POLICY_SSL, 0x10, Some(host), 0)), Some(policy(context, POLICY_SSL, 0x17, Some(host), 0)))
    } else {
        (None, None)
    };
    let els = elements(context);
    let errors: Vec<u32> = els.iter().map(|e| e.1).collect();
    let keys_encode = els.iter().all(|&(ctx, _)| key_encodes(ctx));
    let unity = cases::unity(first, second, third, &errors);
    unsafe {
        CertFreeCertificateChain(context);
        CertFreeCertificateContext(leaf);
        CertCloseStore(store, 0);
    }
    Some(Verdict { first, unity, errors, keys_encode })
}

/// CryptEncodeObject(X509_PUBLIC_KEY_INFO) of a context's key gives back
/// the SubjectPublicKeyInfo exactly as it is in the certificate.
fn key_encodes(ctx: *const c_void) -> bool {
    unsafe {
        let c = ctx as usize;
        let der = core::slice::from_raw_parts(read::<usize>(c + 8) as *const u8, read::<u32>(c + 16) as usize);
        let info: usize = read(c + 24);
        let spki = info + 0x60;
        let mut length = 0u32;
        if CryptEncodeObject(X509_ASN_ENCODING, 8 as *const u8, spki as *const c_void, core::ptr::null_mut(), &mut length) == 0 {
            return false;
        }
        let mut out = vec![0u8; length as usize];
        if CryptEncodeObject(X509_ASN_ENCODING, 8 as *const u8, spki as *const c_void, out.as_mut_ptr(), &mut length) == 0 {
            return false;
        }
        // Find the same bytes in the certificate.
        der.windows(out.len()).any(|w| w == &out[..])
    }
}

fn the_calls() {
    say("httpstest: ---- the calls ----");
    check(unsafe { MuninnCrypt32SelfTest() } == 0, "crypt32's own checks: SHA-1 and MD5 vectors, host names, constraints, DER");

    let store = memory_store();
    check(!store.is_null(), "CertOpenStore(CERT_STORE_PROV_MEMORY) gives a store");
    let leaf = der("leaf");
    let first = add(store, leaf, ADD_NEW);
    check(first.map(|c| !c.is_null()).unwrap_or(false), "CertAddEncodedCertificateToStore adds a certificate and hands back its context");
    let again = add(store, leaf, ADD_NEW);
    check(again.is_none() && unsafe { GetLastError() } == 0x8009_2005,
          "  the same one again with CERT_STORE_ADD_NEW: FALSE, CRYPT_E_EXISTS");
    let garbage = [0x30u8, 0x03, 0x02, 0x01, 0x01];
    check(add(store, &garbage, ADD_ALWAYS).is_none() && unsafe { GetLastError() } == 0x8009_310B,
          "  something that is not a certificate: FALSE, CRYPT_E_ASN1_BADTAG");
    let second = add(store, der("intermediate"), ADD_ALWAYS);
    unsafe {
        let mut seen = 0;
        let mut ctx = CertEnumCertificatesInStore(store, core::ptr::null());
        while !ctx.is_null() {
            seen += 1;
            ctx = CertEnumCertificatesInStore(store, ctx);
        }
        check(seen == 2 && GetLastError() == 0x8009_2004, "CertEnumCertificatesInStore walks both, then NULL with CRYPT_E_NOT_FOUND");
    }
    if let Some(c) = first {
        unsafe {
            let c = c as usize;
            let info: usize = read(c + 24);
            let spki = (info + 0x60) as *const c_void;
            let mut length = 0u32;
            let sized = CryptEncodeObject(X509_ASN_ENCODING, 8 as *const u8, spki, core::ptr::null_mut(), &mut length);
            let mut small = [0u8; 8];
            let mut room = 8u32;
            let refused = CryptEncodeObject(X509_ASN_ENCODING, 8 as *const u8, spki, small.as_mut_ptr(), &mut room) == 0
                && GetLastError() == 234
                && room == length;
            check(sized != 0 && length > 200 && refused,
                  "CryptEncodeObject(X509_PUBLIC_KEY_INFO): the size asked first; too small a buffer, ERROR_MORE_DATA and the size");
            check(key_encodes(c as *const c_void), "  and the key it encodes is the certificate's SubjectPublicKeyInfo, byte for byte");
            let mut length = 0u32;
            check(CryptEncodeObject(X509_ASN_ENCODING, 1 as *const u8, spki, core::ptr::null_mut(), &mut length) == 0
                  && GetLastError() == 2, "  another structure: FALSE, ERROR_FILE_NOT_FOUND - no encoder for it");
        }
    }
    let list = [USAGES[0].as_ptr(), USAGES[1].as_ptr(), USAGES[2].as_ptr()];
    let para = chain_para(&list);
    unsafe {
        check(CertGetCertificateChain(core::ptr::null_mut(), first.unwrap_or(core::ptr::null()), core::ptr::null(),
                                      store, &para, 0, core::ptr::null_mut(), core::ptr::null_mut()) == 0
              && GetLastError() == 0x8007_0057, "CertGetCertificateChain with nowhere to put the chain: FALSE, E_INVALIDARG");
        let mut chain: *const c_void = core::ptr::null();
        let built = CertGetCertificateChain(core::ptr::null_mut(), first.unwrap_or(core::ptr::null()), core::ptr::null(),
                                            store, &para, 0, core::ptr::null_mut(), &mut chain);
        if check(built != 0 && !chain.is_null(), "CertGetCertificateChain gives a chain") {
            let mut status = PolicyStatus { size: 24, error: 0, chain: 0, element: 0, extra: core::ptr::null_mut() };
            let para = PolicyPara { size: 16, flags: 0, extra: core::ptr::null() };
            let ok = CertVerifyCertificateChainPolicy(POLICY_AUTHENTICODE as *const u8, chain, &para, &mut status);
            check(ok == 0 && status.error != 0, "  a policy not implemented here: FALSE, and the status still says no");
            let copy = CertDuplicateCertificateChain(chain);
            CertFreeCertificateChain(chain);
            check(copy == chain && elements(copy).len() >= 1, "  CertDuplicateCertificateChain: the chain outlives one free");
            CertFreeCertificateChain(copy);
        }
        for c in [first, second].into_iter().flatten() {
            CertFreeCertificateContext(c);
        }
        check(CertCloseStore(store, 0) != 0, "CertCloseStore");
        check(CertCloseStore(core::ptr::null_mut(), 0) != 0, "CertCloseStore(NULL): TRUE, as documented");
    }
}

/// Whether the ROOT store crypt32 read holds the test root - the
/// emulator's test hive - and how many roots it has.
fn root_store() -> (usize, bool) {
    let name = wide("ROOT");
    let store = unsafe { CertOpenStore(10 as *const u8, 0, 0, 0x20000, name.as_ptr() as *const c_void) };
    if store.is_null() {
        return (0, false);
    }
    let test_root = der("root");
    let (mut count, mut has) = (0, false);
    unsafe {
        let mut ctx = CertEnumCertificatesInStore(store, core::ptr::null());
        while !ctx.is_null() {
            count += 1;
            let c = ctx as usize;
            let bytes = core::slice::from_raw_parts(read::<usize>(c + 8) as *const u8, read::<u32>(c + 16) as usize);
            if bytes == test_root {
                has = true;
            }
            ctx = CertEnumCertificatesInStore(store, ctx);
        }
        CertCloseStore(store, 0);
    }
    (count, has)
}

fn the_chains() {
    say("httpstest: ---- the chains, as Unity puts them to crypt32 ----");
    for case in cases::CASES {
        let chain: Vec<&[u8]> = case.chain.iter().map(|l| der(l)).collect();
        match unity_verify(&chain, case.host, 0) {
            Some(v) => {
                let good = v.first == case.error && v.unity == case.unity && v.keys_encode;
                if !good {
                    say(&format!("httpstest:      got policy {:#x}, Unity {:#x}, elements {:x?}, keys {}; wanted {:#x}, {:#x}",
                                 v.first, v.unity, v.errors, v.keys_encode, case.error, case.unity));
                }
                check(good, &format!("{}: {}", case.what, if case.unity == 0 { String::from("trusted") } else { format!("refused, {:#x}", case.error) }));
            }
            None => {
                check(false, &format!("{}: crypt32 would not take the chain", case.what));
            }
        }
    }
    // A forgeable signature is never verified, so no flag makes it good:
    // not even CERT_CHAIN_POLICY_IGNORE_WEAK_SIGNATURE_FLAG.
    {
        let store = memory_store();
        let leaf = add(store, der("sha1_forged"), ADD_ALWAYS).unwrap_or(core::ptr::null());
        add(store, der("intermediate"), ADD_ALWAYS);
        let list = [USAGES[0].as_ptr(), USAGES[1].as_ptr(), USAGES[2].as_ptr()];
        let para = chain_para(&list);
        let mut context: *const c_void = core::ptr::null();
        unsafe {
            CertGetCertificateChain(core::ptr::null_mut(), leaf, core::ptr::null(), store, &para, 0,
                                    core::ptr::null_mut(), &mut context);
            check(!context.is_null() && policy(context, POLICY_SSL, 0x0800_0000, Some("sha1.muninn.test"), 0) == 0x8009_6004,
                  "a rubbish SHA-1 signature, with the flag that ignores weak signatures: still refused");
            if !context.is_null() {
                CertFreeCertificateChain(context);
            }
            CertFreeCertificateContext(leaf);
            CertCloseStore(store, 0);
        }
    }
    // Revocation, which nothing here can check: asked for, it is
    // reported offline, and a caller that says to ignore it is obeyed.
    let chain = [der("leaf"), der("intermediate")];
    let store = memory_store();
    let leaf = add(store, chain[0], ADD_ALWAYS).unwrap_or(core::ptr::null());
    add(store, chain[1], ADD_ALWAYS);
    let list = [USAGES[0].as_ptr(), USAGES[1].as_ptr(), USAGES[2].as_ptr()];
    let para = chain_para(&list);
    let mut context: *const c_void = core::ptr::null();
    unsafe {
        CertGetCertificateChain(core::ptr::null_mut(), leaf, core::ptr::null(), store, &para, 0x1000_0000,
                                core::ptr::null_mut(), &mut context);
        if !context.is_null() {
            let errors: Vec<u32> = elements(context).iter().map(|e| e.1).collect();
            check(errors.first() == Some(&0x0100_0040) && policy(context, POLICY_SSL, 0, Some("good.muninn.test"), 0) == 0x8009_2013,
                  "revocation asked for: unknown and offline (CRYPT_E_REVOCATION_OFFLINE) - nothing is fetched");
            check(policy(context, POLICY_SSL, 0, Some("good.muninn.test"), 0x80) == 0,
                  "  and with SECURITY_FLAG_IGNORE_REVOCATION, the caller's choice, trusted");
            check(policy(context, POLICY_BASE, 0x100, None, 0) == 0, "  CERT_CHAIN_POLICY_BASE ignoring the end certificate's revocation: trusted");
            CertFreeCertificateChain(context);
        } else {
            check(false, "revocation asked for: no chain came back");
        }
        CertFreeCertificateContext(leaf);
        CertCloseStore(store, 0);
    }
}

/// The verdict for a TLS handshake: crypt32, asked as Unity asks.
fn crypt32_trusts(chain: &[Vec<u8>], host: &str) -> bool {
    let refs: Vec<&[u8]> = chain.iter().map(|c| &c[..]).collect();
    match unity_verify(&refs, host, 0) {
        Some(v) => {
            say(&format!("httpstest:      crypt32 on {}'s {} certificate(s): policy {:#x}, Unity {:#x}", host, chain.len(), v.first, v.unity));
            v.unity == 0
        }
        None => false,
    }
}

fn fetch(host: &str, address: [u8; 4], port: u16) -> Result<Vec<u8>, &'static str> {
    let Some(mut session) = tls::connect_checked(host, address, port, 15_000, &crypt32_trusts) else {
        return Err("refused");
    };
    let request = format!("GET / HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n");
    if !session.write(request.as_bytes()) {
        return Err("the request would not go");
    }
    let mut page = Vec::new();
    let mut chunk = [0u8; 2048];
    loop {
        match session.read(&mut chunk, 10_000) {
            Some(0) => break,
            Some(n) => {
                page.extend_from_slice(&chunk[..n]);
                if page.len() > 64 * 1024 {
                    break;
                }
            }
            None => {
                session.close();
                return Err("a record did not verify");
            }
        }
    }
    session.close();
    Ok(page)
}

const HOST: [u8; 4] = [10, 0, 2, 2];
const GOOD: u16 = 47443;
const EC: u16 = 47444;
const EXPIRED: u16 = 47445;
const UNTRUSTED: u16 = 47446;
const TAMPER: u16 = 47447;

fn the_test_servers() {
    say("httpstest: ---- HTTPS to the test servers ----");
    let page = fetch("good.muninn.test", HOST, GOOD);
    let said = |p: &Result<Vec<u8>, &str>, what: &str| match p {
        Ok(p) => p.starts_with(b"HTTP/1.") && p.windows(what.len()).any(|w| w == what.as_bytes()),
        Err(_) => false,
    };
    if let Err("refused") = page {
        // Nothing listening is not a refusal: check whether the server is
        // there before blaming the verifier.
        if socket::kernel_connect((HOST, GOOD), 3_000).map(socket::kernel_close).is_none() {
            absent("HTTPS to the test servers", "nothing answers on the emulator's host");
            return;
        }
    }
    check(said(&page, "muninn https test: good"), "an RSA chain: handshake, crypt32 says trusted, a page comes back");
    check(said(&fetch("ec.muninn.test", HOST, EC), "muninn https test: ec"), "an ECDSA chain: the same");
    check(fetch("nope.muninn.test", HOST, GOOD) == Err("refused"), "the right server under the wrong name: refused before anything is sent");
    check(fetch("expired.muninn.test", HOST, EXPIRED) == Err("refused"), "an expired certificate: refused");
    check(fetch("untrusted.muninn.test", HOST, UNTRUSTED) == Err("refused"), "a root this machine does not trust: refused");
    let tampered = fetch("good.muninn.test", HOST, TAMPER);
    match &tampered {
        Err(why) => say(&format!("httpstest:      the changed record: {why}")),
        Ok(page) => say(&format!("httpstest:      the changed record: none refused, {} byte(s) came back", page.len())),
    }
    check(tampered == Err("a record did not verify"),
          "a record changed in flight after the handshake: refused when read");
}

fn the_real_internet() {
    say("httpstest: ---- HTTPS to a real site, against the root store ----");
    let mut info: *mut AddrInfo = core::ptr::null_mut();
    let found = unsafe { getaddrinfo(b"example.com\0".as_ptr(), core::ptr::null(), core::ptr::null(), &mut info) };
    if found != 0 || info.is_null() {
        absent("example.com over HTTPS", "the name did not resolve - no way out");
        return;
    }
    let address = unsafe {
        let a = (*info).addr;
        [*a.add(4), *a.add(5), *a.add(6), *a.add(7)]
    };
    unsafe { freeaddrinfo(info) };
    let page = fetch("example.com", address, 443);
    check(matches!(&page, Ok(p) if p.starts_with(b"HTTP/1.") && p.len() > 200),
          "example.com: its real chain checked by crypt32 against the root store, and a page");
}

#[unsafe(no_mangle)]
pub extern "win64" fn start() -> ! {
    unsafe { OUT = GetStdHandle(0xFFFF_FFF5) };
    let mut startup = [0u8; 512];
    unsafe { WSAStartup(0x0202, startup.as_mut_ptr()) };

    the_calls();
    let (roots, emulator) = root_store();
    check(roots > 0, &format!("crypt32 found a root store: {roots} roots in ROOT"));
    if !random::trustworthy() {
        absent("HTTPS", "no hardware random generator - a key from a guessable seed is not a key");
    } else {
        if emulator {
            the_chains();
            the_test_servers();
        } else {
            absent("the test chains and servers", "this root store is not the emulator's test hive");
        }
        the_real_internet();
    }
    let (passed, failed, missing) = unsafe { (PASSED, FAILED, ABSENT) };
    if failed == 0 {
        say(&format!("httpstest: all {passed} checks passed ({missing} absent)"));
        unsafe { ExitProcess(0) };
    }
    say(&format!("httpstest: {failed} of {} checks failed", passed + failed));
    unsafe { ExitProcess(1) };
}

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    if let Some(l) = info.location() {
        say(&format!("httpstest: a panic at {}:{}", l.file(), l.line()));
    }
    unsafe { ExitProcess(99) }
}

/// The precompiled `alloc` carries cleanup pads that name the C++
/// personality routine; with panics aborting, nothing ever unwinds into
/// it, so it only has to exist - as in the Vulkan test programs.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __CxxFrameHandler3() -> ! {
    unsafe { ExitProcess(98) }
}
