//! `bthprops.cpl`: Bluetooth, on a system that drives no radio.
//!
//! Looking for a radio finds none, which is how a machine without one
//! answers: NULL and ERROR_NO_MORE_ITEMS. Everything done to a radio or a
//! device needs a handle that looking would have given.
//!
//! The two calls that read a service discovery record (`sdp.rs`) work on
//! bytes the program has and need no radio; they are real.

#![no_std]
#![allow(non_snake_case)]

#[path = "../../common/bare.rs"]
mod bare;
mod sdp;

use core::ffi::c_void;

type Handle = *mut c_void;

const FALSE: i32 = 0;
const ERROR_INVALID_HANDLE: u32 = 6;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_NO_MORE_ITEMS: u32 = 259;
const ERROR_REVISION_MISMATCH: u32 = 1306;

/// BLUETOOTH_FIND_RADIO_PARAMS, BLUETOOTH_DEVICE_SEARCH_PARAMS and
/// BLUETOOTH_DEVICE_INFO start with their own size.
const FIND_RADIO: u32 = 4;
const DEVICE_SEARCH: u32 = 40;
const DEVICE_INFO: u32 = 560;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn SetLastError(code: u32);
}

fn refuse(error: u32) -> i32 {
    unsafe { SetLastError(error) };
    FALSE
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn BluetoothFindFirstRadio(parameters: *const u32, radio: *mut Handle) -> Handle {
    unsafe {
        if parameters.is_null() || radio.is_null() {
            refuse(ERROR_INVALID_PARAMETER);
        } else if parameters.read_unaligned() != FIND_RADIO {
            refuse(ERROR_REVISION_MISMATCH);
        } else {
            radio.write_unaligned(core::ptr::null_mut());
            refuse(ERROR_NO_MORE_ITEMS);
        }
    }
    core::ptr::null_mut()
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn BluetoothFindFirstDevice(search: *const u32, device: *mut u32) -> Handle {
    unsafe {
        if search.is_null() || device.is_null() {
            refuse(ERROR_INVALID_PARAMETER);
        } else if search.read_unaligned() != DEVICE_SEARCH || device.read_unaligned() != DEVICE_INFO {
            refuse(ERROR_REVISION_MISMATCH);
        } else {
            refuse(ERROR_NO_MORE_ITEMS);
        }
    }
    core::ptr::null_mut()
}

#[unsafe(no_mangle)]
pub extern "system" fn BluetoothFindNextDevice(_find: Handle, _device: *mut u32) -> i32 {
    refuse(ERROR_INVALID_HANDLE)
}

#[unsafe(no_mangle)]
pub extern "system" fn BluetoothFindRadioClose(_find: Handle) -> i32 {
    refuse(ERROR_INVALID_HANDLE)
}

#[unsafe(no_mangle)]
pub extern "system" fn BluetoothFindDeviceClose(_find: Handle) -> i32 {
    refuse(ERROR_INVALID_HANDLE)
}

/// This one returns its error.
#[unsafe(no_mangle)]
pub extern "system" fn BluetoothGetRadioInfo(radio: Handle, info: *mut c_void) -> u32 {
    if radio.is_null() || info.is_null() { ERROR_INVALID_PARAMETER } else { ERROR_INVALID_HANDLE }
}

/// With no radio named, these ask of any there is. There is none.
#[unsafe(no_mangle)]
pub extern "system" fn BluetoothIsConnectable(_radio: Handle) -> i32 {
    refuse(ERROR_INVALID_HANDLE)
}

#[unsafe(no_mangle)]
pub extern "system" fn BluetoothEnableDiscovery(_radio: Handle, _enabled: i32) -> i32 {
    refuse(ERROR_INVALID_HANDLE)
}

#[unsafe(no_mangle)]
pub extern "system" fn BluetoothEnableIncomingConnections(_radio: Handle, _enabled: i32) -> i32 {
    refuse(ERROR_INVALID_HANDLE)
}
