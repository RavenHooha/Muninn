//! `wevtapi.dll`: Windows' event log, on a system that keeps none.
//!
//! Muninn's log is a file of text, not events by channel, so a question put
//! to the log is answered as Windows answers with its log service stopped:
//! RPC_S_SERVER_UNAVAILABLE. Chromium asks whether the machine went down in
//! the session before, when that ended badly. No query can be made, so a
//! handle to one is never right.

#![no_std]
#![allow(non_snake_case)]

#[path = "../../common/bare.rs"]
mod bare;

use core::ffi::c_void;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn SetLastError(code: u32);
}

const ERROR_INVALID_HANDLE: u32 = 6;
const ERROR_INVALID_PARAMETER: u32 = 87;
const RPC_S_SERVER_UNAVAILABLE: u32 = 1722;

type Handle = *mut c_void;

fn refuse(error: u32) -> i32 {
    unsafe { SetLastError(error) };
    0
}

#[unsafe(no_mangle)]
pub extern "system" fn EvtQuery(_session: Handle, _path: *const u16, _query: *const u16, _flags: u32) -> Handle {
    refuse(RPC_S_SERVER_UNAVAILABLE);
    core::ptr::null_mut()
}

#[unsafe(no_mangle)]
pub extern "system" fn EvtCreateRenderContext(_count: u32, _paths: *const *const u16, _flags: u32) -> Handle {
    refuse(RPC_S_SERVER_UNAVAILABLE);
    core::ptr::null_mut()
}

#[unsafe(no_mangle)]
pub extern "system" fn EvtNext(
    _results: Handle, _room: u32, events: *mut Handle, _timeout: u32, _flags: u32, _returned: *mut u32,
) -> i32 {
    refuse(if events.is_null() { ERROR_INVALID_PARAMETER } else { ERROR_INVALID_HANDLE })
}

#[unsafe(no_mangle)]
pub extern "system" fn EvtRender(
    _context: Handle, fragment: Handle, _flags: u32, _room: u32, _buffer: *mut c_void, _used: *mut u32,
    _count: *mut u32,
) -> i32 {
    refuse(if fragment.is_null() { ERROR_INVALID_PARAMETER } else { ERROR_INVALID_HANDLE })
}

#[unsafe(no_mangle)]
pub extern "system" fn EvtClose(_object: Handle) -> i32 {
    refuse(ERROR_INVALID_HANDLE)
}
