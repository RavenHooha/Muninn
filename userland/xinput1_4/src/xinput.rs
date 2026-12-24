//! XInput, on a machine with no controller connected.
//!
//! Shared by `xinput1_4.dll`, `xinput1_3.dll` and `xinput9_1_0.dll`, which
//! are three crates because each numbers its exports differently (their
//! build.rs files pin the numbers) and each has a slightly different set.
//! A Unity player probes for all three and uses whichever loads.
//!
//! Muninn has no XInput device driver, so no controller is ever
//! connected, and every call says so the way XInput says it: a user
//! index 0-3 is ERROR_DEVICE_NOT_CONNECTED (1167); an index past 3, a
//! null pointer or a flag XInput does not have is ERROR_BAD_ARGUMENTS
//! (160). Nothing a caller passes in is written to except where XInput
//! itself writes even for an absent controller (the battery report,
//! which it clears to "disconnected"). Each answer below was read off
//! Windows 11's own `xinput1_4.dll`, `xinput1_3.dll` and
//! `xinput9_1_0.dll` (build 26300) with no controller attached, with one
//! deliberate difference: Windows' xinput1_3 answers `XInputGetKeystroke`
//! for an absent controller with ERROR_SUCCESS, which would have a
//! program read a keystroke that never happened; here, as in xinput1_4,
//! it is ERROR_DEVICE_NOT_CONNECTED.

#![allow(dead_code, non_snake_case)]

use core::ffi::c_void;

const ERROR_BAD_ARGUMENTS: u32 = 160;
const ERROR_DEVICE_NOT_CONNECTED: u32 = 1167;
/// "No keystroke waiting", for a question about every controller at once.
const ERROR_EMPTY: u32 = 4306;

/// XUSER_MAX_COUNT.
const USERS: u32 = 4;
/// XUSER_INDEX_ANY, which only `XInputGetKeystroke` takes.
const ANY_USER: u32 = 0xFF;
/// XINPUT_FLAG_GAMEPAD, the one flag `XInputGetCapabilities` has.
const FLAG_GAMEPAD: u32 = 1;

/// The answer for one user index and a pointer the call needs.
fn absent(user: u32, needed: *const c_void) -> u32 {
    if user >= USERS || needed.is_null() {
        ERROR_BAD_ARGUMENTS
    } else {
        ERROR_DEVICE_NOT_CONNECTED
    }
}

pub extern "system" fn dll_main(_module: *mut c_void, _reason: u32, _reserved: *mut c_void) -> i32 {
    1
}

/// `XInputGetState(user, XINPUT_STATE*)`.
pub fn XInputGetState(user: u32, state: *mut c_void) -> u32 {
    absent(user, state)
}

/// `XInputSetState(user, XINPUT_VIBRATION*)`: no motor to set.
pub fn XInputSetState(user: u32, vibration: *mut c_void) -> u32 {
    absent(user, vibration)
}

/// `XInputGetCapabilities(user, flags, XINPUT_CAPABILITIES*)`.
pub fn XInputGetCapabilities(user: u32, flags: u32, capabilities: *mut c_void) -> u32 {
    if flags & !FLAG_GAMEPAD != 0 {
        return ERROR_BAD_ARGUMENTS;
    }
    absent(user, capabilities)
}

/// `XInputEnable(BOOL)`: nothing is reporting, so nothing to pause.
pub fn XInputEnable(_enable: i32) {}

/// `XInputGetKeystroke(user, reserved, XINPUT_KEYSTROKE*)`. For "any
/// user" the answer is that no keystroke is waiting.
pub fn XInputGetKeystroke(user: u32, _reserved: u32, keystroke: *mut c_void) -> u32 {
    if user == ANY_USER && !keystroke.is_null() {
        return ERROR_EMPTY;
    }
    absent(user, keystroke)
}

/// `XInputGetStateEx(user, XINPUT_STATE_EX*)`, by number only (#100):
/// the state with the guide button.
pub fn XInputGetStateEx(user: u32, state: *mut c_void) -> u32 {
    absent(user, state)
}

/// `XInputWaitForGuideButton(user, flags, listen)`, #101.
pub fn XInputWaitForGuideButton(user: u32, _flags: u32, listen: *mut c_void) -> u32 {
    absent(user, listen)
}

/// `XInputCancelGuideButtonWait(user)`, #102.
pub fn XInputCancelGuideButtonWait(user: u32) -> u32 {
    absent(user, 1 as *const c_void)
}

/// `XInputPowerOffController(user)`, #103.
pub fn XInputPowerOffController(user: u32) -> u32 {
    absent(user, 1 as *const c_void)
}

/// `XInputGetBatteryInformation(user, devType, XINPUT_BATTERY_INFORMATION*)`
/// (xinput1_3 and xinput1_4). The report is cleared - BATTERY_TYPE_
/// DISCONNECTED, BATTERY_LEVEL_EMPTY - as Windows clears it.
pub fn battery(user: u32, report: *mut u8) -> u32 {
    let answer = absent(user, report as *const c_void);
    if answer == ERROR_DEVICE_NOT_CONNECTED {
        unsafe {
            report.write(0);
            report.add(1).write(0);
        }
    }
    answer
}

/// `XInputGetDSoundAudioDeviceGuids(user, GUID*, GUID*)` (xinput1_3 and
/// xinput9_1_0): no headset, because no controller.
pub fn dsound_guids(user: u32) -> u32 {
    absent(user, 1 as *const c_void)
}
