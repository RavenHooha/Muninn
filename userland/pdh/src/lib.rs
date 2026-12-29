//! `pdh.dll`: performance counters, of which Muninn publishes none.
//!
//! A query can be opened and closed; it is a list of counters, and is as
//! good empty as full. What cannot be done is to put one on it: no object
//! has counters here, so a path that is one is answered with
//! PDH_CSTATUS_NO_OBJECT, as Windows answers for an object it does not
//! know, and one that is not with PDH_CSTATUS_BAD_COUNTERNAME. Collecting a
//! query with nothing on it is PDH_NO_DATA.

#![no_std]
#![allow(non_snake_case)]

#[path = "../../common/bare.rs"]
mod bare;

use core::ffi::c_void;

type Handle = *mut c_void;

const ERROR_SUCCESS: u32 = 0;
const PDH_CSTATUS_NO_MACHINE: u32 = 0x8000_07D0;
const PDH_NO_DATA: u32 = 0x8000_07D5;
const PDH_MEMORY_ALLOCATION_FAILURE: u32 = 0xC000_0BBB;
const PDH_CSTATUS_NO_OBJECT: u32 = 0xC000_0BB8;
const PDH_INVALID_HANDLE: u32 = 0xC000_0BBC;
const PDH_INVALID_ARGUMENT: u32 = 0xC000_0BBD;
const PDH_CSTATUS_BAD_COUNTERNAME: u32 = 0xC000_0BC0;
const PDH_FILE_NOT_FOUND: u32 = 0xC000_0BD1;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetProcessHeap() -> Handle;
    fn HeapAlloc(heap: Handle, flags: u32, bytes: usize) -> *mut c_void;
    fn HeapFree(heap: Handle, flags: u32, at: *mut c_void) -> i32;
    fn AcquireSRWLockExclusive(lock: *mut usize);
    fn ReleaseSRWLockExclusive(lock: *mut usize);
}

/// The open queries, each pointing at the next, so that a handle is
/// looked for and never followed.
#[repr(C)]
struct Query {
    next: *mut Query,
}

static mut LOCK: usize = 0;
static mut QUERIES: *mut Query = core::ptr::null_mut();

/// Runs `what` with the place that points at the query, or with nothing
/// if there is no such query.
fn with<R>(query: Handle, what: impl FnOnce(Option<*mut *mut Query>) -> R) -> R {
    unsafe {
        AcquireSRWLockExclusive(&raw mut LOCK);
        let mut at = &raw mut QUERIES;
        while !(*at).is_null() && *at as Handle != query {
            at = &raw mut (**at).next;
        }
        let result = what(if (*at).is_null() { None } else { Some(at) });
        ReleaseSRWLockExclusive(&raw mut LOCK);
        result
    }
}

/// With a source, a query reads a log file; there is no reader of those.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn PdhOpenQueryW(source: *const u16, _user: usize, out: *mut Handle) -> u32 {
    unsafe {
        if out.is_null() {
            return PDH_INVALID_ARGUMENT;
        }
        if !source.is_null() {
            return PDH_FILE_NOT_FOUND;
        }
        let query = HeapAlloc(GetProcessHeap(), 0, size_of::<Query>()) as *mut Query;
        if query.is_null() {
            return PDH_MEMORY_ALLOCATION_FAILURE;
        }
        AcquireSRWLockExclusive(&raw mut LOCK);
        query.write(Query { next: QUERIES });
        QUERIES = query;
        ReleaseSRWLockExclusive(&raw mut LOCK);
        out.write_unaligned(query as Handle);
        ERROR_SUCCESS
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn PdhCloseQuery(query: Handle) -> u32 {
    with(query, |found| unsafe {
        let Some(at) = found else { return PDH_INVALID_HANDLE };
        let gone = *at;
        *at = (*gone).next;
        HeapFree(GetProcessHeap(), 0, gone as *mut c_void);
        ERROR_SUCCESS
    })
}

/// `\object\counter`, `\object(instance)\counter`, or either after
/// `\\machine`: what is wrong with a path.
unsafe fn path_error(path: *const u16) -> u32 {
    let at = |i: usize| unsafe { path.add(i).read_volatile() };
    const SLASH: u16 = b'\\' as u16;
    if at(0) != SLASH {
        return PDH_CSTATUS_BAD_COUNTERNAME;
    }
    let machine = at(1) == SLASH;
    let mut i = if machine { 2 } else { 1 };
    if machine {
        while at(i) != 0 && at(i) != SLASH {
            i += 1;
        }
        if at(i) == 0 {
            return PDH_CSTATUS_BAD_COUNTERNAME;
        }
        i += 1;
    }
    while at(i) != 0 && at(i) != SLASH {
        // An instance ends the object's name.
        if at(i) == b')' as u16 && at(i + 1) != SLASH {
            return PDH_CSTATUS_BAD_COUNTERNAME;
        }
        i += 1;
    }
    match at(i) {
        0 => PDH_CSTATUS_BAD_COUNTERNAME,
        _ if machine => PDH_CSTATUS_NO_MACHINE,
        _ => PDH_CSTATUS_NO_OBJECT,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn PdhAddEnglishCounterW(
    query: Handle, path: *const u16, _user: usize, counter: *mut Handle,
) -> u32 {
    unsafe {
        if path.is_null() || counter.is_null() {
            return PDH_INVALID_ARGUMENT;
        }
        counter.write_unaligned(core::ptr::null_mut());
        if with(query, |found| found.is_none()) {
            return PDH_INVALID_HANDLE;
        }
        if path.read_unaligned() == 0 { PDH_INVALID_ARGUMENT } else { path_error(path) }
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn PdhCollectQueryData(query: Handle) -> u32 {
    if with(query, |found| found.is_none()) { PDH_INVALID_HANDLE } else { PDH_NO_DATA }
}

/// There is no counter, so no handle is one.
#[unsafe(no_mangle)]
pub extern "system" fn PdhGetFormattedCounterValue(
    _counter: Handle, _format: u32, _kind: *mut u32, _value: *mut c_void,
) -> u32 {
    PDH_INVALID_HANDLE
}
