//! Access tokens: who a process is, and what it is allowed. There are
//! none.
//!
//! A program cannot be told who it is running as, because it is not
//! running as anyone, and cannot be given fewer rights, because nothing
//! would withhold them. So no token handle is ever made, and:
//!
//! - Asking for this process's token fails with ERROR_NOT_SUPPORTED, and
//!   so does everything asked of it through the names a process has for
//!   its own token without opening it (`GetCurrentProcessToken`, -4, and
//!   `GetCurrentThreadEffectiveToken`, -6).
//! - Any other handle passed as a token is not one: ERROR_INVALID_HANDLE.
//! - No thread is ever acting as somebody else, which Windows has an
//!   answer for: `OpenThreadToken` fails with ERROR_NO_TOKEN,
//!   `RevertToSelf` succeeds with nothing to undo, and so does
//!   `SetThreadToken` asked to take a thread's token away.
//!
//! `CreateRestrictedToken` and `CreateProcessAsUserW` are how a sandbox
//! is built on Windows. Neither pretends: the first never makes a token,
//! and the second never starts a program with one. Chromium runs here
//! with `--no-sandbox` or not at all, and that is the truth about it.

use super::*;
use core::ffi::c_void;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetProcessId(process: *mut c_void) -> u32;
    fn GetThreadId(thread: *mut c_void) -> u32;
    fn CreateProcessW(
        name: *const u16, line: *mut u16, process: *const c_void, thread: *const c_void, inherit: i32,
        flags: u32, environment: *const c_void, directory: *const u16, startup: *const c_void, info: *mut c_void,
    ) -> i32;
}

/// What is wrong with a token handle: something always is.
fn wrong_with(token: *mut c_void) -> u32 {
    match token as isize {
        -4 | -6 => ERROR_NOT_SUPPORTED,
        -5 => ERROR_NO_TOKEN,
        _ => ERROR_INVALID_HANDLE,
    }
}

/// Whether this is a thread: the current one's own name for itself, or a
/// handle.
fn is_thread(thread: *mut c_void) -> bool {
    thread as isize == -2 || !thread.is_null() && thread as isize != -1 && unsafe { GetThreadId(thread) } != 0
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn OpenProcessToken(process: *mut c_void, _access: u32, token: *mut *mut c_void) -> i32 {
    if token.is_null() {
        return no(ERROR_NOACCESS);
    }
    let there = process as isize == -1 || !process.is_null() && unsafe { GetProcessId(process) } != 0;
    no(if there { ERROR_NOT_SUPPORTED } else { ERROR_INVALID_HANDLE })
}

/// The token a thread is acting with, if it is acting as anybody but the
/// process.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn OpenThreadToken(
    thread: *mut c_void, _access: u32, _as_self: i32, token: *mut *mut c_void,
) -> i32 {
    if token.is_null() {
        return no(ERROR_NOACCESS);
    }
    no(if is_thread(thread) { ERROR_NO_TOKEN } else { ERROR_INVALID_HANDLE })
}

/// True: whatever the thread was acting as, which was nobody, it is not
/// any more.
#[unsafe(no_mangle)]
pub extern "win64" fn RevertToSelf() -> i32 {
    1
}

/// Gives a thread a token to act with, or takes the one it has with a
/// null token. There is never one to take, and never one to give.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SetThreadToken(thread: *const *mut c_void, token: *mut c_void) -> i32 {
    if !thread.is_null() && !is_thread(unsafe { thread.read_unaligned() }) {
        return no(ERROR_INVALID_HANDLE);
    }
    if token.is_null() { 1 } else { no(wrong_with(token)) }
}

