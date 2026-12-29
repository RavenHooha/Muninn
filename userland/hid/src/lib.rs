//! `hid.dll`: the HID class driver's user-mode half, on a machine with no
//! HID devices open to programs.
//!
//! Unity imports 14 functions from here (read off UnityPlayer.dll's
//! import table) for gamepads and joysticks it does not know by name. It
//! finds them by walking the HID interface class through setupapi, opens
//! each with `CreateFile`, and only then calls the `HidD_*` and `HidP_*`
//! functions on the handle and on the "preparsed data" read from it.
//! Muninn's setupapi reports every class empty, so on this system the
//! walk finds nothing and these are never reached with a real device.
//! They still have to answer correctly when called:
//!
//! - `HidD_GetHidGuid` is real: it writes GUID_DEVINTERFACE_HID,
//!   {4D1E55B2-F16F-11CF-88CB-001111000030}, the class a caller then asks
//!   setupapi for. It is a constant, the same on every machine.
//! - Every `HidD_*` that takes a device handle returns FALSE. No HID
//!   device can be opened here, so whatever handle arrives is not one:
//!   NULL and INVALID_HANDLE_VALUE are ERROR_INVALID_HANDLE, and any
//!   other handle is ERROR_INVALID_FUNCTION - what Windows says when the
//!   HID requests these make are sent to something that is not a HID
//!   device.
//! - `HidD_GetPreparsedData` also clears its out-pointer, and
//!   `HidD_FreePreparsedData` returns FALSE: this library never handed any
//!   out, so there is nothing to free.
//! - Every `HidP_*` returns HIDP_STATUS_INVALID_PREPARSED_DATA
//!   (0xC0110001), Microsoft's documented answer for preparsed data that
//!   is not valid - which is all of it, since none was ever made here.
//!   `HidP_MaxDataListLength` returns 0, which its documentation gives
//!   for the same case.

#![no_std]
#![allow(non_snake_case)]

use core::ffi::c_void;

type Handle = *mut c_void;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn SetLastError(code: u32);
}

const ERROR_INVALID_FUNCTION: u32 = 1;
const ERROR_INVALID_HANDLE: u32 = 6;
const INVALID_HANDLE_VALUE: Handle = usize::MAX as Handle;
const HIDP_STATUS_INVALID_PREPARSED_DATA: i32 = 0xC011_0001u32 as i32;

/// GUID_DEVINTERFACE_HID: Data1, Data2, Data3, then the eight bytes.
const HID_GUID: (u32, u16, u16, [u8; 8]) =
    (0x4D1E_55B2, 0xF16F, 0x11CF, [0x88, 0xCB, 0x00, 0x11, 0x11, 0x00, 0x00, 0x30]);

#[unsafe(no_mangle)]
pub extern "system" fn DllMain(_module: *mut c_void, _reason: u32, _reserved: *mut c_void) -> i32 {
    1
}

