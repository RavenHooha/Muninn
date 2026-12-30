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
//! - `AcquireCredentialsHandleW` fails with SEC_E_SECPKG_NOT_FOUND too:
//!   there is no package to have credentials for. So no handle is ever
//!   given out, and a call that needs one - `InitializeSecurityContextW`,
//!   `QueryContextAttributesW`, `FreeCredentialsHandle` - says
//!   SEC_E_INVALID_HANDLE. `DeleteSecurityContext` does so only for no
//!   handle and for the one that means none (both words all ones), as on
//!   Windows: a program lets go of a context it has zeroed and never made.
//! - Every other function - signing, encrypting, impersonating - returns
//!   SEC_E_UNSUPPORTED_FUNCTION. With no package there is nothing to do
//!   any of it.
//!
//! Chromium imports seven of these by name, for a proxy's or a server's
//! NTLM and Negotiate logins; it asks for the package first, and does
//! without when there is none.
//!
//! The table is SecurityFunctionTableW from Microsoft's sspi.h, version 4
//! (SECURITY_SUPPORT_PROVIDER_INTERFACE_VERSION_4): the version number,
//! then 29 pointers in the header's order, the reserved ones NULL.

#![no_std]
#![allow(non_snake_case)]

use core::ffi::c_void;

const SEC_E_OK: i32 = 0;
const SEC_E_INVALID_HANDLE: i32 = 0x8009_0301u32 as i32;
const SEC_E_UNSUPPORTED_FUNCTION: i32 = 0x8009_0302u32 as i32;
const SEC_E_SECPKG_NOT_FOUND: i32 = 0x8009_0305u32 as i32;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn SetLastError(code: u32);
    fn GetComputerNameW(name: *mut u16, room: *mut u32) -> i32;
}

// ---- who the user is -----------------------------------------------------------

/// The user's name in one of a dozen forms. Most are names in a domain's
/// directory, and a machine in none has only the first here: the form
/// older Windows knew an account by, `MACHINE\user`
/// (NameSamCompatible). The rest are ERROR_NONE_MAPPED, as Windows says
/// of them on a machine that stands alone. The one user is `muninn`,
/// with no fuller name kept of them to display.
///
/// The size is in characters: given, the room there is with the end;
/// back, the length without it - or with too little room, what would do,
/// with it.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn GetUserNameExW(format: u32, name: *mut u16, size: *mut u32) -> u8 {
    const SAM_COMPATIBLE: u32 = 2;
    const ERROR_MORE_DATA: u32 = 234;
    const ERROR_NONE_MAPPED: u32 = 1332;
    const ERROR_INVALID_PARAMETER: u32 = 87;
    const USER: &[u8] = b"\\muninn";
    unsafe {
        if size.is_null() {
            SetLastError(ERROR_INVALID_PARAMETER);
            return 0;
        }
        if format != SAM_COMPATIBLE {
            SetLastError(ERROR_NONE_MAPPED);
            return 0;
        }
        let mut whole = [0u16; 64];
        let mut machine = 40;
        if GetComputerNameW(whole.as_mut_ptr(), &mut machine) == 0 {
            machine = 0;
        }
        let mut n = machine as usize;
        for &b in USER {
            whole[n] = b as u16;
            n += 1;
        }
        let room = size.read_unaligned() as usize;
        if name.is_null() || room < n + 1 {
            size.write_unaligned(n as u32 + 1);
            SetLastError(ERROR_MORE_DATA);
            return 0;
        }
        // Volatile: this library brings no `memcpy` for a copy to become.
        for i in 0..=n {
            name.add(i).write_volatile(whole[i]);
        }
        size.write_unaligned(n as u32);
    }
    1
}

// ---- the authority that logs users in --------------------------------------------
//
// On Windows a program reaches it over a port, to log a user in or ask a
// package about one. Nothing here logs anybody in - there is one user,
// who is there from the start - so there is no such authority to reach,
// and each call says what Windows' says when it cannot be reached or was
// never reached.

const STATUS_INVALID_HANDLE: i32 = 0xC000_0008u32 as i32;
const STATUS_PORT_CONNECTION_REFUSED: i32 = 0xC000_0041u32 as i32;
const STATUS_MEMORY_NOT_ALLOCATED: i32 = 0xC000_00A0u32 as i32;

#[unsafe(no_mangle)]
pub unsafe extern "system" fn LsaConnectUntrusted(handle: *mut *mut c_void) -> i32 {
    if !handle.is_null() {
        unsafe { handle.write_unaligned(core::ptr::null_mut()) };
    }
    STATUS_PORT_CONNECTION_REFUSED
}

