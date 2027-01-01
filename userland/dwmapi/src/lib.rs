//! `dwmapi.dll`: the Desktop Window Manager's calls, answered by a
//! desktop that composes its windows.
//!
//! Windows has had composition on, with no way to turn it off, since
//! Windows 8: every window is drawn into a surface of its own and the
//! compositor puts them on the screen. Muninn does the same - on the
//! desktop the card blends each window's pane, on the bare console the
//! kernel does - so `DwmIsCompositionEnabled` says TRUE, and what a
//! program asks of the compositor through here is done where this
//! compositor does it and refused, in Windows' own words, where it does
//! not. This library used to answer DWM_E_COMPOSITIONDISABLED to every
//! request: true of a desktop that laid each window down whole, and what
//! left Chromium's menus, tooltips and bubbles as black boxes.
//!
//! Every answer here was asked of Windows 11 first, with windows on a
//! desktop of their own that nobody sees.
//!
//! - `DwmExtendFrameIntoClientArea` with a margin below zero is the
//!   "sheet of glass": the frame reaches over the whole window, and what
//!   the window draws is blended by its own alpha. Chromium asks it of
//!   every window that has a rounded corner or a shadow. user32 is told,
//!   and tells the kernel (user32's draw.rs, kernel's window.rs). Margins
//!   of nothing put the window back as it was. Margins above zero - the
//!   frame reaching part of the way in - are accepted and change nothing:
//!   a window here has no frame of Windows' inside its own rectangle, the
//!   desktop draws one round it. Windows answers S_OK for any margins of
//!   a top-level window, and E_INVALIDARG for a window that is none, is a
//!   child, or is only for messages.
//! - `DwmSetWindowAttribute` looks at the window, then the size, then
//!   the attribute: E_HANDLE for no top-level window; E_INVALIDARG for
//!   nowhere to read from or under four bytes; ERROR_INSUFFICIENT_BUFFER
//!   for the two rectangles asked with fewer than sixteen.
//!   DWMWA_TRANSITIONS_FORCEDISABLED is S_OK - there are no transitions
//!   here to disable. Every other attribute is a hint about a frame or
//!   an effect Windows' compositor has and this one has not - a dark
//!   title bar, rounded corners, a border colour, cloaking - and is
//!   E_INVALIDARG: what Windows itself answers for an attribute whose
//!   effect it does not have, as Windows 11 does for DWMWA_FLIP3D_POLICY
//!   and Windows 10 for the attributes Windows 11 added. The hint is not
//!   taken as if a title bar had gone dark.
//! - `DwmGetWindowAttribute`: DWMWA_EXTENDED_FRAME_BOUNDS is the window's
//!   rectangle on the screen, from user32 - Windows makes it differ only
//!   by the invisible borders and shadow it adds, and Muninn adds none;
//!   DWMWA_CLOAKED is 0, nothing here hides a window while keeping it;
//!   DWMWA_NCRENDERING_ENABLED is FALSE, as Windows said of the windows
//!   it was asked about. Room for more than the answer is allowed, as on
//!   Windows; any other attribute is E_INVALIDARG.
//! - `DwmGetCompositionTimingInfo` still says DWM_E_COMPOSITIONDISABLED.
//!   Windows fills in when the last frame was composed and the next will
//!   be; nothing here knows the time of a vertical blank to say, and a
//!   time made up would be worse than none. Chromium then goes by the
//!   screen's refresh rate.

#![no_std]
#![allow(non_snake_case)]

use core::ffi::c_void;

#[link(name = "user32")]
unsafe extern "system" {
    fn IsWindow(window: *mut c_void) -> i32;
    fn GetWindowRect(window: *mut c_void, rect: *mut i32) -> i32;
    fn GetAncestor(window: *mut c_void, how: u32) -> *mut c_void;
}

// Muninn's own user32 has this; the import library Windows ships for
// user32 does not, so it is named here and not looked for there.
#[link(name = "user32", kind = "raw-dylib")]
unsafe extern "system" {
    /// A top-level window's frame reaches into it by these margins -
    /// left, right, top, bottom. Zero when the window is none, or is not
    /// top-level.
    fn muninn_window_sheet(window: *mut c_void, margins: *const [i32; 4]) -> i32;
}

const S_OK: i32 = 0;
const E_HANDLE: i32 = 0x8007_0006u32 as i32;
const E_INVALIDARG: i32 = 0x8007_0057u32 as i32;
/// HRESULT_FROM_WIN32(ERROR_INSUFFICIENT_BUFFER).
const TOO_SMALL: i32 = 0x8007_007Au32 as i32;
const DWM_E_COMPOSITIONDISABLED: i32 = 0x8026_3001u32 as i32;
/// MILERR_MISMATCHED_SIZE, for a DWM_TIMING_INFO of another size.
const WRONG_SIZE: i32 = 0x8898_0090u32 as i32;
/// sizeof(DWM_TIMING_INFO), which is packed.
const TIMING_INFO: u32 = 292;

const DWMWA_NCRENDERING_ENABLED: u32 = 1;
const DWMWA_TRANSITIONS_FORCEDISABLED: u32 = 3;
const DWMWA_CAPTION_BUTTON_BOUNDS: u32 = 5;
const DWMWA_EXTENDED_FRAME_BOUNDS: u32 = 9;
const DWMWA_CLOAKED: u32 = 14;
/// GetAncestor's GA_ROOT.
const ROOT: u32 = 2;

#[unsafe(no_mangle)]
pub extern "system" fn DllMain(_module: *mut c_void, _reason: u32, _reserved: *mut c_void) -> i32 {
    1
}

/// Whether a window is one, and top-level.
fn top_level(window: *mut c_void) -> bool {
    unsafe { IsWindow(window) != 0 && GetAncestor(window, ROOT) == window }
}

/// Whether windows are composed: they are, as on every Windows since 8.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn DwmIsCompositionEnabled(enabled: *mut i32) -> i32 {
    if enabled.is_null() {
        return E_INVALIDARG;
    }
    unsafe { enabled.write_unaligned(1) };
    S_OK
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn DwmGetWindowAttribute(
    window: *mut c_void, attribute: u32, value: *mut c_void, size: u32,
) -> i32 {
    if unsafe { IsWindow(window) } == 0 {
        return E_HANDLE;
    }
    if value.is_null() || size < 4 {
        return E_INVALIDARG;
    }
    match attribute {
        DWMWA_EXTENDED_FRAME_BOUNDS => {
            if !top_level(window) {
                return E_HANDLE;
            }
            if size < 16 {
                return TOO_SMALL;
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
    if !top_level(window) {
        return E_HANDLE;
    }
    if value.is_null() || size < 4 {
        return E_INVALIDARG;
    }
    match attribute {
        DWMWA_TRANSITIONS_FORCEDISABLED => S_OK,
        // Rectangles, and only ever read.
        DWMWA_CAPTION_BUTTON_BOUNDS | DWMWA_EXTENDED_FRAME_BOUNDS if size < 16 => TOO_SMALL,
        _ => E_INVALIDARG,
    }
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

/// Lets the frame reach into the window: over all of it, for margins
/// below zero, and what the window draws is then blended by its own
/// alpha. Windows reads the margins without looking and a program that
/// gives none faults there; here it is E_INVALIDARG.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn DwmExtendFrameIntoClientArea(window: *mut c_void, margins: *const [i32; 4]) -> i32 {
    if margins.is_null() || !top_level(window) {
        return E_INVALIDARG;
    }
    if unsafe { muninn_window_sheet(window, margins) } == 0 {
        return E_INVALIDARG;
    }
    S_OK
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
