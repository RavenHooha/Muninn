//! `netapi32.dll`: what a machine is joined to, and its users.
//!
//! Chromium asks whether the machine is managed: in a domain, or joined
//! to a directory in the cloud. Muninn is neither, and the answers are
//! Windows 11's for a machine that stands alone in the workgroup every
//! Windows starts in, WORKGROUP:
//!
//! - `NetGetJoinInformation` says a workgroup of that name.
//! - `DsRoleGetPrimaryDomainInformation` says a standalone workstation,
//!   with no upgrade under way and no operation in progress.
//! - `NetGetAadJoinInformation` succeeds with S_FALSE and nothing.
//!
//! There is one user, `muninn` (advapi32's `GetUserNameW`), with no
//! password, since there is no logging in. `NetUserGetInfo` knows that
//! one, at the two levels that are its name and the plain facts of an
//! account; nobody else is a user (NERR_UserNotFound), and the levels
//! that hold what Windows keeps of a user and Muninn does not - profile,
//! logon hours, counts - are ERROR_INVALID_LEVEL.
//!
//! Every answer is one block the caller frees: `NetApiBufferFree`,
//! `DsRoleFreeMemory` or `NetFreeAadJoinInformation`.

#![no_std]
#![allow(non_snake_case)]

#[path = "../../common/bare.rs"]
mod bare;

use core::ffi::c_void;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetProcessHeap() -> *mut c_void;
    fn HeapAlloc(heap: *mut c_void, flags: u32, bytes: usize) -> *mut c_void;
    fn HeapFree(heap: *mut c_void, flags: u32, at: *mut c_void) -> i32;
}

const NERR_SUCCESS: u32 = 0;
const ERROR_NOT_ENOUGH_MEMORY: u32 = 8;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_INVALID_LEVEL: u32 = 124;
const NERR_BAD_USERNAME: u32 = 2202;
const NERR_USER_NOT_FOUND: u32 = 2221;
const S_FALSE: i32 = 1;
const E_INVALIDARG: i32 = 0x8007_0057u32 as i32;

const HEAP_ZERO_MEMORY: u32 = 8;

const WORKGROUP: &[u8] = b"WORKGROUP";
const USER: &[u8] = b"muninn";

/// A zeroed block of `fixed` bytes with an ASCII string, widened and
/// ended, after it: the block, and where the string is.
unsafe fn block(fixed: usize, text: &[u8]) -> Option<(*mut u8, *mut u16)> {
    let at = unsafe { HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, fixed + 2 * (text.len() + 1)) } as *mut u8;
    if at.is_null() {
        return None;
    }
    let words = unsafe { at.add(fixed) } as *mut u16;
    for (i, &b) in text.iter().enumerate() {
        unsafe { words.add(i).write_unaligned(b as u16) };
    }
    Some((at, words))
}

