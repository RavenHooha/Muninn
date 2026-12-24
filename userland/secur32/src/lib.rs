//! `secur32.dll`: SSPI, Windows' interface to its security packages
//! (Kerberos, NTLM, Negotiate, Schannel), on a system that has none.
//!
//! Unity imports one function, `InitSecurityInterfaceW` (read off
//! UnityPlayer.dll's import table). It comes from libcurl, which is built
//! with SSPI support: curl calls it once, at global initialisation, to
//! get the table of SSPI functions, and uses the table later only if a
//! server asks for NTLM or Negotiate authentication or if Schannel is
//! the TLS backend. Unity's TLS is its own UnityTLS (mbedTLS), so
//! Schannel is never used.
//!
//! Returning NULL is something Windows may do, but curl's global
//! initialisation treats it as fatal - and every web request Unity
//! makes goes through curl. So this returns a real table whose
//! functions report, truthfully, that there are no security packages:
//!
//! - `EnumerateSecurityPackagesW` succeeds with zero packages and a NULL
//!   list.
//! - `QuerySecurityPackageInfoW` fails with SEC_E_SECPKG_NOT_FOUND for
//!   any name, with its out-pointer cleared. This is the call curl makes
//!   before choosing NTLM or Negotiate, so it falls back to the methods
//!   it implements itself.
//! - `FreeContextBuffer` succeeds; it can only be handed NULL, since no
//!   buffer is ever returned.
//! - Every other function - acquiring credentials, making a security
//!   context, signing, encrypting - returns SEC_E_UNSUPPORTED_FUNCTION.
//!   With no package there is nothing to do any of it.
//!
//! The table is SecurityFunctionTableW from Microsoft's sspi.h, version 4
//! (SECURITY_SUPPORT_PROVIDER_INTERFACE_VERSION_4): the version number,
//! then 29 pointers in the header's order, the reserved ones NULL.

#![no_std]
#![allow(non_snake_case)]

use core::ffi::c_void;

const SEC_E_OK: i32 = 0;
const SEC_E_UNSUPPORTED_FUNCTION: i32 = 0x8009_0302u32 as i32;
const SEC_E_SECPKG_NOT_FOUND: i32 = 0x8009_0305u32 as i32;

#[unsafe(no_mangle)]
pub extern "system" fn DllMain(_module: *mut c_void, _reason: u32, _reserved: *mut c_void) -> i32 {
    1
}

extern "system" fn enumerate_packages(count: *mut u32, list: *mut *mut c_void) -> i32 {
    unsafe {
        if !count.is_null() {
            count.write_unaligned(0);
        }
        if !list.is_null() {
            list.write_unaligned(core::ptr::null_mut());
        }
    }
    SEC_E_OK
}

extern "system" fn query_package_info(_name: *const u16, info: *mut *mut c_void) -> i32 {
    if !info.is_null() {
        unsafe { info.write_unaligned(core::ptr::null_mut()) };
    }
    SEC_E_SECPKG_NOT_FOUND
}

extern "system" fn free_context_buffer(_buffer: *mut c_void) -> i32 {
    SEC_E_OK
}

/// Every other entry. They take different arguments, and on x64 the
/// caller sets them up and clears them, so one function that reads none
/// of them answers for all.
extern "system" fn unsupported() -> i32 {
    SEC_E_UNSUPPORTED_FUNCTION
}

#[repr(C)]
pub struct FunctionTable {
    version: u32,
    entries: [*const c_void; 29],
}

// Pointers to functions in this library, never written: safe to share.
unsafe impl Sync for FunctionTable {}

const U: *const c_void = unsupported as *const c_void;
const NONE: *const c_void = core::ptr::null();

static TABLE: FunctionTable = FunctionTable {
    version: 4,
    entries: [
        enumerate_packages as *const c_void, // EnumerateSecurityPackagesW
        U,                                   // QueryCredentialsAttributesW
        U,                                   // AcquireCredentialsHandleW
        U,                                   // FreeCredentialsHandle
        NONE,                                // Reserved2
        U,                                   // InitializeSecurityContextW
        U,                                   // AcceptSecurityContext
        U,                                   // CompleteAuthToken
        U,                                   // DeleteSecurityContext
        U,                                   // ApplyControlToken
        U,                                   // QueryContextAttributesW
        U,                                   // ImpersonateSecurityContext
        U,                                   // RevertSecurityContext
        U,                                   // MakeSignature
        U,                                   // VerifySignature
        free_context_buffer as *const c_void, // FreeContextBuffer
        query_package_info as *const c_void, // QuerySecurityPackageInfoW
        NONE,                                // Reserved3
        NONE,                                // Reserved4
        U,                                   // ExportSecurityContext
        U,                                   // ImportSecurityContextW
        U,                                   // AddCredentialsW
        NONE,                                // Reserved8
        U,                                   // QuerySecurityContextToken
        U,                                   // EncryptMessage
        U,                                   // DecryptMessage
        U,                                   // SetContextAttributesW
        U,                                   // SetCredentialsAttributesW
        U,                                   // ChangeAccountPasswordW
    ],
};

#[unsafe(no_mangle)]
pub extern "system" fn InitSecurityInterfaceW() -> *const FunctionTable {
    &TABLE
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {
        core::hint::spin_loop();
    }
}
