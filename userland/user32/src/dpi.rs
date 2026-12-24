//! Dots per inch, and a program's awareness of them.
//!
//! The screen here is 96 DPI - what every measurement in this library
//! (`GetSystemMetrics`, the text metrics `gdi32` reports, the dialog
//! units) is made at - and nothing scales a window's pixels for a
//! program that did not say it can handle another density. So every
//! awareness a program can declare is satisfied: unaware, system-aware
//! and per-monitor all see 96 and draw at the size they asked for.
//!
//! What is kept is what a program declared, so that it reads back what
//! it set and a second declaration is refused the way Windows refuses
//! it. The answers are the canonical pseudo-handles
//! (`DPI_AWARENESS_CONTEXT_UNAWARE` and the rest, -1 to -5), which
//! programs are told to compare with `AreDpiAwarenessContextsEqual`
//! rather than by value - and that compares them correctly either way.

use core::sync::atomic::{AtomicIsize, AtomicU32, Ordering};

use crate::{dialog, extras, fail, Handle, ERROR_INVALID_PARAMETER};

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn TlsAlloc() -> u32;
    fn TlsGetValue(index: u32) -> isize;
    fn TlsSetValue(index: u32, value: isize) -> i32;
}

/// The screen's density, in the one place it is written.
pub(crate) const SYSTEM_DPI: u32 = 96;

const ERROR_ACCESS_DENIED: u32 = 5;

const UNAWARE: isize = -1;
const SYSTEM_AWARE: isize = -2;
const PER_MONITOR_AWARE_V2: isize = -4;
const UNAWARE_GDISCALED: isize = -5;

fn valid(context: isize) -> bool {
    (UNAWARE_GDISCALED..=UNAWARE).contains(&context)
}

/// What the process declared, or zero for nothing yet - which is
/// unaware, the default for a program that never says.
static PROCESS: AtomicIsize = AtomicIsize::new(0);

