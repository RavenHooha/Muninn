//! `shcore.dll`: per-monitor scaling, which on Muninn is none.
//!
//! Unity imports `GetDpiForMonitor` from the API set
//! `api-ms-win-shcore-scaling-l1-1-1` (read off UnityPlayer.dll's import
//! table). Windows resolves that set to shcore.dll, and so does Muninn's
//! loader (`stand_in_for` in kernel/src/user.rs); this is the library it
//! finds.
//!
//! Muninn draws everything at one screen pixel per pixel. Nothing is
//! scaled, so the true answers are Windows' unscaled ones:
//!
//! - `GetDpiForMonitor` with MDT_EFFECTIVE_DPI or MDT_ANGULAR_DPI gives
//!   96 by 96, the DPI at which Windows applies no scaling - the same 96
//!   Muninn's gdi32 reports as LOGPIXELSX and LOGPIXELSY.
//! - MDT_RAW_DPI asks for the panel's physical pixel density, measured on
//!   the glass. Muninn does not read the panel's physical size, so it
//!   does not know that number, and 96 would be a guess dressed as a
//!   measurement: E_NOTIMPL.
//! - `GetScaleFactorForMonitor` gives SCALE_100_PERCENT.
//!
//! A monitor handle is checked by asking user32 about it
//! (`GetMonitorInfoW`): one user32 does not recognise is E_INVALIDARG, as
//! are a DPI type past MDT_RAW_DPI and NULL out-pointers - the failures
//! Microsoft documents.
//!
//! `CommandLineToArgvW` is here as well as in shell32, as on Windows:
//! Chromium takes it from this library (as
//! `api-ms-win-downlevel-shell32-l1-1-0`) so as not to load the shell. It
//! found none, saw no arguments at all, and stopped at a check that
//! `--no-sandbox` would have kept it from.

#![no_std]
#![allow(non_snake_case)]

use core::ffi::c_void;

/// shell32's own, source and all: one set of rules for both names.
#[path = "../../shell32/src/arguments.rs"]
mod arguments;

#[link(name = "user32")]
unsafe extern "system" {
    fn GetMonitorInfoW(monitor: *mut c_void, info: *mut u8) -> i32;
    fn SetProcessDpiAwarenessContext(context: isize) -> i32;


}

const E_ACCESSDENIED: i32 = 0x8007_0005u32 as i32;

/// The process's word on scaling, given once: 0 unaware, 1 the system's
/// scale, 2 each monitor's. The same word user32 takes as a context.
#[unsafe(no_mangle)]
pub extern "system" fn SetProcessDpiAwareness(awareness: i32) -> i32 {
    if !(0..=2).contains(&awareness) {
        return E_INVALIDARG;
    }
    if unsafe { SetProcessDpiAwarenessContext(-1 - awareness as isize) } != 0 { S_OK } else { E_ACCESSDENIED }
}

const S_OK: i32 = 0;
const E_NOTIMPL: i32 = 0x8000_4001u32 as i32;
const E_INVALIDARG: i32 = 0x8007_0057u32 as i32;

const MDT_EFFECTIVE_DPI: u32 = 0;
const MDT_ANGULAR_DPI: u32 = 1;
const MDT_RAW_DPI: u32 = 2;
const UNSCALED_DPI: u32 = 96;
const SCALE_100_PERCENT: u32 = 100;

#[unsafe(no_mangle)]
pub extern "system" fn DllMain(_module: *mut c_void, _reason: u32, _reserved: *mut c_void) -> i32 {
    1
}

/// Whether user32 knows this monitor. MONITORINFO is 40 bytes and says
/// so in its first field.
fn is_monitor(monitor: *mut c_void) -> bool {
    if monitor.is_null() {
        return false;
    }
    let mut info = [0u32; 10];
    info[0] = 40;
    unsafe { GetMonitorInfoW(monitor, info.as_mut_ptr() as *mut u8) != 0 }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn GetDpiForMonitor(
    monitor: *mut c_void, kind: u32, x: *mut u32, y: *mut u32,
) -> i32 {
    if x.is_null() || y.is_null() || kind > MDT_RAW_DPI || !is_monitor(monitor) {
        return E_INVALIDARG;
    }
    match kind {
        MDT_EFFECTIVE_DPI | MDT_ANGULAR_DPI => {
            unsafe {
                x.write_unaligned(UNSCALED_DPI);
                y.write_unaligned(UNSCALED_DPI);
            }
            S_OK
        }
        _ => E_NOTIMPL,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn GetScaleFactorForMonitor(monitor: *mut c_void, scale: *mut u32) -> i32 {
    if scale.is_null() || !is_monitor(monitor) {
        return E_INVALIDARG;
    }
    unsafe { scale.write_unaligned(SCALE_100_PERCENT) };
    S_OK
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    // An illegal instruction, which the kernel reports with the name of
    // this library and the address, and which ends the program. Spinning
    // here left it running with nothing said.
    unsafe { core::arch::asm!("ud2", options(noreturn)) }
}
