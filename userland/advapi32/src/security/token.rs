//! Access tokens: who a process is, and what it is allowed.
//!
//! There is one user, and nothing is kept from them. A token says so:
//! it is the kernel's object (`handles::Object::Token`), which a program
//! opens, holds, passes on and closes like any other, and what it
//! answers is the same for every process - the user `MUNINN\\muninn`,
//! the groups such a user is in on a Windows with no account control
//! (Administrators among them, at high integrity, elevated with no
//! other token to be linked to), no privileges, no restrictions, no app
//! container. The layouts and the answers to too little room are
//! Windows 11's, asked for every class.
//!
//! What a token cannot do is be made less. A program cannot be given
//! fewer rights than it has, because nothing would withhold them:
//!
//! - `CreateRestrictedToken` and `CreateProcessAsUserW` with a token
//!   are how a sandbox is built on Windows, and both are refused,
//!   ERROR_NOT_SUPPORTED. Neither pretends. Chromium runs here with
//!   `--no-sandbox` or not at all, and that is the truth about it.
//! - No thread is ever acting as somebody else: `OpenThreadToken` fails
//!   with ERROR_NO_TOKEN, `RevertToSelf` succeeds with nothing to undo,
//!   and a token is not given to a thread to act with.
//! - No privilege is held or can be enabled, and nothing about a token
//!   can be set.

use super::*;
use alloc::vec::Vec;
use core::ffi::c_void;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetCurrentProcess() -> *mut c_void;
    fn DuplicateHandle(
        from: *mut c_void, handle: *mut c_void, to: *mut c_void, new: *mut *mut c_void, access: u32, inherit: i32,
        options: u32,
    ) -> i32;
    fn GetThreadId(thread: *mut c_void) -> u32;
    fn CreateProcessW(
        name: *const u16, line: *mut u16, process: *const c_void, thread: *const c_void, inherit: i32,
        flags: u32, environment: *const c_void, directory: *const u16, startup: *const c_void, info: *mut c_void,
    ) -> i32;
}

const SYS_HANDLE: u64 = 112;
const SYS_PROCESS: u64 = 113;
const FAILED: u64 = 0xFFFF_FFFF_0000_0000;
/// The kernel's number for a token among the kinds of handle.
const KIND_TOKEN: u64 = 10;

const TOKEN_DUPLICATE: u32 = 0x2;
const TOKEN_QUERY: u32 = 0x8;
const TOKEN_QUERY_SOURCE: u32 = 0x10;
const TOKEN_ADJUST_PRIVILEGES: u32 = 0x20;

const ERROR_ACCESS_DENIED: u32 = 5;
const ERROR_BAD_LENGTH: u32 = 24;
const ERROR_NOT_FOUND: u32 = 1168;
const ERROR_NOT_ALL_ASSIGNED: u32 = 1300;
const ERROR_NO_IMPERSONATION_TOKEN: u32 = 1309;
const ERROR_NO_SUCH_LOGON_SESSION: u32 = 1312;
const ERROR_PRIVILEGE_NOT_HELD: u32 = 1314;

#[inline(always)]
unsafe fn call_four(n: u64, a: u64, b: u64, c: u64, d: u64) -> u64 {
    let out: u64;
    unsafe {
        core::arch::asm!(
            "syscall",
            inlateout("rax") n => out,
            in("rdi") a,
            in("rsi") b,
            in("rdx") c,
            in("r10") d,
            lateout("rcx") _,
            lateout("r11") _,
            options(nostack),
        );
    }
    out
}

/// What a token handle allows; the error for what is not one. The names
/// a process has for its own token without opening it (-4, and -6 for
/// the one its thread acts with, which is the same) allow asking; the
/// name for a thread's own token (-5) is of a token there never is.
fn allowed(token: *mut c_void) -> Result<u32, u32> {
    match token as isize {
        -4 | -6 => Ok(TOKEN_QUERY | TOKEN_QUERY_SOURCE),
        -5 => Err(ERROR_NO_TOKEN),
        _ => {
            let about = unsafe { call_four(SYS_HANDLE, 4, token as u64, 0, 0) };
            if about & FAILED == FAILED || about & 0xFF != KIND_TOKEN {
                return Err(ERROR_INVALID_HANDLE);
            }
            Ok((about >> 32) as u32)
        }
    }
}

/// Why a call that would make a token less, or act with one, does not:
/// what is no token is no token, and with one it is not done here.
fn wrong_with(token: *mut c_void) -> u32 {
    match allowed(token) {
        Ok(_) => ERROR_NOT_SUPPORTED,
        Err(code) => code,
    }
}

