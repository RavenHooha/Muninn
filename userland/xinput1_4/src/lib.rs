//! `xinput1_4.dll`, the XInput of Windows 8 and later, with no
//! controller connected - see xinput.rs, which the other two XInput
//! libraries share.
//!
//! Its exports, as Windows 11's carries them: `DllMain` (#1),
//! `XInputGetState` (#2), `XInputSetState` (#3), `XInputGetCapabilities`
//! (#4), `XInputEnable` (#5), `XInputGetBatteryInformation` (#7),
//! `XInputGetKeystroke` (#8), `XInputGetAudioDeviceIds` (#10), and by
//! number only #100 `XInputGetStateEx`, #101 `XInputWaitForGuideButton`,
//! #102 `XInputCancelGuideButtonWait`, #103 `XInputPowerOffController`,
//! #104 `XInputGetBaseBusInformation` and #108
//! `XInputGetCapabilitiesEx`. Windows' also has a #109 whose contract
//! Microsoft has never described; it is left out rather than guessed at,
//! so an import of it is bound to the loader's trap and says so.

#![no_std]
#![allow(non_snake_case)]

use core::ffi::c_void;

#[path = "xinput.rs"]
mod xinput;
use xinput::*;

#[unsafe(no_mangle)]
pub extern "system" fn DllMain(module: *mut c_void, reason: u32, reserved: *mut c_void) -> i32 {
    dll_main(module, reason, reserved)
}

#[unsafe(no_mangle)]
pub extern "system" fn XInputGetState(user: u32, state: *mut c_void) -> u32 {
    xinput::XInputGetState(user, state)
}

#[unsafe(no_mangle)]
pub extern "system" fn XInputSetState(user: u32, vibration: *mut c_void) -> u32 {
    xinput::XInputSetState(user, vibration)
}

#[unsafe(no_mangle)]
pub extern "system" fn XInputGetCapabilities(user: u32, flags: u32, capabilities: *mut c_void) -> u32 {
    xinput::XInputGetCapabilities(user, flags, capabilities)
}

#[unsafe(no_mangle)]
pub extern "system" fn XInputEnable(enable: i32) {
    xinput::XInputEnable(enable)
}

#[unsafe(no_mangle)]
pub extern "system" fn XInputGetBatteryInformation(user: u32, _device: u8, report: *mut u8) -> u32 {
    battery(user, report)
}

#[unsafe(no_mangle)]
pub extern "system" fn XInputGetKeystroke(user: u32, reserved: u32, keystroke: *mut c_void) -> u32 {
    xinput::XInputGetKeystroke(user, reserved, keystroke)
}

/// `XInputGetAudioDeviceIds(user, render, renderCount, capture,
/// captureCount)`: no headset, because no controller.
#[unsafe(no_mangle)]
pub extern "system" fn XInputGetAudioDeviceIds(
    user: u32, _render: *mut u16, _render_count: *mut u32, _capture: *mut u16, _capture_count: *mut u32,
) -> u32 {
    dsound_guids(user)
}

// By number only. Named here so the linker has something to point the
// number at; build.rs exports them NONAME, as Windows does.

#[unsafe(no_mangle)]
pub extern "system" fn XInputGetStateEx(user: u32, state: *mut c_void) -> u32 {
    xinput::XInputGetStateEx(user, state)
}

#[unsafe(no_mangle)]
pub extern "system" fn XInputWaitForGuideButton(user: u32, flags: u32, listen: *mut c_void) -> u32 {
    xinput::XInputWaitForGuideButton(user, flags, listen)
}

#[unsafe(no_mangle)]
pub extern "system" fn XInputCancelGuideButtonWait(user: u32) -> u32 {
    xinput::XInputCancelGuideButtonWait(user)
}

#[unsafe(no_mangle)]
pub extern "system" fn XInputPowerOffController(user: u32) -> u32 {
    xinput::XInputPowerOffController(user)
}

/// `XInputGetBaseBusInformation(user, XINPUT_BASE_BUS_INFORMATION*)`,
/// #104. Windows answers ERROR_DEVICE_NOT_CONNECTED here for every
/// index, past three included.
#[unsafe(no_mangle)]
pub extern "system" fn XInputGetBaseBusInformation(_user: u32, _info: *mut c_void) -> u32 {
    1167
}

/// `XInputGetCapabilitiesEx(unknown, user, flags, XINPUT_CAPABILITIES_EX*)`,
/// #108: the first argument is 1 in every caller known.
#[unsafe(no_mangle)]
pub extern "system" fn XInputGetCapabilitiesEx(_one: u32, user: u32, flags: u32, capabilities: *mut c_void) -> u32 {
    xinput::XInputGetCapabilities(user, flags, capabilities)
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    // An illegal instruction, which the kernel reports with the name of
    // this library and the address, and which ends the program. Spinning
    // here left it running with nothing said.
    unsafe { core::arch::asm!("ud2", options(noreturn)) }
}
