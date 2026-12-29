//! `wtsapi32.dll`: sessions, of which there is one - number 1, on the
//! console, with the one user in it, active and never locked.
//!
//! What is so of that session is answered: its number, its name, its
//! user, that it is active and not remote. What Windows would know from a
//! remote desktop client (its address, its build, its display) or from
//! records nobody keeps here (what was sent, when the user logged on) is
//! ERROR_NOT_SUPPORTED; in WTSSessionInfoEx, where those have a place
//! beside the rest, they are 0, which there means not known.
//!
//! A window can register to hear of changes to the session. That is kept
//! and counted, and no message follows, because nothing here locks,
//! leaves or joins it.

#![no_std]
#![allow(non_snake_case)]

extern crate alloc;

#[path = "../../common/bare.rs"]
mod bare;
#[path = "../../common/heap.rs"]
mod heap;

use alloc::vec::Vec;
use core::ffi::c_void;

type Handle = *mut c_void;

const FALSE: i32 = 0;
const TRUE: i32 = 1;

const ERROR_FILE_NOT_FOUND: u32 = 2;
const ERROR_INVALID_HANDLE: u32 = 6;
const ERROR_NOT_ENOUGH_MEMORY: u32 = 8;
const ERROR_NOT_SUPPORTED: u32 = 50;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_INVALID_USER_BUFFER: u32 = 1784;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn SetLastError(code: u32);
    fn GetProcessHeap() -> Handle;
    fn HeapAlloc(heap: Handle, flags: u32, bytes: usize) -> *mut c_void;
    fn HeapFree(heap: Handle, flags: u32, at: *mut c_void) -> i32;
    fn WTSGetActiveConsoleSessionId() -> u32;
    fn GetComputerNameW(name: *mut u16, room: *mut u32) -> i32;
    fn GetSystemTimeAsFileTime(out: *mut u64);
    fn AcquireSRWLockExclusive(lock: *mut usize);
    fn ReleaseSRWLockExclusive(lock: *mut usize);
}

#[link(name = "advapi32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetUserNameW(name: *mut u16, room: *mut u32) -> i32;
}

#[link(name = "user32", kind = "raw-dylib")]
unsafe extern "system" {
    fn IsWindow(window: Handle) -> i32;
}

fn refuse(error: u32) -> i32 {
    unsafe { SetLastError(error) };
    FALSE
}

const STATION: &[u8] = b"Console";

/// A name from one of the calls that give one, without its NUL; empty if
/// the call fails.
fn name<const N: usize>(call: unsafe extern "system" fn(*mut u16, *mut u32) -> i32) -> [u16; N] {
    let mut name = [0u16; N];
    let mut long = [0u16; 257];
    let mut room = long.len() as u32;
    if unsafe { call(long.as_mut_ptr(), &mut room) } != 0 {
        for (to, from) in name[..N - 1].iter_mut().zip(long) {
            if from == 0 {
                break;
            }
            *to = from;
        }
    }
    name
}

/// WTSINFOEXW with its first level, which is all there is.
#[repr(C)]
struct SessionInfo {
    level: u32,
    gap: u32,
    session: u32,
    state: u32,
    flags: u32,
    station: [u16; 33],
    user: [u16; 21],
    domain: [u16; 18],
    gap_too: u32,
    /// When the user logged on, connected, disconnected and last did
    /// something; and now.
    times: [u64; 5],
    traffic: [u32; 6],
}

const _: () = assert!(size_of::<SessionInfo>() == 232 && core::mem::offset_of!(SessionInfo, times) == 168);

fn session_info(session: u32) -> SessionInfo {
    const WTS_SESSIONSTATE_UNLOCK: u32 = 1;
    let mut now = 0;
    unsafe { GetSystemTimeAsFileTime(&mut now) };
    let mut station = [0u16; 33];
    for (to, &from) in station.iter_mut().zip(STATION) {
        *to = from as u16;
    }
    SessionInfo {
        level: 1, gap: 0, session, state: WTS_ACTIVE, flags: WTS_SESSIONSTATE_UNLOCK, station,
        user: name(GetUserNameW), domain: name(GetComputerNameW), gap_too: 0, times: [0, 0, 0, 0, now],
        traffic: [0; 6],
    }
}

const WTS_ACTIVE: u32 = 0;

