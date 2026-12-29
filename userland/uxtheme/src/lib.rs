//! `uxtheme.dll`: visual styles, on a desktop that has none.
//!
//! Windows draws buttons, scroll bars and the like from a theme when one
//! is on, and with none a program is told so and draws them the plain way
//! itself, with user32's `DrawFrameControl` and `DrawEdge` - which here
//! really draw. So `OpenThemeData` finds no class in any theme, and the
//! rest, which want what it would have given, are refused as Windows
//! refuses them: these are the answers Windows 11 gives a program that
//! has turned its themes off. Asked for nothing it writes nothing.

#![no_std]
#![allow(non_snake_case)]

use core::ffi::c_void;
use core::ptr::null_mut;

type Handle = *mut c_void;
type Rect = [i32; 4];

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn SetLastError(code: u32);
}

const E_POINTER: u32 = 0x8000_4003;
const E_HANDLE: i32 = 0x8007_0006_u32 as i32;
/// ERROR_NOT_FOUND, as an HRESULT.
const NOT_FOUND: u32 = 0x8007_0490;

#[unsafe(no_mangle)]
pub extern "system" fn DllMain(_module: Handle, _reason: u32, _reserved: *mut c_void) -> i32 {
    1
}

/// Whether a theme is on, for everybody and for this program.
#[unsafe(no_mangle)]
pub extern "system" fn IsThemeActive() -> i32 {
    0
}

#[unsafe(no_mangle)]
pub extern "system" fn IsAppThemed() -> i32 {
    0
}

/// The parts of a class ("Button", "Edit"), of which there are none.
#[unsafe(no_mangle)]
pub extern "system" fn OpenThemeData(_window: Handle, classes: *const u16) -> Handle {
    unsafe { SetLastError(if classes.is_null() { E_POINTER } else { NOT_FOUND }) };
    null_mut()
}

#[unsafe(no_mangle)]
pub extern "system" fn CloseThemeData(_theme: Handle) -> i32 {
    E_HANDLE
}

#[unsafe(no_mangle)]
pub extern "system" fn DrawThemeBackground(
    _theme: Handle, _dc: Handle, _part: i32, _state: i32, _rect: *const Rect, _clip: *const Rect,
) -> i32 {
    E_HANDLE
}

/// Number 47.
#[unsafe(no_mangle)]
pub extern "system" fn DrawThemeBackgroundEx(
    _theme: Handle, _dc: Handle, _part: i32, _state: i32, _rect: *const Rect, _options: *const c_void,
) -> i32 {
    E_HANDLE
}

#[unsafe(no_mangle)]
pub extern "system" fn GetThemeBackgroundContentRect(
    _theme: Handle, _dc: Handle, _part: i32, _state: i32, _rect: *const Rect, _content: *mut Rect,
) -> i32 {
    E_HANDLE
}

#[unsafe(no_mangle)]
pub extern "system" fn GetThemePartSize(
    _theme: Handle, _dc: Handle, _part: i32, _state: i32, _rect: *const Rect, _which: i32, _size: *mut [i32; 2],
) -> i32 {
    E_HANDLE
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    // An illegal instruction, which the kernel reports with the name of
    // this library and the address, and which ends the program. Spinning
    // here left it running with nothing said.
    unsafe { core::arch::asm!("ud2", options(noreturn)) }
}