unsafe fn free(at: *mut c_void) {
    if !at.is_null() {
        unsafe { HeapFree(GetProcessHeap(), 0, at) };
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn NetApiBufferFree(buffer: *mut c_void) -> u32 {
    unsafe { free(buffer) };
    NERR_SUCCESS
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn DsRoleFreeMemory(buffer: *mut c_void) {
    unsafe { free(buffer) };
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn NetFreeAadJoinInformation(info: *mut c_void) {
    unsafe { free(info) };
}

/// What the machine is joined to: a workgroup (NetSetupWorkgroupName),
/// and its name. Only this machine can be asked about.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn NetGetJoinInformation(_server: *const u16, name: *mut *mut u16, status: *mut u32) -> u32 {
    const WORKGROUP_NAME: u32 = 2;
    if name.is_null() || status.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let Some((at, _)) = (unsafe { block(0, WORKGROUP) }) else { return ERROR_NOT_ENOUGH_MEMORY };
    unsafe {
        name.write_unaligned(at as *mut u16);
        status.write_unaligned(WORKGROUP_NAME);
    }
    NERR_SUCCESS
}

/// The machine's part in a domain, at one of three levels: what it is
/// (a workstation that stands alone, in WORKGROUP, with no DNS name, no
/// forest and no GUID), whether it is being made a domain controller
/// (it is not, and was nothing before), and whether such a change is
/// under way (none is).
#[unsafe(no_mangle)]
pub unsafe extern "system" fn DsRoleGetPrimaryDomainInformation(_server: *const u16, level: u32, buffer: *mut *mut u8) -> u32 {
    // DSROLE_PRIMARY_DOMAIN_INFO_BASIC: the role, flags, three names and
    // a GUID. The role's zero is the standalone workstation.
    const BASIC: usize = 48;
    const FLAT_NAME: usize = 8;
    if buffer.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let made = match level {
        1 => unsafe { block(BASIC, WORKGROUP) }.map(|(at, name)| {
            unsafe { (at.add(FLAT_NAME) as *mut *mut u16).write_unaligned(name) };
            at
        }),
        // Two numbers, and one: all of them zero.
        2 | 3 => unsafe { block(8, b"") }.map(|(at, _)| at),
        _ => return ERROR_INVALID_PARAMETER,
    };
    match made {
        Some(at) => {
            unsafe { buffer.write_unaligned(at) };
            NERR_SUCCESS
        }
        None => ERROR_NOT_ENOUGH_MEMORY,
    }
}

/// The directory in the cloud the machine is joined to: none, which is
/// S_FALSE and nothing to free.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn NetGetAadJoinInformation(_tenant: *const u16, info: *mut *mut c_void) -> i32 {
    if info.is_null() {
        return E_INVALIDARG;
    }
    unsafe { info.write_unaligned(core::ptr::null_mut()) };
    S_FALSE
}

/// Whether a wide string is these ASCII letters, in either case.
unsafe fn is(text: *const u16, ascii: &[u8]) -> bool {
    for (i, &b) in ascii.iter().enumerate() {
        let c = unsafe { text.add(i).read_unaligned() };
        if c >= 128 || !(c as u8).eq_ignore_ascii_case(&b) {
            return false;
        }
    }
    unsafe { text.add(ascii.len()).read_unaligned() == 0 }
}

/// A user's account. Level 0 is its name. Level 1 adds what kind it is:
/// no password and none wanted, never expiring, an ordinary account that
/// may do everything, since nothing here is kept from the one user.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn NetUserGetInfo(_server: *const u16, user: *const u16, level: u32, buffer: *mut *mut u8) -> u32 {
    // USER_INFO_1: name, password, its age, privilege, home directory,
    // comment, flags, script path.
    const INFO_1: usize = 56;
    const PRIVILEGE: usize = 20;
    const FLAGS: usize = 40;
    const USER_PRIV_ADMIN: u32 = 2;
    const UF_SCRIPT: u32 = 0x1;
    const UF_PASSWD_NOTREQD: u32 = 0x20;
    const UF_NORMAL_ACCOUNT: u32 = 0x200;
    const UF_DONT_EXPIRE_PASSWD: u32 = 0x1_0000;
    if buffer.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    unsafe { buffer.write_unaligned(core::ptr::null_mut()) };
    if user.is_null() {
        return NERR_BAD_USERNAME;
    }
    if !unsafe { is(user, USER) } {
        return NERR_USER_NOT_FOUND;
    }
    let fixed = match level {
        0 => 8,
        1 => INFO_1,
        _ => return ERROR_INVALID_LEVEL,
    };
    let Some((at, name)) = (unsafe { block(fixed, USER) }) else { return ERROR_NOT_ENOUGH_MEMORY };
    unsafe {
        (at as *mut *mut u16).write_unaligned(name);
        if level == 1 {
            (at.add(PRIVILEGE) as *mut u32).write_unaligned(USER_PRIV_ADMIN);
            (at.add(FLAGS) as *mut u32)
                .write_unaligned(UF_SCRIPT | UF_PASSWD_NOTREQD | UF_NORMAL_ACCOUNT | UF_DONT_EXPIRE_PASSWD);
        }
        buffer.write_unaligned(at);
    }
    NERR_SUCCESS
}
