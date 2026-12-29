//! `xinput9_1_0.dll`, the XInput of Windows Vista and the first SDKs, with
//! no controller connected - see xinput1_4's xinput.rs, which the three
//! XInput libraries share.
//!
//! Its exports, as Windows 11's carries them: `DllMain` (#1),
//! `XInputGetCapabilities` (#2), `XInputGetDSoundAudioDeviceGuids` (#3),
//! `XInputGetState` (#4) and `XInputSetState` (#5) - no `XInputEnable`,
//! no keystrokes, no battery and nothing by number alone.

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
pub extern "system" fn XInputGetCapabilities(user: u32, flags: u32, capabilities: *mut c_void) -> u32 {
    xinput::XInputGetCapabilities(user, flags, capabilities)
}

/// `XInputGetDSoundAudioDeviceGuids(user, GUID*, GUID*)`: no headset,
/// because no controller.
#[unsafe(no_mangle)]
pub extern "system" fn XInputGetDSoundAudioDeviceGuids(user: u32, _render: *mut c_void, _capture: *mut c_void) -> u32 {
    dsound_guids(user)
}

#[unsafe(no_mangle)]
pub extern "system" fn XInputGetState(user: u32, state: *mut c_void) -> u32 {
    xinput::XInputGetState(user, state)
}

#[unsafe(no_mangle)]
pub extern "system" fn XInputSetState(user: u32, vibration: *mut c_void) -> u32 {
    xinput::XInputSetState(user, vibration)
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    // An illegal instruction, which the kernel reports with the name of
    // this library and the address, and which ends the program. Spinning
    // here left it running with nothing said.
    unsafe { core::arch::asm!("ud2", options(noreturn)) }
}
