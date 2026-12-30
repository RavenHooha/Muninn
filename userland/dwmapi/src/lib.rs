//! `dwmapi.dll`: the Desktop Window Manager's per-window attributes, on
//! a desktop with no DWM.
//!
//! Unity imports `DwmGetWindowAttribute` and `DwmSetWindowAttribute`
//! (read off UnityPlayer.dll's import table): the first for a window's
//! real frame rectangle and whether it is cloaked, the second for hints
//! such as the dark title bar and rounded corners. Muninn's desktop
//! draws windows itself; there is no compositor behind this API that
//! paints shadows, rounds corners or cloaks anything.
//!
//! What can be answered truthfully is answered:
//!
//! - DWMWA_EXTENDED_FRAME_BOUNDS is the window's rectangle in screen
//!   coordinates, from user32's `GetWindowRect`. Windows makes this
//!   differ from `GetWindowRect` only by the invisible resize borders and
//!   shadow DWM adds, and Muninn adds none.
//! - DWMWA_CLOAKED is 0: nothing here hides a window while keeping it.
//! - DWMWA_NCRENDERING_ENABLED is FALSE: DWM is not drawing the frame.
//!
//! Any other attribute asked for is E_INVALIDARG, which is what Windows
//! says of an attribute it does not support (an older release asked about
//! a newer attribute, for instance).
//!
//! Setting an attribute is a request to a compositor that is not there.
//! It returns DWM_E_COMPOSITIONDISABLED (0x80263001), Windows' own error
//! for "desktop composition is off" - which on this desktop it is. The
//! hint is not silently accepted as if a title bar had gone dark.
//!
//! `DwmGetCompositionTimingInfo`, which Chromium asks for the time of the
//! next frame, says the same: there are no composed frames to time.
//! Chromium then goes by the screen's refresh rate.
//!
//! Both check their arguments first, in the order Windows does: a window
//! user32 does not know is E_HANDLE; an attribute out of range, a NULL
//! buffer or a size that is not the attribute's is E_INVALIDARG.

#![no_std]
#![allow(non_snake_case)]

use core::ffi::c_void;

#[link(name = "user32")]
unsafe extern "system" {
    fn IsWindow(window: *mut c_void) -> i32;
    fn GetWindowRect(window: *mut c_void, rect: *mut i32) -> i32;
}

const S_OK: i32 = 0;
const E_HANDLE: i32 = 0x8007_0006u32 as i32;
const E_INVALIDARG: i32 = 0x8007_0057u32 as i32;
const DWM_E_COMPOSITIONDISABLED: i32 = 0x8026_3001u32 as i32;
/// MILERR_MISMATCHED_SIZE, for a DWM_TIMING_INFO of another size.
const WRONG_SIZE: i32 = 0x8898_0090u32 as i32;
/// sizeof(DWM_TIMING_INFO), which is packed.
const TIMING_INFO: u32 = 292;

const DWMWA_NCRENDERING_ENABLED: u32 = 1;
const DWMWA_EXTENDED_FRAME_BOUNDS: u32 = 9;
const DWMWA_CLOAKED: u32 = 14;
/// The highest attribute Windows 11 defines (DWMWA_SYSTEMBACKDROP_TYPE
/// is 38); DWMWA_LAST follows it.
const DWMWA_HIGHEST: u32 = 38;

#[unsafe(no_mangle)]
pub extern "system" fn DllMain(_module: *mut c_void, _reason: u32, _reserved: *mut c_void) -> i32 {
    1
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn DwmGetWindowAttribute(
    window: *mut c_void, attribute: u32, value: *mut c_void, size: u32,
) -> i32 {
    if unsafe { IsWindow(window) } == 0 {
        return E_HANDLE;
    }
    if value.is_null() || attribute == 0 || attribute > DWMWA_HIGHEST {
        return E_INVALIDARG;
    }
    match attribute {
        DWMWA_EXTENDED_FRAME_BOUNDS => {
            if size != 16 {
                return E_INVALIDARG;
            }
            let mut rect = [0i32; 4];
            if unsafe { GetWindowRect(window, rect.as_mut_ptr()) } == 0 {
                return E_HANDLE;
            }
            let out = value as *mut i32;
            for (i, v) in rect.iter().enumerate() {
                unsafe { out.add(i).write_unaligned(*v) };
            }
            S_OK
        }
        DWMWA_CLOAKED | DWMWA_NCRENDERING_ENABLED => {
            if size != 4 {
                return E_INVALIDARG;
            }
            unsafe { (value as *mut u32).write_unaligned(0) };
            S_OK
        }
        _ => E_INVALIDARG,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn DwmSetWindowAttribute(
    window: *mut c_void, attribute: u32, value: *const c_void, size: u32,
) -> i32 {
    if unsafe { IsWindow(window) } == 0 {
        return E_HANDLE;
    }
    if value.is_null() || size == 0 || attribute == 0 || attribute > DWMWA_HIGHEST {
        return E_INVALIDARG;
    }
    DWM_E_COMPOSITIONDISABLED
}

/// A message that Windows' compositor may want for itself: a click on
/// the buttons it draws in a title bar, or a hit test over them. Nothing
/// here draws such buttons, so no message is its, and the window deals
/// with every one.
#[unsafe(no_mangle)]
pub extern "system" fn DwmDefWindowProc(
    _window: *mut c_void, _message: u32, _wparam: usize, _lparam: isize, _result: *mut isize,
) -> i32 {
    0
}

/// Lets the frame the compositor draws reach into the window, for glass
/// behind a toolbar. A request to a compositor that is not there, as
/// setting an attribute is.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn DwmExtendFrameIntoClientArea(window: *mut c_void, margins: *const [i32; 4]) -> i32 {
    if unsafe { IsWindow(window) } == 0 {
        return E_HANDLE;
    }
    if margins.is_null() {
        return E_INVALIDARG;
    }
    DWM_E_COMPOSITIONDISABLED
}

/// When frames were and will be composed. Its arguments are looked at in
/// Windows' order: the structure, its size, and then the window, which
/// must be NULL since Windows 8.1.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn DwmGetCompositionTimingInfo(window: *mut c_void, info: *mut c_void) -> i32 {
    if info.is_null() {
        return E_INVALIDARG;
    }
    if unsafe { (info as *const u32).read_unaligned() } != TIMING_INFO {
        return WRONG_SIZE;
    }
    if !window.is_null() {
        return E_INVALIDARG;
    }
    DWM_E_COMPOSITIONDISABLED
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    // An illegal instruction, which the kernel reports with the name of
    // this library and the address, and which ends the program. Spinning
    // here left it running with nothing said.
    unsafe { core::arch::asm!("ud2", options(noreturn)) }
}
