//! `winhttp.dll`: sessions and proxy discovery, and no requests yet.
//!
//! Unity imports four functions from here (read off UnityPlayer.dll's
//! import table): `WinHttpOpen`, `WinHttpGetIEProxyConfigForCurrentUser`,
//! `WinHttpGetProxyForUrl` and `WinHttpCloseHandle`. It uses them only
//! to find out whether web requests should go through a proxy; the
//! requests themselves go through curl and Winsock. So what matters is
//! that the answer is the true one for this system - there is no proxy -
//! and that it is reached by the paths Windows would take:
//!
//! - `WinHttpOpen` makes a session handle. A session is only settings
//!   (the agent string, the access type); opening one does no network
//!   work on Windows either, so making one here claims nothing. Bad
//!   access types are ERROR_INVALID_PARAMETER, as is a named proxy with
//!   no name.
//! - `WinHttpGetIEProxyConfigForCurrentUser` reports the user's proxy
//!   settings: automatic detection off, no configuration script, no
//!   proxy, no bypass list. That is the configuration this system has -
//!   it has no proxy settings at all - and it is what Windows reports for
//!   a user who has never set any.
//! - `WinHttpGetProxyForUrl` runs proxy auto-discovery. Asked to detect
//!   (WINHTTP_AUTOPROXY_AUTO_DETECT), it fails with
//!   ERROR_WINHTTP_AUTODETECTION_FAILED: discovery goes by DHCP option
//!   252 and the DNS name `wpad`, and Muninn's DHCP client does not ask
//!   for option 252 and nothing here looks `wpad` up - so no script is
//!   found, and none is claimed. Given a script
//!   URL (WINHTTP_AUTOPROXY_CONFIG_URL), it fails with
//!   ERROR_WINHTTP_UNABLE_TO_DOWNLOAD_SCRIPT, because this library cannot
//!   fetch anything yet. Both are failures a caller already treats as
//!   "connect directly". The result structure is zeroed either way.
//! - `WinHttpCloseHandle` closes a session; anything else is
//!   ERROR_INVALID_HANDLE.
//!
//! Requests (`WinHttpConnect`, `WinHttpOpenRequest`, ...) are not
//! exported. A program that calls one stops at the loader's trap with
//! the function's name, rather than being told a request went out.

#![no_std]
#![allow(non_snake_case)]

use core::ffi::c_void;
use core::sync::atomic::{AtomicBool, Ordering};

#[link(name = "kernel32")]
unsafe extern "system" {
    fn SetLastError(code: u32);
}

const ERROR_INVALID_HANDLE: u32 = 6;
const ERROR_NOT_ENOUGH_MEMORY: u32 = 8;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_WINHTTP_UNABLE_TO_DOWNLOAD_SCRIPT: u32 = 12167;
const ERROR_WINHTTP_AUTODETECTION_FAILED: u32 = 12180;

const WINHTTP_ACCESS_TYPE_DEFAULT_PROXY: u32 = 0;
const WINHTTP_ACCESS_TYPE_NO_PROXY: u32 = 1;
const WINHTTP_ACCESS_TYPE_NAMED_PROXY: u32 = 3;
const WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY: u32 = 4;

const WINHTTP_AUTOPROXY_AUTO_DETECT: u32 = 0x1;
const WINHTTP_AUTOPROXY_CONFIG_URL: u32 = 0x2;

#[unsafe(no_mangle)]
pub extern "system" fn DllMain(_module: *mut c_void, _reason: u32, _reserved: *mut c_void) -> i32 {
    1
}

// ---- sessions ----------------------------------------------------------
//
// A session holds nothing this library reads back yet, so a handle is
// only a slot that is taken. Handles are values in a range of their own
// rather than pointers, so checking one never dereferences what a caller
// passed.

const SESSIONS: usize = 64;
const HANDLE_BASE: usize = 0x5748_0000;
static TAKEN: [AtomicBool; SESSIONS] = [const { AtomicBool::new(false) }; SESSIONS];

fn slot_of(handle: *mut c_void) -> Option<usize> {
    let value = handle as usize;
    if value < HANDLE_BASE || value >= HANDLE_BASE + SESSIONS * 4 || value % 4 != 0 {
        return None;
    }
    let slot = (value - HANDLE_BASE) / 4;
    TAKEN[slot].load(Ordering::Acquire).then_some(slot)
}

fn fail<T>(code: u32, value: T) -> T {
    unsafe { SetLastError(code) };
    value
}

