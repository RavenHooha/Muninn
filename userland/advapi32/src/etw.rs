//! Event Tracing for Windows, the provider's half.
//!
//! A provider registers a GUID and writes events; a trace session, if
//! one is listening for that GUID, receives them. Muninn has no trace
//! sessions - nothing could start one - so every provider is in the
//! state it would be in on a Windows machine where no session has
//! enabled it: registration succeeds and hands back a handle, nothing is
//! ever enabled (`EventEnabled` is FALSE, the enable callback is never
//! called), and every write succeeds and goes nowhere, which is what a
//! write to a provider nobody listens to does on Windows too. Nothing
//! here pretends an event was recorded; the success Windows returns for
//! such a write says only that the call was well-formed.
//!
//! What is real: the registrations themselves (`EnumerateTraceGuidsEx`
//! lists them), and the per-thread activity id (`EventActivityIdControl`),
//! kept in the thread block where Windows keeps it, with new ids drawn
//! from the processor's random generator.

use core::ffi::c_void;
use core::sync::atomic::{AtomicU64, Ordering};

use crate::hwrandom;

const ERROR_SUCCESS: u32 = 0;
const ERROR_INVALID_HANDLE: u32 = 6;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
const ERROR_NOT_SUPPORTED: u32 = 50;
const ERROR_GEN_FAILURE: u32 = 31;
const ERROR_NO_SYSTEM_RESOURCES: u32 = 1450;
const ERROR_WMI_GUID_NOT_FOUND: u32 = 4200;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetCurrentProcessId() -> u32;
    fn SetLastError(code: u32);
}

/// Providers registered at once. Windows allows a couple of thousand per
/// process; a program registers a handful.
const PROVIDERS: usize = 256;

/// Each registration: its handle (0 = free) and its GUID in two words.
static HANDLES: [AtomicU64; PROVIDERS] = [const { AtomicU64::new(0) }; PROVIDERS];
static GUIDS: [(AtomicU64, AtomicU64); PROVIDERS] = [const { (AtomicU64::new(0), AtomicU64::new(0)) }; PROVIDERS];
static NEXT: AtomicU64 = AtomicU64::new(1);

unsafe fn guid_words(guid: *const u8) -> (u64, u64) {
    unsafe { ((guid as *const u64).read_unaligned(), (guid.add(8) as *const u64).read_unaligned()) }
}

/// `EventRegister`: a handle for the provider. The enable callback is
/// kept by nobody, because no session will ever call it.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn EventRegister(
    provider: *const u8, _callback: *const c_void, _context: *const c_void, handle: *mut u64,
) -> u32 {
    if provider.is_null() || handle.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let (a, b) = unsafe { guid_words(provider) };
    let h = NEXT.fetch_add(1, Ordering::Relaxed);
    for (i, slot) in HANDLES.iter().enumerate() {
        if slot.compare_exchange(0, u64::MAX, Ordering::AcqRel, Ordering::Relaxed).is_ok() {
            GUIDS[i].0.store(a, Ordering::Relaxed);
            GUIDS[i].1.store(b, Ordering::Relaxed);
            slot.store(h, Ordering::Release);
            unsafe { handle.write_unaligned(h) };
            return ERROR_SUCCESS;
        }
    }
    unsafe { handle.write_unaligned(0) };
    ERROR_NO_SYSTEM_RESOURCES
}

fn registered(h: u64) -> Option<usize> {
    if h == 0 || h == u64::MAX {
        return None;
    }
    HANDLES.iter().position(|s| s.load(Ordering::Acquire) == h)
}

#[unsafe(no_mangle)]
pub extern "win64" fn EventUnregister(handle: u64) -> u32 {
    match registered(handle) {
        Some(i) => {
            HANDLES[i].store(0, Ordering::Release);
            ERROR_SUCCESS
        }
        None => ERROR_INVALID_HANDLE,
    }
}

