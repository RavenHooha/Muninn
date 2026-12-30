//! `wintrust.dll`: whether a file is signed, and by whom.
//!
//! Nothing here can judge a signature yet, and it says so: every question is
//! TRUST_E_PROVIDER_UNKNOWN, Windows' answer when there is nobody to ask.
//! That is never "signed" and never "tampered with", and a program that
//! wants a signature takes it as not having one. There is no catalogue of
//! signed files either.

#![no_std]
#![allow(non_snake_case)]

#[path = "../../common/bare.rs"]
mod bare;

use core::ffi::c_void;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn SetLastError(code: u32);
}

const TRUST_E_PROVIDER_UNKNOWN: i32 = 0x800B_0001u32 as i32;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_NOT_SUPPORTED: u32 = 50;

fn refuse(error: u32) -> i32 {
    unsafe { SetLastError(error) };
    0
}

/// Verifying makes no state, so there is none to close either, and closing
/// it is as unknown as opening it.
#[unsafe(no_mangle)]
pub extern "system" fn WinVerifyTrust(_window: *mut c_void, _action: *const c_void, _data: *mut c_void) -> i32 {
    TRUST_E_PROVIDER_UNKNOWN
}

#[unsafe(no_mangle)]
pub extern "system" fn WTHelperProvDataFromStateData(_state: *mut c_void) -> *mut c_void {
    core::ptr::null_mut()
}

#[unsafe(no_mangle)]
pub extern "system" fn WTHelperGetProvSignerFromChain(
    _data: *mut c_void, _signer: u32, _counter: i32, _which: u32,
) -> *mut c_void {
    core::ptr::null_mut()
}

#[unsafe(no_mangle)]
pub extern "system" fn WTHelperGetProvCertFromChain(_signer: *mut c_void, _which: u32) -> *mut c_void {
    core::ptr::null_mut()
}

#[unsafe(no_mangle)]
pub extern "system" fn CryptCATAdminAcquireContext(_out: *mut *mut c_void, _system: *const c_void, _flags: u32) -> i32 {
    refuse(ERROR_NOT_SUPPORTED)
}

#[unsafe(no_mangle)]
pub extern "system" fn CryptCATAdminReleaseContext(_context: *mut c_void, _flags: u32) -> i32 {
    refuse(ERROR_INVALID_PARAMETER)
}

#[unsafe(no_mangle)]
pub extern "system" fn CryptCATAdminCalcHashFromFileHandle(
    _file: *mut c_void, _size: *mut u32, _hash: *mut u8, _flags: u32,
) -> i32 {
    refuse(ERROR_NOT_SUPPORTED)
}

#[unsafe(no_mangle)]
pub extern "system" fn CryptCATAdminEnumCatalogFromHash(
    _context: *mut c_void, _hash: *const u8, _size: u32, _flags: u32, _last: *mut *mut c_void,
) -> *mut c_void {
    refuse(ERROR_INVALID_PARAMETER);
    core::ptr::null_mut()
}

#[unsafe(no_mangle)]
pub extern "system" fn CryptCATAdminReleaseCatalogContext(
    _context: *mut c_void, _catalogue: *mut c_void, _flags: u32,
) -> i32 {
    refuse(ERROR_INVALID_PARAMETER)
}

#[unsafe(no_mangle)]
pub extern "system" fn CryptCATCatalogInfoFromContext(
    _catalogue: *mut c_void, _info: *mut c_void, _flags: u32,
) -> i32 {
    refuse(ERROR_INVALID_PARAMETER)
}