/// Would make a thread nobody, with nobody's rights. It would keep all of
/// its own, so it is refused.
#[unsafe(no_mangle)]
pub extern "win64" fn ImpersonateAnonymousToken(thread: *mut c_void) -> i32 {
    no(if is_thread(thread) { ERROR_NOT_SUPPORTED } else { ERROR_INVALID_HANDLE })
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetTokenInformation(
    token: *mut c_void, class: u32, _info: *mut c_void, _length: u32, needed: *mut u32,
) -> i32 {
    if needed.is_null() {
        return no(ERROR_NOACCESS);
    }
    // TOKEN_INFORMATION_CLASS starts at one and has fewer than a hundred.
    no(if (1..100).contains(&class) { wrong_with(token) } else { ERROR_INVALID_PARAMETER })
}

#[unsafe(no_mangle)]
pub extern "win64" fn SetTokenInformation(token: *mut c_void, _class: u32, info: *mut c_void, _length: u32) -> i32 {
    no(if info.is_null() { ERROR_INVALID_PARAMETER } else { wrong_with(token) })
}

#[unsafe(no_mangle)]
pub extern "win64" fn DuplicateToken(token: *mut c_void, level: u32, new: *mut *mut c_void) -> i32 {
    const TOKEN_IMPERSONATION: u32 = 2;
    DuplicateTokenEx(token, 0, core::ptr::null(), level, TOKEN_IMPERSONATION, new)
}

#[unsafe(no_mangle)]
pub extern "win64" fn DuplicateTokenEx(
    token: *mut c_void, _access: u32, _security: *const c_void, level: u32, kind: u32, new: *mut *mut c_void,
) -> i32 {
    no(if !(1..=2).contains(&kind) {
        ERROR_INVALID_PARAMETER
    } else if level > 3 {
        ERROR_BAD_IMPERSONATION_LEVEL
    } else if new.is_null() {
        ERROR_NOACCESS
    } else {
        wrong_with(token)
    })
}

/// Would give back a token with groups that only deny, fewer privileges,
/// or a second list of SIDs every access has to pass. There is no such
/// token, and no access that would be checked against one.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub extern "win64" fn CreateRestrictedToken(
    token: *mut c_void, _flags: u32, disable_count: u32, disable: *const c_void, delete_count: u32,
    delete: *const c_void, restrict_count: u32, restrict: *const c_void, new: *mut *mut c_void,
) -> i32 {
    let lists = [(disable_count, disable), (delete_count, delete), (restrict_count, restrict)];
    if new.is_null() || lists.iter().any(|(n, list)| *n != 0 && list.is_null()) {
        return no(ERROR_INVALID_PARAMETER);
    }
    no(wrong_with(token))
}

#[unsafe(no_mangle)]
pub extern "win64" fn AdjustTokenPrivileges(
    token: *mut c_void, disable_all: i32, new: *const c_void, _length: u32, _old: *mut c_void, _needed: *mut u32,
) -> i32 {
    no(if disable_all == 0 && new.is_null() { ERROR_INVALID_PARAMETER } else { wrong_with(token) })
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CheckTokenMembership(token: *mut c_void, sid: *const u8, member: *mut i32) -> i32 {
    if member.is_null() || unsafe { sid::at(sid) }.is_none() {
        return no(ERROR_INVALID_PARAMETER);
    }
    // No token stands for the one this thread has.
    no(if token.is_null() { ERROR_NOT_SUPPORTED } else { wrong_with(token) })
}

#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub extern "win64" fn AccessCheck(
    _descriptor: *mut c_void, token: *mut c_void, _desired: u32, _mapping: *mut c_void,
    _set: *mut c_void, _set_size: *mut u32, _granted: *mut u32, _status: *mut i32,
) -> i32 {
    no(wrong_with(token))
}

/// Starts a program as the token's user. With no token that is this one,
/// and `CreateProcessW`, as on Windows; with one, it is refused before
/// anything runs - a program meant to have fewer rights than its parent
/// must not start with all of them.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn CreateProcessAsUserW(
    token: *mut c_void, name: *const u16, line: *mut u16, process: *const c_void, thread: *const c_void,
    inherit: i32, flags: u32, environment: *const c_void, directory: *const u16, startup: *const c_void,
    info: *mut c_void,
) -> i32 {
    if !token.is_null() {
        return no(wrong_with(token));
    }
    unsafe { CreateProcessW(name, line, process, thread, inherit, flags, environment, directory, startup, info) }
}