/// No connection was ever made, so none given here is one.
#[unsafe(no_mangle)]
pub extern "system" fn LsaDeregisterLogonProcess(_handle: *mut c_void) -> i32 {
    STATUS_INVALID_HANDLE
}

#[allow(clippy::too_many_arguments)]
#[unsafe(no_mangle)]
pub extern "system" fn LsaLogonUser(
    _handle: *mut c_void, _origin: *const c_void, _kind: u32, _package: u32, _information: *const c_void, _length: u32,
    _groups: *const c_void, _source: *const c_void, _profile: *mut *mut c_void, _profile_length: *mut u32,
    _logon: *mut c_void, _token: *mut *mut c_void, _quotas: *mut c_void, _detail: *mut i32,
) -> i32 {
    STATUS_INVALID_HANDLE
}

/// Frees what the authority gave back, and it gave nothing. Windows'
/// answer for a buffer that is not its own.
#[unsafe(no_mangle)]
pub extern "system" fn LsaFreeReturnBuffer(_buffer: *mut c_void) -> i32 {
    STATUS_MEMORY_NOT_ALLOCATED
}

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

#[unsafe(no_mangle)]
pub extern "system" fn QuerySecurityPackageInfoW(_name: *const u16, info: *mut *mut c_void) -> i32 {
    if !info.is_null() {
        unsafe { info.write_unaligned(core::ptr::null_mut()) };
    }
    SEC_E_SECPKG_NOT_FOUND
}

#[unsafe(no_mangle)]
pub extern "system" fn FreeContextBuffer(_buffer: *mut c_void) -> i32 {
    SEC_E_OK
}

/// The credentials and the time they last are written only when there are
/// any.
#[unsafe(no_mangle)]
pub extern "system" fn AcquireCredentialsHandleW(
    _principal: *const u16, _package: *const u16, _use: u32, _logon: *const c_void, _data: *const c_void,
    _get_key: *const c_void, _get_key_argument: *const c_void, _credentials: *mut Handle, _expiry: *mut i64,
) -> i32 {
    SEC_E_SECPKG_NOT_FOUND
}

/// SecHandle, which is a credentials' or a context's.
#[repr(C)]
#[derive(Clone, Copy, PartialEq)]
pub struct Handle {
    lower: usize,
    upper: usize,
}

#[unsafe(no_mangle)]
pub extern "system" fn FreeCredentialsHandle(_credentials: *const Handle) -> i32 {
    SEC_E_INVALID_HANDLE
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn DeleteSecurityContext(context: *const Handle) -> i32 {
    const NONE: Handle = Handle { lower: usize::MAX, upper: usize::MAX };
    if context.is_null() || unsafe { context.read_unaligned() } == NONE { SEC_E_INVALID_HANDLE } else { SEC_E_OK }
}

#[unsafe(no_mangle)]
pub extern "system" fn InitializeSecurityContextW(
    _credentials: *const Handle, _context: *const Handle, _target: *const u16, _asked: u32, _reserved: u32,
    _representation: u32, _input: *const c_void, _reserved_too: u32, _new_context: *mut Handle,
    _output: *mut c_void, _attributes: *mut u32, _expiry: *mut i64,
) -> i32 {
    SEC_E_INVALID_HANDLE
}

#[unsafe(no_mangle)]
pub extern "system" fn QueryContextAttributesW(_context: *const Handle, _attribute: u32, _buffer: *mut c_void) -> i32 {
    SEC_E_INVALID_HANDLE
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
        AcquireCredentialsHandleW as *const c_void,
        FreeCredentialsHandle as *const c_void,
        NONE,                                // Reserved2
        InitializeSecurityContextW as *const c_void,
        U,                                   // AcceptSecurityContext
        U,                                   // CompleteAuthToken
        DeleteSecurityContext as *const c_void,
        U,                                   // ApplyControlToken
        QueryContextAttributesW as *const c_void,
        U,                                   // ImpersonateSecurityContext
        U,                                   // RevertSecurityContext
        U,                                   // MakeSignature
        U,                                   // VerifySignature
        FreeContextBuffer as *const c_void,
        QuerySecurityPackageInfoW as *const c_void,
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
    // An illegal instruction, which the kernel reports with the name of
    // this library and the address, and which ends the program. Spinning
    // here left it running with nothing said.
    unsafe { core::arch::asm!("ud2", options(noreturn)) }
}