// ---- the older calls: a provider by its control GUID ---------------------------
//
// What a program wrote against before Windows Vista, and Chromium still
// does. The provider registers a control GUID and a callback; a session
// that enables it calls the callback with a buffer, out of which
// `GetTraceLoggerHandle` reads the session's handle, and events go to
// that handle with `TraceEvent`. No session here, so the callback is
// never called and no program comes by a session's handle honestly. The
// answers are Windows 11's for a provider nobody has enabled.

/// TRACE_GUID_REGISTRATION: an event class, and a handle for it.
#[repr(C)]
pub struct Class {
    guid: *const u8,
    handle: u64,
}

/// A session's handle holds what it was enabled with: its number in the
/// low sixteen bits, the level in the next eight, the flags in the high
/// half. Windows takes one apart without asking whether there is such a
/// session, unless it has neither level nor flags; then the number has
/// to be one there is, and here there is none. 0xFFFF it lets through.
fn level_and_flags(session: u64) -> Option<(u8, u32)> {
    let known = session >> 16 != 0 || session & 0xFFFF == 0xFFFF;
    known.then_some(((session >> 16) as u8, (session >> 32) as u32))
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn RegisterTraceGuidsW(
    callback: *const c_void, _context: *const c_void, control: *const u8, count: u32, classes: *mut Class,
    _image: *const u16, _resource: *const u16, handle: *mut u64,
) -> u32 {
    if callback.is_null() || control.is_null() || handle.is_null() || (count != 0 && classes.is_null()) {
        return ERROR_INVALID_PARAMETER;
    }
    let mut registration = 0;
    let done = unsafe { EventRegister(control, core::ptr::null(), core::ptr::null(), &mut registration) };
    if done != ERROR_SUCCESS {
        return done;
    }
    unsafe {
        for i in 0..count as usize {
            (&raw mut (*classes.add(i)).handle).write_unaligned(registration);
        }
        handle.write_unaligned(registration);
    }
    ERROR_SUCCESS
}

#[unsafe(no_mangle)]
pub extern "win64" fn UnregisterTraceGuids(handle: u64) -> u32 {
    EventUnregister(handle)
}

/// The session's handle out of the buffer a callback was given: a
/// WNODE_HEADER, forty-eight bytes at least, with the handle in its
/// second eight.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetTraceLoggerHandle(buffer: *const u8) -> u64 {
    const HEADER: u32 = 48;
    const ERROR_BAD_LENGTH: u32 = 24;
    let refused = |code: u32| {
        unsafe { SetLastError(code) };
        u64::MAX
    };
    if buffer.is_null() {
        return refused(ERROR_INVALID_PARAMETER);
    }
    unsafe {
        if (buffer as *const u32).read_unaligned() < HEADER {
            return refused(ERROR_BAD_LENGTH);
        }
        match (buffer.add(8) as *const u64).read_unaligned() {
            0 => 0,
            session if level_and_flags(session).is_none() => refused(ERROR_INVALID_HANDLE),
            session => session,
        }
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetTraceEnableLevel(session: u64) -> u8 {
    level_and_flags(session).map_or_else(
        || {
            unsafe { SetLastError(ERROR_INVALID_HANDLE) };
            0
        },
        |(level, _)| level,
    )
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetTraceEnableFlags(session: u64) -> u32 {
    level_and_flags(session).map_or_else(
        || {
            unsafe { SetLastError(ERROR_INVALID_HANDLE) };
            0
        },
        |(_, flags)| flags,
    )
}

/// An event for a session, and there is no session to have a handle of.
#[unsafe(no_mangle)]
pub extern "win64" fn TraceEvent(_session: u64, header: *const c_void) -> u32 {
    if header.is_null() { ERROR_INVALID_PARAMETER } else { ERROR_INVALID_HANDLE }
}

/// No session has enabled anything.
#[unsafe(no_mangle)]
pub extern "win64" fn EventEnabled(_handle: u64, _descriptor: *const c_void) -> u8 {
    0
}

#[unsafe(no_mangle)]
pub extern "win64" fn EventProviderEnabled(_handle: u64, _level: u8, _keyword: u64) -> u8 {
    0
}

/// A write with no session listening: well-formed, delivered to nobody.
fn write(handle: u64, descriptor: *const c_void) -> u32 {
    if descriptor.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if registered(handle).is_none() {
        return ERROR_INVALID_HANDLE;
    }
    ERROR_SUCCESS
}

#[unsafe(no_mangle)]
pub extern "win64" fn EventWrite(handle: u64, descriptor: *const c_void, _count: u32, _data: *const c_void) -> u32 {
    write(handle, descriptor)
}

#[unsafe(no_mangle)]
pub extern "win64" fn EventWriteTransfer(
    handle: u64, descriptor: *const c_void, _activity: *const u8, _related: *const u8,
    _count: u32, _data: *const c_void,
) -> u32 {
    write(handle, descriptor)
}

#[unsafe(no_mangle)]
pub extern "win64" fn EventWriteEx(
    handle: u64, descriptor: *const c_void, _filter: u64, _flags: u32,
    _activity: *const u8, _related: *const u8, _count: u32, _data: *const c_void,
) -> u32 {
    write(handle, descriptor)
}

#[unsafe(no_mangle)]
pub extern "win64" fn EventWriteString(handle: u64, _level: u8, _keyword: u64, text: *const u16) -> u32 {
    if text.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if registered(handle).is_none() {
        return ERROR_INVALID_HANDLE;
    }
    ERROR_SUCCESS
}

/// `EventSetInformation`: the provider's traits and the like. The
/// classes Windows defines are accepted (there is nothing to apply them
/// to); others are ERROR_NOT_SUPPORTED, as Windows answers.
#[unsafe(no_mangle)]
pub extern "win64" fn EventSetInformation(handle: u64, class: u32, info: *const c_void, length: u32) -> u32 {
    if registered(handle).is_none() {
        return ERROR_INVALID_HANDLE;
    }
    match class {
        // EventProviderBinaryTrackInfo, EventProviderSetReserved1,
        // EventProviderSetTraits, EventProviderUseDescriptorType.
        0..=3 => {
            if info.is_null() && length != 0 {
                ERROR_INVALID_PARAMETER
            } else {
                ERROR_SUCCESS
            }
        }
        _ => ERROR_NOT_SUPPORTED,
    }
}

// ---- activity ids -------------------------------------------------------------

/// Where Windows keeps the thread's activity id in its thread block.
const TEB_ACTIVITY_ID: usize = 0x1710;

fn teb() -> *mut u8 {
    let at: u64;
    unsafe {
        core::arch::asm!("mov {}, gs:[0x30]", out(reg) at, options(nostack, readonly, preserves_flags));
    }
    at as *mut u8
}

fn current() -> [u8; 16] {
    let mut id = [0u8; 16];
    unsafe { core::ptr::copy_nonoverlapping(teb().add(TEB_ACTIVITY_ID), id.as_mut_ptr(), 16) };
    id
}

fn set_current(id: &[u8; 16]) {
    unsafe { core::ptr::copy_nonoverlapping(id.as_ptr(), teb().add(TEB_ACTIVITY_ID), 16) };
}

/// A new activity id: random, marked as a version 4 GUID. None when the
/// processor has no generator - an id that only looked unique would
/// merge two activities in whatever reads them.
fn fresh() -> Option<[u8; 16]> {
    let mut id = [0u8; 16];
    if !unsafe { hwrandom::fill(id.as_mut_ptr(), 16) } {
        return None;
    }
    id[7] = (id[7] & 0x0F) | 0x40;
    id[8] = (id[8] & 0x3F) | 0x80;
    Some(id)
}

/// `EventActivityIdControl`: get, set, create, swap, or create and swap
/// the calling thread's activity id.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn EventActivityIdControl(code: u32, activity: *mut u8) -> u32 {
    const GET_ID: u32 = 1;
    const SET_ID: u32 = 2;
    const CREATE_ID: u32 = 3;
    const GET_SET_ID: u32 = 4;
    const CREATE_SET_ID: u32 = 5;
    if activity.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let given = || {
        let mut id = [0u8; 16];
        unsafe { core::ptr::copy_nonoverlapping(activity, id.as_mut_ptr(), 16) };
        id
    };
    let put = |id: &[u8; 16]| unsafe { core::ptr::copy_nonoverlapping(id.as_ptr(), activity, 16) };
    match code {
        GET_ID => put(&current()),
        SET_ID => set_current(&given()),
        CREATE_ID => match fresh() {
            Some(id) => put(&id),
            None => {
                put(&[0; 16]);
                return ERROR_GEN_FAILURE;
            }
        },
        GET_SET_ID => {
            let was = current();
            set_current(&given());
            put(&was);
        }
        CREATE_SET_ID => {
            let Some(id) = fresh() else {
                return ERROR_GEN_FAILURE;
            };
            let was = current();
            set_current(&id);
            put(&was);
        }
        _ => return ERROR_INVALID_PARAMETER,
    }
    ERROR_SUCCESS
}

/// `EnumerateTraceGuidsEx`: the providers registered (TraceGuidQueryList)
/// - this process's, the only ones there are - and one provider's
/// instances (TraceGuidQueryInfo): one, enabled by no session.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn EnumerateTraceGuidsEx(
    class: u32, input: *const u8, input_size: u32, out: *mut u8, out_size: u32, returned: *mut u32,
) -> u32 {
    const QUERY_LIST: u32 = 0;
    const QUERY_INFO: u32 = 1;
    if returned.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    match class {
        QUERY_LIST => {
            // Each GUID once, however many times it was registered: a
            // registration counts if no earlier live one has its GUID.
            let live = |i: usize| {
                let v = HANDLES[i].load(Ordering::Acquire);
                v != 0 && v != u64::MAX
            };
            let guid = |i: usize| (GUIDS[i].0.load(Ordering::Relaxed), GUIDS[i].1.load(Ordering::Relaxed));
            let first = |i: usize| live(i) && !(0..i).any(|j| live(j) && guid(j) == guid(i));
            let n = (0..PROVIDERS).filter(|&i| first(i)).count();
            let need = (n * 16) as u32;
            unsafe { returned.write_unaligned(need) };
            if out_size < need || (out.is_null() && need > 0) {
                return ERROR_INSUFFICIENT_BUFFER;
            }
            let mut k = 0;
            for i in (0..PROVIDERS).filter(|&i| first(i)).take(n) {
                let (a, b) = guid(i);
                unsafe {
                    (out.add(k * 16) as *mut u64).write_unaligned(a);
                    (out.add(k * 16 + 8) as *mut u64).write_unaligned(b);
                }
                k += 1;
            }
            ERROR_SUCCESS
        }
        QUERY_INFO => {
            if input.is_null() || input_size < 16 {
                return ERROR_INVALID_PARAMETER;
            }
            let g = unsafe { guid_words(input) };
            let known = HANDLES.iter().enumerate().any(|(i, h)| {
                let v = h.load(Ordering::Acquire);
                v != 0 && v != u64::MAX
                    && (GUIDS[i].0.load(Ordering::Relaxed), GUIDS[i].1.load(Ordering::Relaxed)) == g
            });
            if !known {
                return ERROR_WMI_GUID_NOT_FOUND;
            }
            // TRACE_GUID_INFO (instance count, reserved), then one
            // TRACE_PROVIDER_INSTANCE_INFO (next offset, enable count,
            // process id, flags) with no TRACE_ENABLE_INFO after it.
            let need = 8 + 16;
            unsafe { returned.write_unaligned(need) };
            if out.is_null() || out_size < need {
                return ERROR_INSUFFICIENT_BUFFER;
            }
            let words = [1u32, 0, 0, 0, unsafe { GetCurrentProcessId() }, 0];
            for (i, w) in words.iter().enumerate() {
                unsafe { (out.add(i * 4) as *mut u32).write_unaligned(*w) };
            }
            ERROR_SUCCESS
        }
        _ => ERROR_INVALID_PARAMETER,
    }
}