#[unsafe(no_mangle)]
pub extern "system" fn WinHttpOpen(
    _agent: *const u16, access: u32, proxy: *const u16, _bypass: *const u16, _flags: u32,
) -> *mut c_void {
    let null = core::ptr::null_mut();
    match access {
        WINHTTP_ACCESS_TYPE_DEFAULT_PROXY
        | WINHTTP_ACCESS_TYPE_NO_PROXY
        | WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY => {}
        WINHTTP_ACCESS_TYPE_NAMED_PROXY if !proxy.is_null() => {}
        _ => return fail(ERROR_INVALID_PARAMETER, null),
    }
    for (i, taken) in TAKEN.iter().enumerate() {
        if taken.compare_exchange(false, true, Ordering::AcqRel, Ordering::Relaxed).is_ok() {
            return (HANDLE_BASE + i * 4) as *mut c_void;
        }
    }
    fail(ERROR_NOT_ENOUGH_MEMORY, null)
}

#[unsafe(no_mangle)]
pub extern "system" fn WinHttpCloseHandle(handle: *mut c_void) -> i32 {
    match slot_of(handle) {
        Some(slot) => {
            TAKEN[slot].store(false, Ordering::Release);
            1
        }
        None => fail(ERROR_INVALID_HANDLE, 0),
    }
}

/// How long to wait for a name, a connection, a send and an answer, each
/// in milliseconds, or 0 or -1 for ever. They are checked and not kept:
/// nothing here waits for any of the four.
#[unsafe(no_mangle)]
pub extern "system" fn WinHttpSetTimeouts(handle: *mut c_void, resolve: i32, connect: i32, send: i32, receive: i32) -> i32 {
    const ERROR_WINHTTP_INCORRECT_HANDLE_TYPE: u32 = 12018;
    if handle.is_null() {
        return fail(ERROR_WINHTTP_INCORRECT_HANDLE_TYPE, 0);
    }
    if slot_of(handle).is_none() {
        return fail(ERROR_INVALID_HANDLE, 0);
    }
    if [resolve, connect, send, receive].iter().any(|&wait| wait < -1) {
        return fail(ERROR_INVALID_PARAMETER, 0);
    }
    1
}

// ---- proxies: none -----------------------------------------------------

/// WINHTTP_CURRENT_USER_IE_PROXY_CONFIG: a BOOL, padding, three strings.
#[repr(C)]
pub struct IeProxyConfig {
    auto_detect: i32,
    auto_config_url: *mut u16,
    proxy: *mut u16,
    proxy_bypass: *mut u16,
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn WinHttpGetIEProxyConfigForCurrentUser(config: *mut IeProxyConfig) -> i32 {
    if config.is_null() {
        return fail(ERROR_INVALID_PARAMETER, 0);
    }
    unsafe {
        (&raw mut (*config).auto_detect).write_unaligned(0);
        (&raw mut (*config).auto_config_url).write_unaligned(core::ptr::null_mut());
        (&raw mut (*config).proxy).write_unaligned(core::ptr::null_mut());
        (&raw mut (*config).proxy_bypass).write_unaligned(core::ptr::null_mut());
    }
    1
}

/// WINHTTP_AUTOPROXY_OPTIONS, as far as it is read.
#[repr(C)]
pub struct AutoProxyOptions {
    flags: u32,
    auto_detect_flags: u32,
    auto_config_url: *const u16,
}

/// WINHTTP_PROXY_INFO: an access type, padding, two strings.
#[repr(C)]
pub struct ProxyInfo {
    access_type: u32,
    proxy: *mut u16,
    proxy_bypass: *mut u16,
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn WinHttpGetProxyForUrl(
    session: *mut c_void, url: *const u16, options: *const AutoProxyOptions, info: *mut ProxyInfo,
) -> i32 {
    if slot_of(session).is_none() {
        return fail(ERROR_INVALID_HANDLE, 0);
    }
    if url.is_null() || options.is_null() || info.is_null() {
        return fail(ERROR_INVALID_PARAMETER, 0);
    }
    // All 24 bytes, the padding after the access type included, so the
    // caller's structure reads back as zero whichever way it is read.
    for i in 0..3 {
        unsafe { (info as *mut u64).add(i).write_unaligned(0) };
    }
    let flags = unsafe { (&raw const (*options).flags).read_unaligned() };
    let script = unsafe { (&raw const (*options).auto_config_url).read_unaligned() };
    if flags & WINHTTP_AUTOPROXY_AUTO_DETECT != 0 {
        return fail(ERROR_WINHTTP_AUTODETECTION_FAILED, 0);
    }
    if flags & WINHTTP_AUTOPROXY_CONFIG_URL != 0 {
        if script.is_null() {
            return fail(ERROR_INVALID_PARAMETER, 0);
        }
        return fail(ERROR_WINHTTP_UNABLE_TO_DOWNLOAD_SCRIPT, 0);
    }
    fail(ERROR_INVALID_PARAMETER, 0)
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    // An illegal instruction, which the kernel reports with the name of
    // this library and the address, and which ends the program. Spinning
    // here left it running with nothing said.
    unsafe { core::arch::asm!("ud2", options(noreturn)) }
}
