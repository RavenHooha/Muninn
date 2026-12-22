//! `advapi32.dll`: security tokens, access checks, and randomness.
//!
//! Almost all of it is refused, and the refusals are the point. This is
//! the library a program asks "who am I and what am I allowed to do",
//! and Muninn has no answer: there are no users, no tokens, and no
//! permissions. A program told that it cannot find out takes the path it
//! takes on a machine where the call failed, which is a path its author
//! wrote. A program told it is an administrator, because that was the
//! convenient constant to return, takes a path nobody tested.
//!
//! The exception is randomness, which the kernel can actually provide.

#![no_std]
#![allow(non_snake_case)]

use core::ffi::c_void;
use core::sync::atomic::{AtomicU64, Ordering};

#[link(name = "kernel32")]
unsafe extern "system" {
    fn SetLastError(code: u32);
    fn QueryPerformanceCounter(out: *mut u64) -> i32;
    fn GetSystemTimeAsFileTime(out: *mut u64);
    fn GetProcessHeap() -> *mut c_void;
    fn HeapAlloc(heap: *mut c_void, flags: u32, bytes: usize) -> *mut c_void;
}

const ERROR_NOT_SUPPORTED: u32 = 50;

fn refuse() -> i32 {
    unsafe { SetLastError(ERROR_NOT_SUPPORTED) };
    0
}

#[unsafe(no_mangle)]
pub extern "win64" fn OpenProcessToken(_process: *mut c_void, _access: u32, _token: *mut *mut c_void) -> i32 { refuse() }
#[unsafe(no_mangle)]
pub extern "win64" fn GetTokenInformation(_token: *mut c_void, _class: u32, _info: *mut c_void, _len: u32, _needed: *mut u32) -> i32 { refuse() }
#[unsafe(no_mangle)]
pub extern "win64" fn SetTokenInformation(_token: *mut c_void, _class: u32, _info: *mut c_void, _len: u32) -> i32 { refuse() }
#[unsafe(no_mangle)]
pub extern "win64" fn DuplicateToken(_token: *mut c_void, _level: u32, _new: *mut *mut c_void) -> i32 { refuse() }
#[unsafe(no_mangle)]
pub extern "win64" fn CheckTokenMembership(_token: *mut c_void, _sid: *mut c_void, _member: *mut i32) -> i32 { refuse() }
#[unsafe(no_mangle)]
pub extern "win64" fn AccessCheck(
    _descriptor: *mut c_void, _token: *mut c_void, _desired: u32, _mapping: *mut c_void,
    _set: *mut c_void, _set_size: *mut u32, _granted: *mut u32, _status: *mut i32,
) -> i32 { refuse() }
#[unsafe(no_mangle)]
pub extern "win64" fn GetSecurityInfo(
    _handle: *mut c_void, _kind: u32, _info: u32, _owner: *mut c_void, _group: *mut c_void,
    _dacl: *mut c_void, _sacl: *mut c_void, _descriptor: *mut c_void,
) -> u32 { ERROR_NOT_SUPPORTED }
#[unsafe(no_mangle)]
pub extern "win64" fn EqualSid(_a: *mut c_void, _b: *mut c_void) -> i32 { 0 }
#[unsafe(no_mangle)]
pub extern "win64" fn SaferCreateLevel(_scope: u32, _level: u32, _open: u32, _handle: *mut *mut c_void, _reserved: *mut c_void) -> i32 { refuse() }
#[unsafe(no_mangle)]
pub extern "win64" fn SaferComputeTokenFromLevel(_level: *mut c_void, _in: *mut c_void, _out: *mut *mut c_void, _flags: u32, _reserved: *mut c_void) -> i32 { refuse() }

/// There is one user and it has no name worth inventing, so this says
/// what is true rather than refusing - a program printing the user is
/// better served by a word than by an error.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetUserNameA(into: *mut u8, size: *mut u32) -> i32 {
    unsafe {
        let name = b"muninn\0";
        if into.is_null() || size.is_null() || (*size as usize) < name.len() {
            if !size.is_null() {
                *size = name.len() as u32;
            }
            return refuse();
        }
        for (i, b) in name.iter().enumerate() {
            into.add(i).write_volatile(*b);
        }
        *size = (name.len() - 1) as u32;
        1
    }
}

