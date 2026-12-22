//! `setupapi.dll`: the device installer's view of the device tree,
//! which this machine does not keep.
//!
//! DXVK's dxgi.dll and d3d11.dll import four functions from here
//! (`SetupDiGetClassDevsW`, `SetupDiEnumDeviceInterfaces`,
//! `SetupDiGetDeviceInterfaceDetailW`, `SetupDiOpenDevRegKey` - read off
//! their import tables). They walk the monitor interface class to find
//! each monitor's registry key and read its EDID out of it, for the
//! panel's name and its HDR metadata. Muninn has no device tree that
//! names monitors, so the truthful answer is an empty class: a device
//! information set with nothing in it.
//!
//! That is a state Windows itself produces - a class with no devices
//! present, or a machine whose monitors are all unplugged - so a caller
//! takes a path its author already wrote. DXVK reports the output with no
//! EDID and no HDR capabilities. Behaviour from Microsoft's
//! documentation of each function:
//!
//! - `SetupDiGetClassDevsW` returns a handle to a device information set
//!   "that contains all installed devices that matched the supplied
//!   parameters" - here, none - and INVALID_HANDLE_VALUE only on
//!   failure.
//! - `SetupDiEnumDeviceInterfaces` returns FALSE and sets
//!   ERROR_NO_MORE_ITEMS when the index is past the last interface; in
//!   an empty set, index 0 is.
//! - `SetupDiDestroyDeviceInfoList` frees the set and returns TRUE.
//!
//! The two that take an interface or device from the set cannot be
//! handed a real one, because the set is empty; they fail with
//! ERROR_INVALID_PARAMETER, saying the data does not name anything in
//! the set.
//!
//! Any other handle is not a set this library gave out:
//! ERROR_INVALID_HANDLE.

#![no_std]
#![allow(non_snake_case)]

use core::ffi::c_void;

type Handle = *mut c_void;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn SetLastError(code: u32);
}

const ERROR_INVALID_HANDLE: u32 = 6;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_NO_MORE_ITEMS: u32 = 259;
const INVALID_HANDLE_VALUE: Handle = usize::MAX as Handle;

/// The one device information set this library hands out: empty, so
/// every caller can share it. Its address is the handle, which keeps
/// it distinct from null and from INVALID_HANDLE_VALUE.
static EMPTY_SET: u8 = 0;

fn empty_set() -> Handle {
    &EMPTY_SET as *const u8 as Handle
}

fn fail<T>(code: u32, value: T) -> T {
    unsafe { SetLastError(code) };
    value
}

#[unsafe(no_mangle)]
pub extern "system" fn DllMain(_module: Handle, _reason: u32, _reserved: *mut c_void) -> i32 {
    1
}

#[unsafe(no_mangle)]
pub extern "system" fn SetupDiGetClassDevsW(
    _class: *const c_void, _enumerator: *const u16, _parent: Handle, _flags: u32,
) -> Handle {
    empty_set()
}

#[unsafe(no_mangle)]
pub extern "system" fn SetupDiGetClassDevsA(
    _class: *const c_void, _enumerator: *const u8, _parent: Handle, _flags: u32,
) -> Handle {
    empty_set()
}

#[unsafe(no_mangle)]
pub extern "system" fn SetupDiEnumDeviceInterfaces(
    set: Handle, _device: *mut c_void, _class: *const c_void, _index: u32, _data: *mut c_void,
) -> i32 {
    if set != empty_set() {
        return fail(ERROR_INVALID_HANDLE, 0);
    }
    fail(ERROR_NO_MORE_ITEMS, 0)
}

#[unsafe(no_mangle)]
pub extern "system" fn SetupDiEnumDeviceInfo(set: Handle, _index: u32, _data: *mut c_void) -> i32 {
    if set != empty_set() {
        return fail(ERROR_INVALID_HANDLE, 0);
    }
    fail(ERROR_NO_MORE_ITEMS, 0)
}

#[unsafe(no_mangle)]
pub extern "system" fn SetupDiGetDeviceInterfaceDetailW(
    set: Handle, _interface: *mut c_void, _detail: *mut c_void, _size: u32,
    _required: *mut u32, _device: *mut c_void,
) -> i32 {
    if set != empty_set() {
        return fail(ERROR_INVALID_HANDLE, 0);
    }
    fail(ERROR_INVALID_PARAMETER, 0)
}

#[unsafe(no_mangle)]
pub extern "system" fn SetupDiOpenDevRegKey(
    set: Handle, _device: *mut c_void, _scope: u32, _profile: u32, _kind: u32, _access: u32,
) -> Handle {
    if set != empty_set() {
        return fail(ERROR_INVALID_HANDLE, INVALID_HANDLE_VALUE);
    }
    fail(ERROR_INVALID_PARAMETER, INVALID_HANDLE_VALUE)
}

#[unsafe(no_mangle)]
pub extern "system" fn SetupDiDestroyDeviceInfoList(set: Handle) -> i32 {
    if set != empty_set() {
        return fail(ERROR_INVALID_HANDLE, 0);
    }
    1
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {
        core::hint::spin_loop();
    }
}