// ---- what a token says --------------------------------------------------------

/// The groups, as SDDL writes each, and its attributes: the integrity
/// level first, as Windows lists it (SE_GROUP_INTEGRITY and its
/// ENABLED), then groups that are mandatory, on by default and on -
/// Administrators the owner of what the user makes besides.
const GROUPS: &[(&str, u32)] = &[
    ("S-1-16-12288", 0x60), ("WD", 0x7), ("BA", 0xF), ("BU", 0x7), ("IU", 0x7), ("S-1-2-0", 0x7), ("AU", 0x7),
];

fn group_sids() -> Vec<(Vec<u8>, u32)> {
    GROUPS.iter().filter_map(|(text, attributes)| {
        let wide: Vec<u16> = text.encode_utf16().collect();
        sid::parse(&wide).ok().map(|s| (s, *attributes))
    }).collect()
}

/// SID_AND_ATTRIBUTES for each, one after another, and then the SIDs
/// they point at: as bytes that begin `before` bytes into a block at
/// `base`.
fn listed(sids: &[(Vec<u8>, u32)], base: usize, before: usize) -> Vec<u8> {
    let mut out = alloc::vec![0u8; 16 * sids.len()];
    for (i, (sid, attributes)) in sids.iter().enumerate() {
        let at = (base + before + out.len()) as u64;
        out[16 * i..16 * i + 8].copy_from_slice(&at.to_le_bytes());
        out[16 * i + 8..16 * i + 12].copy_from_slice(&attributes.to_le_bytes());
        out.extend_from_slice(sid);
    }
    out
}

fn word(v: u32) -> Vec<u8> {
    v.to_le_bytes().to_vec()
}

/// What the token says for a class, laid out for a block at `base`; or
/// the error.
fn said(class: u32, allows: u32, base: usize) -> Result<Vec<u8>, u32> {
    let user = sid::user();
    let one = |sid: &[u8], attributes: u32, pointer_only: bool| {
        let header = if pointer_only { 8 } else { 16 };
        let mut out = alloc::vec![0u8; header];
        out[..8].copy_from_slice(&((base + header) as u64).to_le_bytes());
        if !pointer_only {
            out[8..12].copy_from_slice(&attributes.to_le_bytes());
        }
        out.extend_from_slice(sid);
        out
    };
    let groups = group_sids();
    Ok(match class {
        // TokenUser; TokenOwner and TokenPrimaryGroup, which are the user.
        1 => one(&user, 0, false),
        4 | 5 => one(&user, 0, true),
        // TokenGroups: how many, and the list.
        2 => {
            let mut out = alloc::vec![0u8; 8];
            out[..4].copy_from_slice(&(groups.len() as u32).to_le_bytes());
            out.extend(listed(&groups, base, 8));
            out
        }
        // TokenPrivileges: none. TokenRestrictedSids, TokenCapabilities:
        // none, with no list.
        3 => word(0),
        11 | 30 => alloc::vec![0; 8],
        // TokenDefaultDacl: none, which protects what the user makes not
        // at all - as everything here is.
        6 => alloc::vec![0; 8],
        // TokenSource: who made it, and a number of theirs.
        7 if allows & TOKEN_QUERY_SOURCE == 0 => return Err(ERROR_ACCESS_DENIED),
        7 => {
            let mut out = b"Muninn\0\0".to_vec();
            out.extend_from_slice(&[0; 8]);
            out
        }
        // TokenType: a primary one, which has no level of impersonation
        // to ask after.
        8 => word(1),
        // TokenStatistics: its number and its logon's, never to expire,
        // primary, and how many groups and privileges.
        10 => {
            let mut out = alloc::vec![0u8; 56];
            out[0..4].copy_from_slice(&0x3E7u32.to_le_bytes());
            out[8..12].copy_from_slice(&0x3E7u32.to_le_bytes());
            out[16..24].copy_from_slice(&i64::MAX.to_le_bytes());
            out[24..28].copy_from_slice(&1u32.to_le_bytes());
            out[40..44].copy_from_slice(&(groups.len() as u32).to_le_bytes());
            out
        }
        // TokenSessionId: the one session.
        12 => word(1),
        // TokenGroupsAndPrivileges: the user and the groups in one list,
        // no restricting list, no privileges, and the logon's number.
        13 => {
            let mut all = alloc::vec![(user.clone(), 0u32)];
            all.extend(groups.iter().cloned());
            let list = listed(&all, base, 56);
            let mut out = alloc::vec![0u8; 56];
            out[0..4].copy_from_slice(&(all.len() as u32).to_le_bytes());
            out[4..8].copy_from_slice(&(list.len() as u32).to_le_bytes());
            out[8..16].copy_from_slice(&((base + 56) as u64).to_le_bytes());
            out[48..52].copy_from_slice(&0x3E7u32.to_le_bytes());
            out.extend(list);
            out
        }
        // TokenSandBoxInert, TokenVirtualizationAllowed and -Enabled,
        // TokenUIAccess, TokenMandatoryPolicy (none is enforced),
        // TokenIsAppContainer, TokenAppContainerNumber, TokenIsRestricted,
        // TokenPrivateNameSpace, TokenIsSandboxed, TokenIsAppSilo: no.
        15 | 23 | 24 | 26 | 27 | 29 | 32 | 40 | 42 | 47 | 48 => word(0),
        // TokenAuditPolicy is for those with the privilege to see it.
        16 => return Err(ERROR_PRIVILEGE_NOT_HELD),
        // TokenOrigin: the logon it came from.
        17 => {
            let mut out = alloc::vec![0u8; 8];
            out[..4].copy_from_slice(&0x3E7u32.to_le_bytes());
            out
        }
        // TokenElevationType: the only token the user has. TokenElevation:
        // and it is the whole of what they may do.
        18 | 20 => word(1),
        // TokenLinkedToken: the other half of a split there is not.
        19 => return Err(ERROR_NO_SUCH_LOGON_SESSION),
        // TokenHasRestrictions, a byte.
        21 => alloc::vec![0],
        // TokenIntegrityLevel: high.
        25 => one(&groups[0].0, groups[0].1, false),
        // TokenLogonSid: logons have no SIDs here, for there are none.
        28 => return Err(ERROR_NOT_FOUND),
        // TokenAppContainerSid, TokenProcessTrustLevel: none.
        31 | 41 => alloc::vec![0; 8],
        // Claims about the user and the device, and attributes: a list of
        // version 1 with nothing in it.
        33 | 34 | 39 | 43 => {
            let mut out = alloc::vec![0u8; 16];
            out[0] = 1;
            out
        }
        // TokenDeviceGroups: none. TokenBnoIsolation: none.
        37 => alloc::vec![0; 24],
        44 => alloc::vec![0; 16],
        // TokenAccessInformation is the kernel's own digest of a token,
        // with hashes of its lists that nothing here makes.
        22 => return Err(ERROR_NOT_SUPPORTED),
        _ => return Err(ERROR_INVALID_PARAMETER),
    })
}