// ---- randomness ------------------------------------------------------
//
// The one thing here the machine can actually do. Mixed from the
// timestamp counter and the clock, which is weak - an attacker who knows
// roughly when a program started has narrowed it a great deal - and is
// not claimed to be more. A program needing real entropy on this system
// does not have it, and the honest place to say so is here rather than
// by handing back zeros.

static mut STATE: u64 = 0;

unsafe fn next() -> u64 {
    unsafe {
        let p = &raw mut STATE;
        if *p == 0 {
            let mut now = 0u64;
            GetSystemTimeAsFileTime(&mut now);
            let mut counter = 0u64;
            QueryPerformanceCounter(&mut counter);
            *p = now ^ counter.rotate_left(17) ^ 0x9E37_79B9_7F4A_7C15;
        }
        // splitmix64, which is small and mixes well enough that
        // consecutive values do not look consecutive.
        *p = (*p).wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = *p;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
}

unsafe fn fill(into: *mut u8, n: u32) -> i32 {
    unsafe {
        if into.is_null() {
            return 0;
        }
        let mut i = 0u32;
        while i < n {
            let word = next().to_le_bytes();
            let take = (n - i).min(8) as usize;
            for k in 0..take {
                // Volatile, so the compiler leaves it a loop. An
                // ordinary copy here becomes a call to `memcpy`, and
                // there is no C runtime linked into this library to
                // provide one.
                into.add((i as usize) + k).write_volatile(word[k]);
            }
            i += take as u32;
        }
        1
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CryptAcquireContextA(
    provider: *mut usize, _container: *const u8, _name: *const u8, _kind: u32, _flags: u32,
) -> i32 {
    unsafe {
        if !provider.is_null() {
            // Any non-zero value: nothing is kept behind it.
            *provider = 1;
        }
    }
    1
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CryptGenRandom(_provider: usize, len: u32, into: *mut u8) -> i32 {
    unsafe { fill(into, len) }
}

#[unsafe(no_mangle)]
pub extern "win64" fn CryptReleaseContext(_provider: usize, _flags: u32) -> i32 { 1 }

/// `RtlGenRandom` under the name it is exported as, which is the one
/// programs import. The name is not a mistake in the import table.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SystemFunction036(into: *mut u8, len: u32) -> u8 {
    unsafe { if fill(into, len) != 0 { 1 } else { 0 } }
}

#[unsafe(no_mangle)]
pub extern "system" fn DllMain(_module: *mut c_void, _reason: u32, _reserved: *mut c_void) -> i32 { 1 }

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop { core::hint::spin_loop(); }
}

// ---- the registry ----------------------------------------------------
//
// The tree is the kernel's: one for the machine, kept across reboots.
// What is here is the vocabulary - an `HKEY` is a handle this library
// owns, holding the full path of the key it names, and every call turns
// that back into a path for the kernel, which knows nothing of `HKEY`.
//
// No heap on this side, so the open keys live in a fixed table. Thirty-
// two at once, which is more than any program has been seen to hold, and
// a thirty-third is refused rather than quietly reusing one.

const SYS_REGISTRY: u64 = 49;
const REFUSED: u64 = u64::MAX;

const ERROR_SUCCESS: i32 = 0;
const ERROR_FILE_NOT_FOUND: i32 = 2;
const ERROR_INVALID_HANDLE: i32 = 6;
const ERROR_MORE_DATA: i32 = 234;
const ERROR_NO_MORE_ITEMS: i32 = 259;
const ERROR_TOO_MANY_OPEN_FILES: i32 = 4;

#[repr(C)]
#[derive(Clone, Copy)]
struct RegRequest {
    path: u64,
    name: u64,
    data: u64,
    name_length: u64,
    length: u64,
    kind: u32,
    index: u32,
}

impl RegRequest {
    const fn about(path: u64) -> RegRequest {
        RegRequest {
            path,
            name: 0,
            data: 0,
            name_length: 0,
            length: 0,
            kind: 0,
            index: 0,
        }
    }
}

#[inline(always)]
unsafe fn call(n: u64, a: u64, b: u64, c: u64) -> u64 {
    let out: u64;
    unsafe {
        core::arch::asm!(
            "syscall",
            inlateout("rax") n => out,
            in("rdi") a,
            in("rsi") b,
            in("rdx") c,
            lateout("rcx") _,
            lateout("r11") _,
            options(nostack),
        );
    }
    out
}

const PATHS: usize = 32;
const PATH_MAX: usize = 512;
static mut OPEN: [[u8; PATH_MAX]; PATHS] = [[0; PATH_MAX]; PATHS];
static mut TAKEN: [bool; PATHS] = [false; PATHS];

/// The roots, which are not opened and cannot be closed.
fn root_of(key: usize) -> Option<&'static [u8]> {
    match key as u32 {
        0x8000_0000 => Some(b"HKEY_CLASSES_ROOT"),
        0x8000_0001 => Some(b"HKEY_CURRENT_USER"),
        0x8000_0002 => Some(b"HKEY_LOCAL_MACHINE"),
        0x8000_0003 => Some(b"HKEY_USERS"),
        0x8000_0005 => Some(b"HKEY_CURRENT_CONFIG"),
        _ => None,
    }
}

/// How long a NUL-terminated string is, bounded.
unsafe fn length_of(text: *const u8, most: usize) -> usize {
    if text.is_null() {
        return 0;
    }
    let mut n = 0;
    while n < most && unsafe { *text.add(n) } != 0 {
        n += 1;
    }
    n
}

/// Builds `<key>\<subkey>` into a buffer and returns how long it is.
///
/// Returns nothing if it would not fit, rather than writing part of a
/// path - a truncated registry path names a different key, which is
/// worse than an error.
unsafe fn joined(key: usize, subkey: *const u8, into: &mut [u8; PATH_MAX]) -> Option<usize> {
    let base: &[u8] = if let Some(root) = root_of(key) {
        root
    } else {
        let which = key.wrapping_sub(0x100);
        if which >= PATHS || !unsafe { TAKEN[which] } {
            return None;
        }
        let held = unsafe { &OPEN[which] };
        let n = unsafe { length_of(held.as_ptr(), PATH_MAX) };
        &held[..n]
    };
    let extra = unsafe { length_of(subkey, PATH_MAX) };
    // One for the separator and one for the terminator.
    if base.len() + extra + 2 > PATH_MAX {
        return None;
    }
    into[..base.len()].copy_from_slice(base);
    let mut at = base.len();
    if extra > 0 {
        into[at] = b'\\';
        at += 1;
        for i in 0..extra {
            into[at + i] = unsafe { *subkey.add(i) };
        }
        at += extra;
    }
    into[at] = 0;
    Some(at)
}

/// Remembers a path and hands back a handle for it.
fn remember(path: &[u8; PATH_MAX]) -> Option<usize> {
    unsafe {
        for i in 0..PATHS {
            if !TAKEN[i] {
                OPEN[i] = *path;
                TAKEN[i] = true;
                return Some(0x100 + i);
            }
        }
    }
    None
}

/// Turns a UTF-16 string into bytes, for the wide half of the API.
///
/// Only what fits in a byte. A registry path with characters outside
/// that is refused rather than mangled - which is a real limitation and
/// has not come up, since key names are overwhelmingly ASCII.
unsafe fn narrowed(wide: *const u16, into: &mut [u8; PATH_MAX]) -> Option<usize> {
    if wide.is_null() {
        into[0] = 0;
        return Some(0);
    }
    let mut n = 0;
    loop {
        if n + 1 >= PATH_MAX {
            return None;
        }
        let c = unsafe { *wide.add(n) };
        if c == 0 {
            break;
        }
        if c > 0xFF {
            return None;
        }
        into[n] = c as u8;
        n += 1;
    }
    into[n] = 0;
    Some(n)
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn RegOpenKeyExA(
    key: usize, subkey: *const u8, _options: u32, _access: u32, out: *mut usize,
) -> i32 {
    if out.is_null() {
        return ERROR_FILE_NOT_FOUND;
    }
    let mut path = [0u8; PATH_MAX];
    let Some(_) = (unsafe { joined(key, subkey, &mut path) }) else {
        return ERROR_INVALID_HANDLE;
    };
    // Opening is not creating: a key that is not there is not there,
    // and a program that opens before writing depends on the difference.
    let request = RegRequest::about(path.as_ptr() as u64);
    let answer = unsafe {
        let mut held = request;
        call(SYS_REGISTRY, 0, &raw mut held as u64, 0)
    };
    if answer == 0 {
        // Not a key in its own right - but it may still have subkeys
        // under it, which makes it a key as far as anybody asking is
        // concerned.
        let mut probe = RegRequest::about(path.as_ptr() as u64);
        probe.index = 0;
        let mut name = [0u8; 2];
        probe.name = name.as_mut_ptr() as u64;
        probe.name_length = 1;
        let has = unsafe { call(SYS_REGISTRY, 6, &raw mut probe as u64, 0) };
        if has == REFUSED {
            return ERROR_FILE_NOT_FOUND;
        }
    }
    match remember(&path) {
        Some(handle) => {
            unsafe { *out = handle };
            ERROR_SUCCESS
        }
        None => ERROR_TOO_MANY_OPEN_FILES,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn RegOpenKeyExW(
    key: usize, subkey: *const u16, options: u32, access: u32, out: *mut usize,
) -> i32 {
    let mut narrow = [0u8; PATH_MAX];
    let Some(_) = (unsafe { narrowed(subkey, &mut narrow) }) else {
        return ERROR_FILE_NOT_FOUND;
    };
    unsafe { RegOpenKeyExA(key, narrow.as_ptr(), options, access, out) }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn RegOpenKeyA(
    key: usize, subkey: *const u8, out: *mut usize,
) -> i32 {
    unsafe { RegOpenKeyExA(key, subkey, 0, 0, out) }
}

#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn RegCreateKeyExA(
    key: usize, subkey: *const u8, _reserved: u32, _class: *mut u8, _options: u32,
    _access: u32, _security: *mut c_void, out: *mut usize, disposition: *mut u32,
) -> i32 {
    if out.is_null() {
        return ERROR_FILE_NOT_FOUND;
    }
    let mut path = [0u8; PATH_MAX];
    let Some(_) = (unsafe { joined(key, subkey, &mut path) }) else {
        return ERROR_INVALID_HANDLE;
    };
    let mut existed = RegRequest::about(path.as_ptr() as u64);
    let there = unsafe { call(SYS_REGISTRY, 0, &raw mut existed as u64, 0) } != 0;
    let mut request = RegRequest::about(path.as_ptr() as u64);
    unsafe { call(SYS_REGISTRY, 1, &raw mut request as u64, 0) };
    if !disposition.is_null() {
        // 1 made it, 2 opened what was there - which is the one thing
        // this call tells a program that `RegOpenKeyEx` cannot.
        unsafe { *disposition = if there { 2 } else { 1 } };
    }
    match remember(&path) {
        Some(handle) => {
            unsafe { *out = handle };
            ERROR_SUCCESS
        }
        None => ERROR_TOO_MANY_OPEN_FILES,
    }
}

#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn RegCreateKeyExW(
    key: usize, subkey: *const u16, reserved: u32, class: *mut u8, options: u32,
    access: u32, security: *mut c_void, out: *mut usize, disposition: *mut u32,
) -> i32 {
    let mut narrow = [0u8; PATH_MAX];
    let Some(_) = (unsafe { narrowed(subkey, &mut narrow) }) else {
        return ERROR_FILE_NOT_FOUND;
    };
    unsafe {
        RegCreateKeyExA(key, narrow.as_ptr(), reserved, class, options, access,
                        security, out, disposition)
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn RegCloseKey(key: usize) -> i32 {
    if root_of(key).is_some() {
        // Closing a root is allowed and does nothing, which is what
        // Windows does - a program that closes what it did not open
        // should not get an error for being tidy.
        return ERROR_SUCCESS;
    }
    let which = key.wrapping_sub(0x100);
    if which >= PATHS {
        return ERROR_INVALID_HANDLE;
    }
    unsafe { TAKEN[which] = false };
    ERROR_SUCCESS
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn RegQueryValueExA(
    key: usize, name: *const u8, _reserved: *mut u32, kind: *mut u32,
    data: *mut u8, length: *mut u32,
) -> i32 {
    let mut path = [0u8; PATH_MAX];
    let Some(_) = (unsafe { joined(key, core::ptr::null(), &mut path) }) else {
        return ERROR_INVALID_HANDLE;
    };
    let mut request = RegRequest::about(path.as_ptr() as u64);
    request.name = name as u64;
    request.data = data as u64;
    request.length = if length.is_null() { 0 } else { (unsafe { *length }) as u64 };
    let answer = unsafe { call(SYS_REGISTRY, 3, &raw mut request as u64, 0) };
    if answer == REFUSED {
        return ERROR_FILE_NOT_FOUND;
    }
    if !kind.is_null() {
        unsafe { *kind = request.kind };
    }
    let needed = request.length as u32;
    if !length.is_null() {
        let room = unsafe { *length };
        unsafe { *length = needed };
        // Asking with no buffer is how a program finds out how much to
        // allocate, and the answer to that is the size and "more data",
        // not an error.
        if !data.is_null() && room < needed {
            return ERROR_MORE_DATA;
        }
        if data.is_null() {
            return ERROR_SUCCESS;
        }
    }
    ERROR_SUCCESS
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn RegQueryValueExW(
    key: usize, name: *const u16, reserved: *mut u32, kind: *mut u32,
    data: *mut u8, length: *mut u32,
) -> i32 {
    let mut narrow = [0u8; PATH_MAX];
    let Some(_) = (unsafe { narrowed(name, &mut narrow) }) else {
        return ERROR_FILE_NOT_FOUND;
    };
    unsafe { RegQueryValueExA(key, narrow.as_ptr(), reserved, kind, data, length) }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn RegSetValueExA(
    key: usize, name: *const u8, _reserved: u32, kind: u32,
    data: *const u8, length: u32,
) -> i32 {
    let mut path = [0u8; PATH_MAX];
    let Some(_) = (unsafe { joined(key, core::ptr::null(), &mut path) }) else {
        return ERROR_INVALID_HANDLE;
    };
    let mut request = RegRequest::about(path.as_ptr() as u64);
    request.name = name as u64;
    request.data = data as u64;
    request.length = length as u64;
    request.kind = kind;
    if unsafe { call(SYS_REGISTRY, 4, &raw mut request as u64, 0) } == REFUSED {
        return ERROR_FILE_NOT_FOUND;
    }
    ERROR_SUCCESS
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn RegSetValueExW(
    key: usize, name: *const u16, reserved: u32, kind: u32,
    data: *const u8, length: u32,
) -> i32 {
    let mut narrow = [0u8; PATH_MAX];
    let Some(_) = (unsafe { narrowed(name, &mut narrow) }) else {
        return ERROR_FILE_NOT_FOUND;
    };
    unsafe { RegSetValueExA(key, narrow.as_ptr(), reserved, kind, data, length) }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn RegDeleteValueA(key: usize, name: *const u8) -> i32 {
    let mut path = [0u8; PATH_MAX];
    let Some(_) = (unsafe { joined(key, core::ptr::null(), &mut path) }) else {
        return ERROR_INVALID_HANDLE;
    };
    let mut request = RegRequest::about(path.as_ptr() as u64);
    request.name = name as u64;
    if unsafe { call(SYS_REGISTRY, 5, &raw mut request as u64, 0) } == REFUSED {
        return ERROR_FILE_NOT_FOUND;
    }
    ERROR_SUCCESS
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn RegDeleteKeyA(key: usize, subkey: *const u8) -> i32 {
    let mut path = [0u8; PATH_MAX];
    let Some(_) = (unsafe { joined(key, subkey, &mut path) }) else {
        return ERROR_INVALID_HANDLE;
    };
    let mut request = RegRequest::about(path.as_ptr() as u64);
    if unsafe { call(SYS_REGISTRY, 2, &raw mut request as u64, 0) } == REFUSED {
        return ERROR_FILE_NOT_FOUND;
    }
    ERROR_SUCCESS
}

#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn RegEnumKeyExA(
    key: usize, index: u32, name: *mut u8, name_length: *mut u32,
    _reserved: *mut u32, _class: *mut u8, _class_length: *mut u32,
    _written: *mut c_void,
) -> i32 {
    let mut path = [0u8; PATH_MAX];
    let Some(_) = (unsafe { joined(key, core::ptr::null(), &mut path) }) else {
        return ERROR_INVALID_HANDLE;
    };
    let mut request = RegRequest::about(path.as_ptr() as u64);
    request.index = index;
    request.name = name as u64;
    request.name_length = if name_length.is_null() { 0 } else { (unsafe { *name_length }) as u64 };
    if unsafe { call(SYS_REGISTRY, 6, &raw mut request as u64, 0) } == REFUSED {
        // Which is how a program knows to stop asking.
        return ERROR_NO_MORE_ITEMS;
    }
    if !name_length.is_null() {
        let room = unsafe { *name_length };
        unsafe { *name_length = request.name_length as u32 };
        if room < request.name_length as u32 + 1 {
            return ERROR_MORE_DATA;
        }
    }
    ERROR_SUCCESS
}

#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn RegEnumValueA(
    key: usize, index: u32, name: *mut u8, name_length: *mut u32,
    _reserved: *mut u32, kind: *mut u32, data: *mut u8, length: *mut u32,
) -> i32 {
    let mut path = [0u8; PATH_MAX];
    let Some(_) = (unsafe { joined(key, core::ptr::null(), &mut path) }) else {
        return ERROR_INVALID_HANDLE;
    };
    let mut request = RegRequest::about(path.as_ptr() as u64);
    request.index = index;
    request.name = name as u64;
    request.name_length = if name_length.is_null() { 0 } else { (unsafe { *name_length }) as u64 };
    request.data = data as u64;
    request.length = if length.is_null() { 0 } else { (unsafe { *length }) as u64 };
    if unsafe { call(SYS_REGISTRY, 7, &raw mut request as u64, 0) } == REFUSED {
        return ERROR_NO_MORE_ITEMS;
    }
    if !kind.is_null() {
        unsafe { *kind = request.kind };
    }
    if !name_length.is_null() {
        unsafe { *name_length = request.name_length as u32 };
    }
    if !length.is_null() {
        let room = unsafe { *length };
        unsafe { *length = request.length as u32 };
        if !data.is_null() && room < request.length as u32 {
            return ERROR_MORE_DATA;
        }
    }
    ERROR_SUCCESS
}

#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn RegQueryInfoKeyA(
    key: usize, _class: *mut u8, _class_length: *mut u32, _reserved: *mut u32,
    subkeys: *mut u32, longest_subkey: *mut u32, _longest_class: *mut u32,
    values: *mut u32, longest_name: *mut u32, longest_value: *mut u32,
    _security: *mut u32, _written: *mut c_void,
) -> i32 {
    let mut path = [0u8; PATH_MAX];
    let Some(_) = (unsafe { joined(key, core::ptr::null(), &mut path) }) else {
        return ERROR_INVALID_HANDLE;
    };
    let mut request = RegRequest::about(path.as_ptr() as u64);
    let answer = unsafe { call(SYS_REGISTRY, 8, &raw mut request as u64, 0) };
    if answer == REFUSED {
        return ERROR_FILE_NOT_FOUND;
    }
    if !subkeys.is_null() {
        unsafe { *subkeys = (answer >> 32) as u32 };
    }
    if !values.is_null() {
        unsafe { *values = answer as u32 };
    }
    // The longest of each is what a program sizes its buffers from.
    // Reported as the most this library will carry rather than measured,
    // which is larger than the truth and therefore safe: a buffer bigger
    // than it needs to be costs memory, and one smaller loses a name.
    for most in [longest_subkey, longest_name] {
        if !most.is_null() {
            unsafe { *most = PATH_MAX as u32 };
        }
    }
    if !longest_value.is_null() {
        unsafe { *longest_value = 4096 };
    }
    ERROR_SUCCESS
}

/// Writes the tree out now rather than at poweroff.
#[unsafe(no_mangle)]
pub extern "win64" fn RegFlushKey(_key: usize) -> i32 {
    let mut request = RegRequest::about(0);
    // The path is not read for this one, and zero would be refused - so
    // it points at something harmless.
    let empty = b"HKEY_LOCAL_MACHINE\0";
    request.path = empty.as_ptr() as u64;
    unsafe { call(SYS_REGISTRY, 9, &raw mut request as u64, 0) };
    ERROR_SUCCESS
}

/// A request to be told when a key changes.
///
/// The tree is the machine's, so a key can change under a program: the
/// program itself, another program, or the shell's `reg` command can
/// write it. What is missing is the telling - the kernel keeps no list
/// of watchers and signals no event when it writes. So an asynchronous
/// request is accepted and its event is simply never set, which a
/// program sees exactly as it sees a key nobody touched; the cost is
/// that a change made elsewhere is noticed only when the program next
/// reads the key on its own. DXVK's DXGI asks this of
/// `HKCU\Software\Wine\VR`, the key Wine's OpenVR bridge publishes its
/// state under; that key does not exist here, so the open before it
/// fails and DXVK carries on without VR - but if it is ever reached, an
/// accepted request that never fires is the answer that lets it go on.
///
/// A synchronous request would wait until a change that will never be
/// reported, which is a hang, not an answer: it is refused with
/// ERROR_NOT_SUPPORTED instead. An asynchronous one with no event to
/// set is a bad parameter, as on Windows.
#[unsafe(no_mangle)]
pub extern "win64" fn RegNotifyChangeKeyValue(
    key: usize, _subtree: i32, _filter: u32, event: *mut c_void, asynchronous: i32,
) -> i32 {
    const ERROR_INVALID_PARAMETER: i32 = 87;
    if root_of(key).is_none() {
        let which = key.wrapping_sub(0x100);
        if which >= PATHS || !unsafe { TAKEN[which] } {
            return ERROR_INVALID_HANDLE;
        }
    }
    if asynchronous == 0 {
        return ERROR_NOT_SUPPORTED as i32;
    }
    if event.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    ERROR_SUCCESS
}

// ---- locally unique identifiers --------------------------------------

/// The next LUID to hand out. Low values are spoken for - 0x3E7 is the
/// SYSTEM logon session, 0x3E4 to 0x3E6 the network, local and anonymous
/// ones - so this starts well clear of them.
static NEXT_LUID: AtomicU64 = AtomicU64::new(0x1_0000);

/// A 64-bit value no other call in this process will return: a counter.
/// `LUID` is a `DWORD LowPart` followed by a `LONG HighPart`.
///
/// Windows makes these unique across the whole machine until it
/// restarts; this library's counter is per process, because each
/// process loads its own copy of it. Nothing here compares a LUID across
/// processes - the calls that would carry one between them, the D3DKMT
/// adapter and sharing calls in `gdi32`, are refused - so within one
/// process, where DXVK uses it as an adapter's identity, it is as good
/// as the real thing.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn AllocateLocallyUniqueId(out: *mut u32) -> i32 {
    if out.is_null() {
        unsafe { SetLastError(998) };  // ERROR_NOACCESS
        return 0;
    }
    let value = NEXT_LUID.fetch_add(1, Ordering::Relaxed);
    unsafe {
        out.write_unaligned(value as u32);
        (out.add(1) as *mut i32).write_unaligned((value >> 32) as i32);
    }
    1
}

// ---- what the compiler assumes exists --------------------------------
//
// This library links no C runtime, and the compiler turns an array
// initialiser into `memset` and a slice copy into `memcpy` regardless.
// Importing them from elsewhere would work and would also mean this
// library could not be loaded before whatever provided them, so they are
// here. Small and obvious on purpose: they are not the interesting part
// of anything.

#[unsafe(no_mangle)]
pub unsafe extern "C" fn memset(to: *mut u8, value: i32, n: usize) -> *mut u8 {
    for i in 0..n {
        unsafe { *to.add(i) = value as u8 };
    }
    to
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn memcpy(to: *mut u8, from: *const u8, n: usize) -> *mut u8 {
    for i in 0..n {
        unsafe { *to.add(i) = *from.add(i) };
    }
    to
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn memmove(to: *mut u8, from: *const u8, n: usize) -> *mut u8 {
    // Backwards when they overlap the wrong way, which is the whole
    // difference between this and `memcpy`.
    if (to as usize) < (from as usize) {
        for i in 0..n {
            unsafe { *to.add(i) = *from.add(i) };
        }
    } else {
        for i in (0..n).rev() {
            unsafe { *to.add(i) = *from.add(i) };
        }
    }
    to
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn memcmp(a: *const u8, b: *const u8, n: usize) -> i32 {
    for i in 0..n {
        let (x, y) = unsafe { (*a.add(i), *b.add(i)) };
        if x != y {
            return x as i32 - y as i32;
        }
    }
    0
}

// ---- security identifiers and descriptors ----------------------------
//
// There is one user here and nothing checks who owns what, so a SID is
// a record with the shape Windows gives it and a descriptor is a struct
// whose fields are filled in as asked. Programs build these to hand to
// CreateNamedPipe or SetSecurityInfo, which here accept anything; the
// building has to work so that the program reaches the call.

/// A SID: revision, sub-authority count, a six-byte authority, then
/// the sub-authorities. Eight bytes plus four per sub-authority.
fn sid_length(sub_count: u8) -> u32 {
    8 + 4 * sub_count as u32
}

#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn AllocateAndInitializeSid(
    authority: *const [u8; 6], count: u8,
    s0: u32, s1: u32, s2: u32, s3: u32, s4: u32, s5: u32, s6: u32, s7: u32,
    out: *mut *mut c_void,
) -> i32 {
    unsafe {
        if authority.is_null() || out.is_null() || count > 8 {
            SetLastError(87);
            return 0;
        }
        let bytes = sid_length(count) as usize;
        let sid = HeapAlloc(GetProcessHeap(), 0x08, bytes) as *mut u8;
        if sid.is_null() {
            SetLastError(8);
            return 0;
        }
        sid.write(1);
        sid.add(1).write(count);
        core::ptr::copy_nonoverlapping(authority as *const u8, sid.add(2), 6);
        let subs = [s0, s1, s2, s3, s4, s5, s6, s7];
        for (n, v) in subs.iter().take(count as usize).enumerate() {
            (sid.add(8 + 4 * n) as *mut u32).write_unaligned(*v);
        }
        out.write(sid as *mut c_void);
        1
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetLengthSid(sid: *const u8) -> u32 {
    unsafe {
        if sid.is_null() {
            return 0;
        }
        sid_length(sid.add(1).read())
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CopySid(room: u32, into: *mut u8, sid: *const u8) -> i32 {
    unsafe {
        if sid.is_null() || into.is_null() {
            SetLastError(87);
            return 0;
        }
        let n = GetLengthSid(sid);
        if n > room {
            SetLastError(122);
            return 0;
        }
        core::ptr::copy_nonoverlapping(sid, into, n as usize);
        1
    }
}

/// SECURITY_DESCRIPTOR in its absolute form: revision, a spare byte,
/// control flags, then owner, group, SACL and DACL pointers.
#[repr(C)]
struct SecurityDescriptor {
    revision: u8,
    sbz1: u8,
    control: u16,
    owner: *mut c_void,
    group: *mut c_void,
    sacl: *mut c_void,
    dacl: *mut c_void,
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn InitializeSecurityDescriptor(
    sd: *mut SecurityDescriptor, revision: u32,
) -> i32 {
    unsafe {
        if sd.is_null() || revision != 1 {
            SetLastError(87);
            return 0;
        }
        sd.write(SecurityDescriptor {
            revision: 1,
            sbz1: 0,
            control: 0,
            owner: core::ptr::null_mut(),
            group: core::ptr::null_mut(),
            sacl: core::ptr::null_mut(),
            dacl: core::ptr::null_mut(),
        });
        1
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SetSecurityDescriptorDacl(
    sd: *mut SecurityDescriptor, present: i32, dacl: *mut c_void, defaulted: i32,
) -> i32 {
    unsafe {
        if sd.is_null() {
            SetLastError(87);
            return 0;
        }
        const SE_DACL_PRESENT: u16 = 0x0004;
        const SE_DACL_DEFAULTED: u16 = 0x0008;
        (*sd).control &= !(SE_DACL_PRESENT | SE_DACL_DEFAULTED);
        if present != 0 {
            (*sd).control |= SE_DACL_PRESENT;
            (*sd).dacl = dacl;
            if defaulted != 0 {
                (*sd).control |= SE_DACL_DEFAULTED;
            }
        } else {
            (*sd).dacl = core::ptr::null_mut();
        }
        1
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SetSecurityDescriptorOwner(
    sd: *mut SecurityDescriptor, owner: *mut c_void, defaulted: i32,
) -> i32 {
    unsafe {
        if sd.is_null() {
            SetLastError(87);
            return 0;
        }
        const SE_OWNER_DEFAULTED: u16 = 0x0001;
        (*sd).owner = owner;
        if defaulted != 0 {
            (*sd).control |= SE_OWNER_DEFAULTED;
        } else {
            (*sd).control &= !SE_OWNER_DEFAULTED;
        }
        1
    }
}

/// The older form of key enumeration: the name and its room, nothing
/// else. The same walk as RegEnumKeyExA with the rest left out.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn RegEnumKeyA(
    key: usize, index: u32, name: *mut u8, room: u32,
) -> i32 {
    unsafe {
        let mut length = room;
        RegEnumKeyExA(key, index, name, &mut length, core::ptr::null_mut(),
                      core::ptr::null_mut(), core::ptr::null_mut(),
                      core::ptr::null_mut())
    }
}
