//! `winusb.dll`: USB devices driven from a program, on a system that
//! gives programs none.
//!
//! A program finds such a device through setupapi, which lists none here,
//! opens it with `CreateFile` and hands the handle to `WinUsb_Initialize`.
//! No handle that can be opened here is a WinUSB device, so that refuses
//! every one: ERROR_INVALID_HANDLE for what is no handle, and for a
//! handle of something else ERROR_ACCESS_DENIED, which is what Windows 11
//! says of a file. Every other call needs what it would have given.

#![no_std]
#![allow(non_snake_case)]

#[path = "../../common/bare.rs"]
mod bare;

use core::ffi::c_void;

type Handle = *mut c_void;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn SetLastError(code: u32);
    fn GetHandleInformation(handle: Handle, flags: *mut u32) -> i32;
}

const FALSE: i32 = 0;
const TRUE: i32 = 1;
const ERROR_ACCESS_DENIED: u32 = 5;
const ERROR_INVALID_HANDLE: u32 = 6;

fn refuse(error: u32) -> i32 {
    unsafe { SetLastError(error) };
    FALSE
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn WinUsb_Initialize(device: Handle, out: *mut Handle) -> i32 {
    unsafe {
        if !out.is_null() {
            out.write_unaligned(core::ptr::null_mut());
        }
        let mut flags = 0;
        let open = !device.is_null() && device as isize != -1 && GetHandleInformation(device, &mut flags) != 0;
        refuse(if open { ERROR_ACCESS_DENIED } else { ERROR_INVALID_HANDLE })
    }
}

/// Nothing to free, which for NULL is a success on Windows too.
#[unsafe(no_mangle)]
pub extern "system" fn WinUsb_Free(interface: Handle) -> i32 {
    if interface.is_null() { TRUE } else { refuse(ERROR_INVALID_HANDLE) }
}

#[unsafe(no_mangle)]
pub extern "system" fn WinUsb_GetAssociatedInterface(_interface: Handle, _index: u8, _out: *mut Handle) -> i32 {
    refuse(ERROR_INVALID_HANDLE)
}

#[unsafe(no_mangle)]
pub extern "system" fn WinUsb_SetCurrentAlternateSetting(_interface: Handle, _setting: u8) -> i32 {
    refuse(ERROR_INVALID_HANDLE)
}

#[unsafe(no_mangle)]
pub extern "system" fn WinUsb_ControlTransfer(
    _interface: Handle, _setup: u64, _buffer: *mut u8, _size: u32, _done: *mut u32, _overlapped: *mut c_void,
) -> i32 {
    refuse(ERROR_INVALID_HANDLE)
}

#[unsafe(no_mangle)]
pub extern "system" fn WinUsb_ReadPipe(
    _interface: Handle, _pipe: u8, _buffer: *mut u8, _size: u32, _done: *mut u32, _overlapped: *mut c_void,
) -> i32 {
    refuse(ERROR_INVALID_HANDLE)
}

#[unsafe(no_mangle)]
pub extern "system" fn WinUsb_WritePipe(
    _interface: Handle, _pipe: u8, _buffer: *const u8, _size: u32, _done: *mut u32, _overlapped: *mut c_void,
) -> i32 {
    refuse(ERROR_INVALID_HANDLE)
}

#[unsafe(no_mangle)]
pub extern "system" fn WinUsb_ResetPipe(_interface: Handle, _pipe: u8) -> i32 {
    refuse(ERROR_INVALID_HANDLE)
}

#[unsafe(no_mangle)]
pub extern "system" fn WinUsb_GetOverlappedResult(
    _interface: Handle, _overlapped: *mut c_void, _done: *mut u32, _wait: i32,
) -> i32 {
    refuse(ERROR_INVALID_HANDLE)
}