/// Whether this is a thread: the current one's own name for itself, or a
/// handle.
fn is_thread(thread: *mut c_void) -> bool {
    thread as isize == -2 || !thread.is_null() && thread as isize != -1 && unsafe { GetThreadId(thread) } != 0
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn OpenProcessToken(process: *mut c_void, access: u32, token: *mut *mut c_void) -> i32 {
    if token.is_null() {
        return no(ERROR_NOACCESS);
    }
    // The kernel's: a token of the process the handle is on, allowing
    // what was asked. Nothing asked is nothing allowed, and refused.
    let made = unsafe { call_four(SYS_PROCESS, 12, process as u64, access as u64, 0) };
    if made & FAILED == FAILED {
        return no(made as u32);
    }
    unsafe { token.write_unaligned(made as usize as *mut c_void) };
    1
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

/// What a token says for one class, into `info`. With too little room
/// it says how much would do - as ERROR_INSUFFICIENT_BUFFER, or for the
/// two classes about elevation, where Windows says so, ERROR_BAD_LENGTH.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetTokenInformation(
    token: *mut c_void, class: u32, info: *mut c_void, length: u32, needed: *mut u32,
) -> i32 {
    const LINKED_TOKEN: u32 = 19;
    const ELEVATION: u32 = 20;
    if needed.is_null() {
        return no(ERROR_NOACCESS);
    }
    let allows = match allowed(token) {
        Ok(allows) if allows & (TOKEN_QUERY | TOKEN_QUERY_SOURCE) != 0 => allows,
        Ok(_) => return no(ERROR_ACCESS_DENIED),
        Err(code) => return no(code),
    };
    // The two that answer to the room before anything else.
    if matches!(class, LINKED_TOKEN | ELEVATION) {
        let wanted = if class == LINKED_TOKEN { 8 } else { 4 };
        if length < wanted {
            unsafe { needed.write_unaligned(wanted) };
            return no(ERROR_BAD_LENGTH);
        }
    }
    let bytes = match said(class, allows, info as usize) {
        Ok(bytes) => bytes,
        Err(code) => return no(code),
    };
    unsafe { needed.write_unaligned(bytes.len() as u32) };
    if info.is_null() || (length as usize) < bytes.len() {
        return no(ERROR_INSUFFICIENT_BUFFER);
    }
    unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), info as *mut u8, bytes.len()) };
    1
}

