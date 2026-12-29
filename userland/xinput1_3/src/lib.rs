//! `xinput1_3.dll`, the XInput of the DirectX SDK redistributable, with
//! no controller connected - see xinput1_4's xinput.rs, which the three
//! XInput libraries share.
//!
//! Its exports, as the copy in Windows 11's System32 carries them:
//! `DllMain` (#1), `XInputGetState` (#2), `XInputSetState` (#3),
//! `XInputGetCapabilities` (#4), `XInputEnable` (#5),
//! `XInputGetDSoundAudioDeviceGuids` (#6), `XInputGetBatteryInformation`
//! (#7), `XInputGetKeystroke` (#8), and by number only #100
//! `XInputGetStateEx`, #101 `XInputWaitForGuideButton`, #102
//! `XInputCancelGuideButtonWait` and #103 `XInputPowerOffController`.

#![no_std]
#![allow(non_snake_case)]

use core::ffi::c_void;

#[path = "../../xinput1_4/src/xinput.rs"]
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

/// `XInputGetDSoundAudioDeviceGuids(user, GUID*, GUID*)`: no headset,
/// because no controller.
#[unsafe(no_mangle)]
pub extern "system" fn XInputGetDSoundAudioDeviceGuids(user: u32, _render: *mut c_void, _capture: *mut c_void) -> u32 {
    dsound_guids(user)
}

#[unsafe(no_mangle)]
pub extern "system" fn XInputGetBatteryInformation(user: u32, _device: u8, report: *mut u8) -> u32 {
    battery(user, report)
}

#[unsafe(no_mangle)]
pub extern "system" fn XInputGetKeystroke(user: u32, reserved: u32, keystroke: *mut c_void) -> u32 {
    xinput::XInputGetKeystroke(user, reserved, keystroke)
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

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    // An illegal instruction, which the kernel reports with the name of
    // this library and the address, and which ends the program. Spinning
    // here left it running with nothing said.
    unsafe { core::arch::asm!("ud2", options(noreturn)) }
}