/// The same by another call, which always names a token.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub extern "win64" fn CreateProcessWithTokenW(
    token: *mut c_void, _logon: u32, _name: *const u16, _line: *mut u16, _flags: u32, _environment: *const c_void,
    _directory: *const u16, _startup: *const c_void, _info: *mut c_void,
) -> i32 {
    no(wrong_with(token))
}

/// Logs a user in by name and password, for a token. Nothing here
/// checks a password - there is one user, there from the start - so
/// there is nobody to ask: ERROR_NO_LOGON_SERVERS, and no token.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn LogonUserW(
    _user: *const u16, _domain: *const u16, _password: *const u16, _kind: u32, _provider: u32, token: *mut *mut c_void,
) -> i32 {
    const ERROR_NO_LOGON_SERVERS: u32 = 1311;
    if !token.is_null() {
        unsafe { token.write_unaligned(core::ptr::null_mut()) };
    }
    no(ERROR_NO_LOGON_SERVERS)
}

// ---- privileges by name ------------------------------------------------------

/// A privilege's number is its place here, from 2. The names and the
/// numbers are the same on every Windows; holding one is another matter,
/// and `AdjustTokenPrivileges` never gives any.
const PRIVILEGES: &[&str] = &[
    "SeCreateTokenPrivilege", "SeAssignPrimaryTokenPrivilege", "SeLockMemoryPrivilege", "SeIncreaseQuotaPrivilege",
    "SeMachineAccountPrivilege", "SeTcbPrivilege", "SeSecurityPrivilege", "SeTakeOwnershipPrivilege",
    "SeLoadDriverPrivilege", "SeSystemProfilePrivilege", "SeSystemtimePrivilege", "SeProfileSingleProcessPrivilege",
    "SeIncreaseBasePriorityPrivilege", "SeCreatePagefilePrivilege", "SeCreatePermanentPrivilege", "SeBackupPrivilege",
    "SeRestorePrivilege", "SeShutdownPrivilege", "SeDebugPrivilege", "SeAuditPrivilege", "SeSystemEnvironmentPrivilege",
    "SeChangeNotifyPrivilege", "SeRemoteShutdownPrivilege", "SeUndockPrivilege", "SeSyncAgentPrivilege",
    "SeEnableDelegationPrivilege", "SeManageVolumePrivilege", "SeImpersonatePrivilege", "SeCreateGlobalPrivilege",
    "SeTrustedCredManAccessPrivilege", "SeRelabelPrivilege", "SeIncreaseWorkingSetPrivilege", "SeTimeZonePrivilege",
    "SeCreateSymbolicLinkPrivilege", "SeDelegateSessionUserImpersonatePrivilege",
];

/// `system` is another machine's name, which cannot be asked.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn LookupPrivilegeValueW(system: *const u16, name: *const u16, luid: *mut [u32; 2]) -> i32 {
    const RPC_S_SERVER_UNAVAILABLE: u32 = 1722;
    if luid.is_null() {
        return no(ERROR_INVALID_PARAMETER);
    }
    if !system.is_null() && unsafe { system.read_unaligned() } != 0 {
        return no(RPC_S_SERVER_UNAVAILABLE);
    }
    let place = if name.is_null() { None } else {
        let name = unsafe { wide(name) };
        PRIVILEGES.iter().position(|p| is(name, p))
    };
    let Some(place) = place else {
        unsafe { luid.write_unaligned([0, 0]) };
        return no(ERROR_NO_SUCH_PRIVILEGE);
    };
    unsafe { luid.write_unaligned([place as u32 + 2, 0]) };
    1
}
