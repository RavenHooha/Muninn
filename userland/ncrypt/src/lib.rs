//! `ncrypt.dll`: CNG's stored keys, on a system that stores none.
//!
//! A key storage provider keeps private keys where a program cannot read
//! them out - in a service's own process, or in a TPM. Muninn has neither,
//! and a provider that kept keys in a plain file would be claiming what it
//! does not do. So there is no provider: `NCryptOpenStorageProvider` fails
//! for every name with what Windows gives for one it does not have, and
//! since every other call needs a handle that only it can give, each says
//! the handle is not one. Chromium then does without: no client
//! certificates from the system's store, no unexportable keys.

#![no_std]
#![allow(non_snake_case)]

#[path = "../../common/bare.rs"]
mod bare;

use core::ffi::c_void;

type Handle = usize;

const NTE_INVALID_HANDLE: u32 = 0x8009_0026;
const NTE_INVALID_PARAMETER: u32 = 0x8009_0027;
/// What Windows 11 returns for the name of a provider that is not there:
/// not one of the NTE_ errors, but the status it got from looking.
const STATUS_NOT_FOUND: u32 = 0xC000_0225;

#[unsafe(no_mangle)]
pub unsafe extern "system" fn NCryptOpenStorageProvider(out: *mut Handle, _name: *const u16, _flags: u32) -> u32 {
    if out.is_null() {
        return NTE_INVALID_PARAMETER;
    }
    unsafe { out.write_unaligned(0) };
    STATUS_NOT_FOUND
}

#[unsafe(no_mangle)]
pub extern "system" fn NCryptFreeObject(_object: Handle) -> u32 {
    NTE_INVALID_HANDLE
}

#[unsafe(no_mangle)]
pub extern "system" fn NCryptIsAlgSupported(_provider: Handle, _algorithm: *const u16, _flags: u32) -> u32 {
    NTE_INVALID_HANDLE
}

#[unsafe(no_mangle)]
pub extern "system" fn NCryptOpenKey(
    _provider: Handle, _key: *mut Handle, _name: *const u16, _spec: u32, _flags: u32,
) -> u32 {
    NTE_INVALID_HANDLE
}

#[unsafe(no_mangle)]
pub extern "system" fn NCryptCreatePersistedKey(
    _provider: Handle, _key: *mut Handle, _algorithm: *const u16, _name: *const u16, _spec: u32, _flags: u32,
) -> u32 {
    NTE_INVALID_HANDLE
}

#[unsafe(no_mangle)]
pub extern "system" fn NCryptFinalizeKey(_key: Handle, _flags: u32) -> u32 {
    NTE_INVALID_HANDLE
}

#[unsafe(no_mangle)]
pub extern "system" fn NCryptImportKey(
    _provider: Handle, _import_key: Handle, _kind: *const u16, _parameters: *const c_void, _key: *mut Handle,
    _data: *const u8, _size: u32, _flags: u32,
) -> u32 {
    NTE_INVALID_HANDLE
}

#[unsafe(no_mangle)]
pub extern "system" fn NCryptExportKey(
    _key: Handle, _export_key: Handle, _kind: *const u16, _parameters: *const c_void, _out: *mut u8, _room: u32,
    _size: *mut u32, _flags: u32,
) -> u32 {
    NTE_INVALID_HANDLE
}

#[unsafe(no_mangle)]
pub extern "system" fn NCryptGetProperty(
    _object: Handle, _name: *const u16, _out: *mut u8, _room: u32, _size: *mut u32, _flags: u32,
) -> u32 {
    NTE_INVALID_HANDLE
}

#[unsafe(no_mangle)]
pub extern "system" fn NCryptSetProperty(
    _object: Handle, _name: *const u16, _data: *const u8, _size: u32, _flags: u32,
) -> u32 {
    NTE_INVALID_HANDLE
}

#[unsafe(no_mangle)]
pub extern "system" fn NCryptSignHash(
    _key: Handle, _padding: *const c_void, _hash: *const u8, _hash_size: u32, _out: *mut u8, _room: u32,
    _size: *mut u32, _flags: u32,
) -> u32 {
    NTE_INVALID_HANDLE
}

#[unsafe(no_mangle)]
pub extern "system" fn NCryptCreateClaim(
    _subject: Handle, _authority: Handle, _kind: u32, _parameters: *const c_void, _out: *mut u8, _room: u32,
    _size: *mut u32, _flags: u32,
) -> u32 {
    NTE_INVALID_HANDLE
}