/// Gives a copy of the bytes, for `WTSFreeMemory`.
unsafe fn give(bytes: &[u8], out: *mut *mut c_void, size: *mut u32) -> i32 {
    unsafe {
        let at = HeapAlloc(GetProcessHeap(), 0, bytes.len()) as *mut u8;
        if at.is_null() {
            return refuse(ERROR_NOT_ENOUGH_MEMORY);
        }
        core::ptr::copy_nonoverlapping(bytes.as_ptr(), at, bytes.len());
        out.write_unaligned(at as *mut c_void);
        size.write_unaligned(bytes.len() as u32);
        TRUE
    }
}

fn bytes<T>(value: &T) -> &[u8] {
    unsafe { core::slice::from_raw_parts(value as *const T as *const u8, size_of::<T>()) }
}

/// A name as far as its NUL, and that.
fn wide(name: &[u16]) -> &[u8] {
    let n = name.iter().position(|&c| c == 0).map_or(name.len(), |n| n + 1);
    unsafe { core::slice::from_raw_parts(name.as_ptr() as *const u8, n * 2) }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn WTSQuerySessionInformationW(
    server: Handle, session: u32, class: u32, out: *mut *mut c_void, size: *mut u32,
) -> i32 {
    const WTS_CURRENT_SESSION: u32 = u32::MAX;
    /// The last of WTS_INFO_CLASS.
    const LAST: u32 = 30;
    unsafe {
        if out.is_null() || size.is_null() {
            return refuse(ERROR_INVALID_USER_BUFFER);
        }
        if !server.is_null() {
            // The handle of another machine; none can be opened.
            return refuse(ERROR_INVALID_HANDLE);
        }
        if class > LAST {
            return refuse(ERROR_INVALID_PARAMETER);
        }
        let own = WTSGetActiveConsoleSessionId();
        if session != WTS_CURRENT_SESSION && session != own {
            return refuse(ERROR_FILE_NOT_FOUND);
        }
        match class {
            // WTSSessionId, WTSUserName, WTSWinStationName, WTSDomainName
            // (the machine's own name, as there is no domain) and
            // WTSConnectState.
            4 => give(bytes(&own), out, size),
            5 => give(wide(&name::<257>(GetUserNameW)), out, size),
            6 => {
                let info = session_info(own);
                give(wide(&info.station), out, size)
            }
            7 => give(wide(&name::<257>(GetComputerNameW)), out, size),
            8 => give(bytes(&WTS_ACTIVE), out, size),
            // WTSClientProtocolType: 0 is the console.
            16 => give(bytes(&0u16), out, size),
            // WTSSessionInfoEx.
            25 => give(bytes(&session_info(own)), out, size),
            // WTSIsRemoteSession.
            29 => give(&[0], out, size),
            _ => refuse(ERROR_NOT_SUPPORTED),
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn WTSFreeMemory(at: *mut c_void) {
    if !at.is_null() {
        unsafe { HeapFree(GetProcessHeap(), 0, at) };
    }
}

static mut LOCK: usize = 0;
/// The windows that have registered, once for each time they did.
static mut WINDOWS: Vec<usize> = Vec::new();

fn with<R>(what: impl FnOnce(&mut Vec<usize>) -> R) -> R {
    unsafe {
        AcquireSRWLockExclusive(&raw mut LOCK);
        let result = what(&mut *&raw mut WINDOWS);
        ReleaseSRWLockExclusive(&raw mut LOCK);
        result
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn WTSRegisterSessionNotification(window: Handle, flags: u32) -> i32 {
    const NOTIFY_FOR_ALL_SESSIONS: u32 = 1;
    if flags > NOTIFY_FOR_ALL_SESSIONS || unsafe { IsWindow(window) } == 0 {
        return refuse(ERROR_INVALID_PARAMETER);
    }
    let kept = with(|windows| {
        // Those that are gone need not be kept.
        windows.retain(|&w| unsafe { IsWindow(w as Handle) } != 0);
        let room = windows.try_reserve(1).is_ok();
        if room {
            windows.push(window as usize);
        }
        room
    });
    if kept { TRUE } else { refuse(ERROR_NOT_ENOUGH_MEMORY) }
}

#[unsafe(no_mangle)]
pub extern "system" fn WTSUnRegisterSessionNotification(window: Handle) -> i32 {
    if unsafe { IsWindow(window) } == 0 {
        return refuse(ERROR_INVALID_PARAMETER);
    }
    let found = with(|windows| match windows.iter().position(|&w| w == window as usize) {
        Some(at) => {
            windows.swap_remove(at);
            true
        }
        None => false,
    });
    if found { TRUE } else { refuse(ERROR_FILE_NOT_FOUND) }
}