/// FALSE, with the error for a handle that cannot be a HID device's.
fn not_a_device(handle: Handle) -> u8 {
    let code = if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        ERROR_INVALID_HANDLE
    } else {
        ERROR_INVALID_FUNCTION
    };
    unsafe { SetLastError(code) };
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn HidD_GetHidGuid(guid: *mut u8) {
    if guid.is_null() {
        return;
    }
    let (a, b, c, d) = HID_GUID;
    let mut bytes = [0u8; 16];
    bytes[0..4].copy_from_slice(&a.to_le_bytes());
    bytes[4..6].copy_from_slice(&b.to_le_bytes());
    bytes[6..8].copy_from_slice(&c.to_le_bytes());
    bytes[8..16].copy_from_slice(&d);
    for (i, byte) in bytes.iter().enumerate() {
        unsafe { guid.add(i).write_volatile(*byte) };
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn HidD_GetAttributes(device: Handle, _attributes: *mut c_void) -> u8 {
    not_a_device(device)
}

#[unsafe(no_mangle)]
pub extern "system" fn HidD_GetPreparsedData(device: Handle, data: *mut *mut c_void) -> u8 {
    if !data.is_null() {
        unsafe { data.write_unaligned(core::ptr::null_mut()) };
    }
    not_a_device(device)
}

#[unsafe(no_mangle)]
pub extern "system" fn HidD_FreePreparsedData(_data: *mut c_void) -> u8 {
    0
}

#[unsafe(no_mangle)]
pub extern "system" fn HidD_GetManufacturerString(device: Handle, _buffer: *mut c_void, _length: u32) -> u8 {
    not_a_device(device)
}

#[unsafe(no_mangle)]
pub extern "system" fn HidD_GetProductString(device: Handle, _buffer: *mut c_void, _length: u32) -> u8 {
    not_a_device(device)
}

#[unsafe(no_mangle)]
pub extern "system" fn HidD_GetSerialNumberString(device: Handle, _buffer: *mut c_void, _length: u32) -> u8 {
    not_a_device(device)
}

#[unsafe(no_mangle)]
pub extern "system" fn HidP_GetCaps(_data: *mut c_void, _caps: *mut c_void) -> i32 {
    HIDP_STATUS_INVALID_PREPARSED_DATA
}

#[unsafe(no_mangle)]
pub extern "system" fn HidP_GetButtonCaps(
    _kind: u32, _caps: *mut c_void, _length: *mut u16, _data: *mut c_void,
) -> i32 {
    HIDP_STATUS_INVALID_PREPARSED_DATA
}

#[unsafe(no_mangle)]
pub extern "system" fn HidP_GetValueCaps(
    _kind: u32, _caps: *mut c_void, _length: *mut u16, _data: *mut c_void,
) -> i32 {
    HIDP_STATUS_INVALID_PREPARSED_DATA
}

#[unsafe(no_mangle)]
pub extern "system" fn HidP_GetData(
    _kind: u32, _list: *mut c_void, _length: *mut u32, _data: *mut c_void,
    _report: *mut u8, _report_length: u32,
) -> i32 {
    HIDP_STATUS_INVALID_PREPARSED_DATA
}

#[unsafe(no_mangle)]
pub extern "system" fn HidP_MaxDataListLength(_kind: u32, _data: *mut c_void) -> u32 {
    0
}

#[unsafe(no_mangle)]
pub extern "system" fn HidP_GetLinkCollectionNodes(
    _nodes: *mut c_void, _length: *mut u32, _data: *mut c_void,
) -> i32 {
    HIDP_STATUS_INVALID_PREPARSED_DATA
}

#[unsafe(no_mangle)]
pub extern "system" fn HidP_GetUsageValue(
    _kind: u32, _page: u16, _collection: u16, _usage: u16, _value: *mut u32,
    _data: *mut c_void, _report: *const u8, _report_length: u32,
) -> i32 {
    HIDP_STATUS_INVALID_PREPARSED_DATA
}

#[unsafe(no_mangle)]
pub extern "system" fn HidP_GetScaledUsageValue(
    _kind: u32, _page: u16, _collection: u16, _usage: u16, _value: *mut i32,
    _data: *mut c_void, _report: *const u8, _report_length: u32,
) -> i32 {
    HIDP_STATUS_INVALID_PREPARSED_DATA
}

#[unsafe(no_mangle)]
pub extern "system" fn HidP_GetUsagesEx(
    _kind: u32, _collection: u16, _usages: *mut c_void, _length: *mut u32,
    _data: *mut c_void, _report: *const u8, _report_length: u32,
) -> i32 {
    HIDP_STATUS_INVALID_PREPARSED_DATA
}

#[unsafe(no_mangle)]
pub extern "system" fn HidP_SetUsageValue(
    _kind: u32, _page: u16, _collection: u16, _usage: u16, _value: u32,
    _data: *mut c_void, _report: *mut u8, _report_length: u32,
) -> i32 {
    HIDP_STATUS_INVALID_PREPARSED_DATA
}

#[unsafe(no_mangle)]
pub extern "system" fn HidP_SetUsages(
    _kind: u32, _page: u16, _collection: u16, _usages: *mut u16, _length: *mut u32,
    _data: *mut c_void, _report: *mut u8, _report_length: u32,
) -> i32 {
    HIDP_STATUS_INVALID_PREPARSED_DATA
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    // An illegal instruction, which the kernel reports with the name of
    // this library and the address, and which ends the program. Spinning
    // here left it running with nothing said.
    unsafe { core::arch::asm!("ud2", options(noreturn)) }
}
