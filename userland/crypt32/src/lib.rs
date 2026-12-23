//! `crypt32.dll`: certificate stores and chain building - not here yet,
//! and never pretended.
//!
//! Unity imports eight functions from here (read off UnityPlayer.dll's
//! import table). Its TLS is its own UnityTLS (mbedTLS); Windows is asked
//! only whether a server's certificate chains to a root the machine
//! trusts. UnityTLS puts the server's certificates into a memory store
//! (`CertOpenStore`, `CertAddEncodedCertificateToStore`), asks for a
//! chain (`CertGetCertificateChain`), checks it against the SSL policy
//! (`CertVerifyCertificateChainPolicy`) and frees it all.
//!
//! The kernel has an X.509 chain verifier and a root list (x509.rs,
//! roots.rs) and this library will sit on them. Until it does, the one
//! answer that must never be given is "trusted": a chain this library
//! did not check, reported good, is a TLS connection to whoever answers.
//! So every path fails, closed, with the error Windows documents:
//!
//! - `CertOpenStore` returns NULL. A system store ("ROOT", "MY", ...) is
//!   ERROR_FILE_NOT_FOUND: there is no certificate store by that name on
//!   this system. Any other provider - the memory store included - is
//!   ERROR_NOT_SUPPORTED: this library cannot hold certificates yet.
//! - So no store and no certificate context is ever handed out, and the
//!   calls that take one are given something that is not one:
//!   `CertAddEncodedCertificateToStore` and `CertGetCertificateChain`
//!   return FALSE with E_INVALIDARG, out-pointers cleared.
//! - `CertVerifyCertificateChainPolicy` returns FALSE with E_INVALIDARG
//!   for the same reason - and also writes CERT_E_CHAINING ("a
//!   certificate chain could not be built to a trusted root authority")
//!   into the caller's status, with no element named. A caller that
//!   reads only the status and not the return value, which is a common
//!   mistake, still sees a failure rather than the zero it left there.
//! - `CertCloseStore(NULL)` and the two free calls succeed, as Windows
//!   documents for them; `CertCloseStore` of anything else is FALSE with
//!   E_INVALIDARG.
//! - `CryptEncodeObject` has no encoder for any structure: FALSE with
//!   ERROR_FILE_NOT_FOUND, which is what Windows reports when it finds no
//!   encoding function for the type asked for. The length is set to 0.

#![no_std]
#![allow(non_snake_case)]

use core::ffi::c_void;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn SetLastError(code: u32);
}

const ERROR_FILE_NOT_FOUND: u32 = 2;
const ERROR_NOT_SUPPORTED: u32 = 50;
const E_INVALIDARG: u32 = 0x8007_0057;
const CERT_E_CHAINING: u32 = 0x800B_010A;

/// The predefined store providers that name a system store. A provider
/// is a small integer cast to a pointer, or an OID string.
const CERT_STORE_PROV_SYSTEM_A: usize = 9;
const CERT_STORE_PROV_SYSTEM_W: usize = 10;
const CERT_STORE_PROV_SYSTEM_REGISTRY_A: usize = 12;
const CERT_STORE_PROV_SYSTEM_REGISTRY_W: usize = 13;
const CERT_STORE_PROV_PHYSICAL_W: usize = 14;

#[unsafe(no_mangle)]
pub extern "system" fn DllMain(_module: *mut c_void, _reason: u32, _reserved: *mut c_void) -> i32 {
    1
}

fn fail<T>(code: u32, value: T) -> T {
    unsafe { SetLastError(code) };
    value
}

fn is_system_provider(provider: *const u8) -> bool {
    let p = provider as usize;
    if p > 0xFFFF {
        // An OID string: "System" and "SystemRegistry" name system stores
        // by string as well as by number.
        let mut word = [0u8; 16];
        let mut n = 0;
        while n < word.len() {
            let c = unsafe { provider.add(n).read() };
            if c == 0 {
                break;
            }
            word[n] = c.to_ascii_lowercase();
            n += 1;
        }
        let word = &word[..n];
        return word == b"system" || word == b"systemregistry" || word == b"physical";
    }
    matches!(
        p,
        CERT_STORE_PROV_SYSTEM_A
            | CERT_STORE_PROV_SYSTEM_W
            | CERT_STORE_PROV_SYSTEM_REGISTRY_A
            | CERT_STORE_PROV_SYSTEM_REGISTRY_W
            | CERT_STORE_PROV_PHYSICAL_W
    )
}

#[unsafe(no_mangle)]
pub extern "system" fn CertOpenStore(
    provider: *const u8, _encoding: u32, _crypt_provider: usize, _flags: u32, _parameter: *const c_void,
) -> *mut c_void {
    let null = core::ptr::null_mut();
    if is_system_provider(provider) {
        fail(ERROR_FILE_NOT_FOUND, null)
    } else {
        fail(ERROR_NOT_SUPPORTED, null)
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn CertCloseStore(store: *mut c_void, _flags: u32) -> i32 {
    if store.is_null() {
        return 1;
    }
    fail(E_INVALIDARG, 0)
}

#[unsafe(no_mangle)]
pub extern "system" fn CertAddEncodedCertificateToStore(
    _store: *mut c_void, _encoding: u32, _encoded: *const u8, _length: u32,
    _disposition: u32, context: *mut *mut c_void,
) -> i32 {
    if !context.is_null() {
        unsafe { context.write_unaligned(core::ptr::null_mut()) };
    }
    fail(E_INVALIDARG, 0)
}

#[unsafe(no_mangle)]
pub extern "system" fn CertFreeCertificateContext(_context: *const c_void) -> i32 {
    1
}

#[unsafe(no_mangle)]
pub extern "system" fn CertGetCertificateChain(
    _engine: *mut c_void, _context: *const c_void, _time: *const c_void, _extra: *mut c_void,
    _parameters: *const c_void, _flags: u32, _reserved: *mut c_void, chain: *mut *const c_void,
) -> i32 {
    if !chain.is_null() {
        unsafe { chain.write_unaligned(core::ptr::null()) };
    }
    fail(E_INVALIDARG, 0)
}

#[unsafe(no_mangle)]
pub extern "system" fn CertFreeCertificateChain(_chain: *const c_void) {}

/// CERT_CHAIN_POLICY_STATUS: its size, the error, the chain and element
/// the error is about, and an extra pointer.
#[repr(C)]
pub struct PolicyStatus {
    size: u32,
    error: u32,
    chain_index: i32,
    element_index: i32,
    extra: *mut c_void,
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn CertVerifyCertificateChainPolicy(
    _policy: *const u8, _chain: *const c_void, _parameters: *const c_void, status: *mut PolicyStatus,
) -> i32 {
    if !status.is_null() {
        let size = unsafe { (&raw const (*status).size).read_unaligned() };
        // Up to the two indices, which every version of the structure has.
        if size >= 16 {
            unsafe {
                (&raw mut (*status).error).write_unaligned(CERT_E_CHAINING);
                (&raw mut (*status).chain_index).write_unaligned(-1);
                (&raw mut (*status).element_index).write_unaligned(-1);
            }
        } else if size >= 8 {
            unsafe { (&raw mut (*status).error).write_unaligned(CERT_E_CHAINING) };
        }
    }
    fail(E_INVALIDARG, 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn CryptEncodeObject(
    _encoding: u32, _structure: *const u8, _info: *const c_void, _encoded: *mut u8, length: *mut u32,
) -> i32 {
    if !length.is_null() {
        unsafe { length.write_unaligned(0) };
    }
    fail(ERROR_FILE_NOT_FOUND, 0)
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {
        core::hint::spin_loop();
    }
}