fn process_context() -> isize {
    match PROCESS.load(Ordering::Relaxed) {
        0 => UNAWARE,
        c => c,
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetDpiForSystem() -> u32 {
    SYSTEM_DPI
}

/// A window's density: the screen's, for every window. Zero for a handle
/// that is not a window, as documented.
#[unsafe(no_mangle)]
pub extern "win64" fn GetDpiForWindow(window: Handle) -> u32 {
    if window == crate::DESKTOP || dialog::IsWindow(window) != 0 {
        SYSTEM_DPI
    } else {
        fail(crate::ERROR_INVALID_WINDOW_HANDLE);
        0
    }
}

/// The window rectangle a client rectangle needs at a density. A window
/// here has no frame, caption or menu bar at any density (see
/// `AdjustWindowRectEx`), and nothing scaled is still nothing, so the
/// rectangle comes back as it went in - which is what the window
/// `CreateWindowEx` makes from it will measure.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn AdjustWindowRectExForDpi(
    rect: *mut i32, style: u32, menu: i32, extended: u32, _dpi: u32,
) -> i32 {
    unsafe { extras::AdjustWindowRectEx(rect, style, menu, extended) }
}

/// A system metric as it would be at another density. The sizes of
/// things drawn - scroll bars, captions, frames, icons - scale with the
/// density; the screen's own size and the counts and flags do not, and
/// a metric this system answers zero for is zero at any density.
#[unsafe(no_mangle)]
pub extern "win64" fn GetSystemMetricsForDpi(index: i32, dpi: u32) -> i32 {
    if dpi == 0 {
        fail(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let value = extras::GetSystemMetrics(index);
    match index {
        // SM_CXVSCROLL, SM_CYHSCROLL, SM_CYCAPTION, SM_CXFRAME,
        // SM_CYFRAME, SM_CXICON, SM_CYICON, SM_CXSMICON, SM_CYSMICON.
        2 | 3 | 4 | 32 | 33 | 45 | 46 | 49 | 50 => scale(value, dpi),
        _ => value,
    }
}

/// `value * dpi / 96`, rounded to nearest as `MulDiv` rounds.
fn scale(value: i32, dpi: u32) -> i32 {
    ((value as i64 * dpi as i64 + SYSTEM_DPI as i64 / 2) / SYSTEM_DPI as i64) as i32
}

/// The process's awareness, declared once. A second declaration - or one
/// after `SetProcessDPIAware` - fails with ERROR_ACCESS_DENIED, as on
/// Windows, where the first word (often the manifest's) is the one that
/// stands.
#[unsafe(no_mangle)]
pub extern "win64" fn SetProcessDpiAwarenessContext(context: isize) -> i32 {
    if !valid(context) {
        fail(ERROR_INVALID_PARAMETER);
        return 0;
    }
    if PROCESS.compare_exchange(0, context, Ordering::Relaxed, Ordering::Relaxed).is_err() {
        fail(ERROR_ACCESS_DENIED);
        return 0;
    }
    1
}

/// The Vista-era declaration: system-aware, if nothing was declared
/// before. It reports success either way, as Windows' does.
#[unsafe(no_mangle)]
pub extern "win64" fn SetProcessDPIAware() -> i32 {
    let _ = PROCESS.compare_exchange(0, SYSTEM_AWARE, Ordering::Relaxed, Ordering::Relaxed);
    1
}

#[unsafe(no_mangle)]
pub extern "win64" fn IsProcessDPIAware() -> i32 {
    !matches!(process_context(), UNAWARE | UNAWARE_GDISCALED) as i32
}

/// The thread-local slot a thread's own awareness is kept in, made the
/// first time a thread sets one. Zero in a thread's slot means it
/// follows the process.
static SLOT: AtomicU32 = AtomicU32::new(u32::MAX);

fn slot() -> Option<u32> {
    const TLS_OUT_OF_INDEXES: u32 = u32::MAX;
    let have = SLOT.load(Ordering::Relaxed);
    if have != u32::MAX {
        return Some(have);
    }
    let made = unsafe { TlsAlloc() };
    if made == TLS_OUT_OF_INDEXES {
        return None;
    }
    match SLOT.compare_exchange(u32::MAX, made, Ordering::Relaxed, Ordering::Relaxed) {
        Ok(_) => Some(made),
        Err(other) => Some(other),
    }
}

/// A thread's awareness, overriding the process's for that thread. The
/// result is the thread's previous context, or null - with nothing
/// changed - for a context that is not one.
#[unsafe(no_mangle)]
pub extern "win64" fn SetThreadDpiAwarenessContext(context: isize) -> isize {
    if !valid(context) {
        fail(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let Some(s) = slot() else { return 0 };
    let was = match unsafe { TlsGetValue(s) } {
        0 => process_context(),
        c => c,
    };
    unsafe { TlsSetValue(s, context) };
    was
}

#[unsafe(no_mangle)]
pub extern "win64" fn IsValidDpiAwarenessContext(context: isize) -> i32 {
    valid(context) as i32
}

/// Two contexts are equal when they are the same one. GDI-scaled unaware
/// is a context of its own, distinct from plain unaware, even though both
/// are unaware; an invalid context equals nothing.
#[unsafe(no_mangle)]
pub extern "win64" fn AreDpiAwarenessContextsEqual(a: isize, b: isize) -> i32 {
    (valid(a) && a == b) as i32
}

/// `DPI_AWARENESS` from a context: unaware 0, system 1, per-monitor 2 -
/// version 2 of per-monitor is per-monitor too - and -1 for a context
/// that is not one.
#[unsafe(no_mangle)]
pub extern "win64" fn GetAwarenessFromDpiAwarenessContext(context: isize) -> i32 {
    match context {
        UNAWARE | UNAWARE_GDISCALED => 0,
        SYSTEM_AWARE => 1,
        -3 | PER_MONITOR_AWARE_V2 => 2,
        _ => -1,
    }
}