/// Changes something about a token. Each thing that can be changed on
/// Windows wants a privilege, and none is held.
#[unsafe(no_mangle)]
pub extern "win64" fn SetTokenInformation(token: *mut c_void, _class: u32, info: *mut c_void, _length: u32) -> i32 {
    if info.is_null() {
        return no(ERROR_INVALID_PARAMETER);
    }
    no(match allowed(token) {
        Ok(_) => ERROR_PRIVILEGE_NOT_HELD,
        Err(code) => code,
    })
}

#[unsafe(no_mangle)]
pub extern "win64" fn DuplicateToken(token: *mut c_void, level: u32, new: *mut *mut c_void) -> i32 {
    const TOKEN_IMPERSONATION: u32 = 2;
    DuplicateTokenEx(token, 0, core::ptr::null(), level, TOKEN_IMPERSONATION, new)
}

#[unsafe(no_mangle)]
pub extern "win64" fn DuplicateTokenEx(
    token: *mut c_void, access: u32, _security: *const c_void, level: u32, kind: u32, new: *mut *mut c_void,
) -> i32 {
    const TOKEN_PRIMARY: u32 = 1;
    const DUPLICATE_SAME_ACCESS: u32 = 2;
    if !(1..=2).contains(&kind) {
        return no(ERROR_INVALID_PARAMETER);
    }
    if level > 3 {
        return no(ERROR_BAD_IMPERSONATION_LEVEL);
    }
    if new.is_null() {
        return no(ERROR_NOACCESS);
    }
    match allowed(token) {
        Err(code) => return no(code),
        Ok(allows) if allows & TOKEN_DUPLICATE == 0 => return no(ERROR_ACCESS_DENIED),
        Ok(_) => {}
    }
    // A token for a thread to act as somebody with: no thread does.
    if kind != TOKEN_PRIMARY {
        return no(ERROR_NOT_SUPPORTED);
    }
    // Another handle on the same: every primary token says the same.
    unsafe {
        let me = GetCurrentProcess();
        let how = if access == 0 { DUPLICATE_SAME_ACCESS } else { 0 };
        DuplicateHandle(me, token, me, new, access, 0, how)
    }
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
pub unsafe extern "win64" fn AdjustTokenPrivileges(
    token: *mut c_void, disable_all: i32, new: *const u32, _length: u32, _old: *mut c_void, needed: *mut u32,
) -> i32 {
    if disable_all == 0 && new.is_null() {
        return no(ERROR_INVALID_PARAMETER);
    }
    match allowed(token) {
        Err(code) => return no(code),
        Ok(allows) if allows & TOKEN_ADJUST_PRIVILEGES == 0 => return no(ERROR_ACCESS_DENIED),
        Ok(_) => {}
    }
    if !needed.is_null() {
        unsafe { needed.write_unaligned(0) };
    }
    // The token holds no privilege. Turning them all off changes nothing
    // and is done; turning any on is, as on Windows for one not held,
    // TRUE with the news that not all were.
    let asked = if disable_all != 0 { 0 } else { unsafe { new.read_unaligned() } };
    set_last_error(if asked == 0 { ERROR_SUCCESS } else { ERROR_NOT_ALL_ASSIGNED });
    1
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CheckTokenMembership(token: *mut c_void, sid: *const u8, member: *mut i32) -> i32 {
    if member.is_null() || unsafe { sid::at(sid) }.is_none() {
        return no(ERROR_INVALID_PARAMETER);
    }
    // No token stands for the one this thread acts with, which is its
    // process's. Any other has to be one made for acting with, and a
    // process's own is not.
    if !token.is_null() {
        return no(match allowed(token) {
            Ok(_) => ERROR_NO_IMPERSONATION_TOKEN,
            Err(code) => code,
        });
    }
    let asked = unsafe { sid::at(sid) }.unwrap_or(&[]);
    // The integrity level is not a group one is a member of.
    let is = asked == sid::user().as_slice() || group_sids().iter().skip(1).any(|(group, _)| group.as_slice() == asked);
    unsafe { member.write_unaligned(is as i32) };
    1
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
