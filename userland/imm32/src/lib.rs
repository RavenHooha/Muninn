//! `imm32.dll`: the input method manager, which this machine has not
//! got.
//!
//! An input method is how a keyboard with a hundred keys writes a
//! language with ten thousand characters: the program hands over a
//! window, the manager puts a composition window on it, and the user
//! assembles a character before it arrives as a keystroke. Muninn has
//! one keyboard layout and no composition, so there is nothing here to
//! manage.
//!
//! Every call therefore answers "no input context", which is the same
//! answer Windows itself gives a window with IME disabled - a state
//! programs already handle, because a user can switch it off. That is
//! why these are stubs rather than refusals: the shape they return is
//! a real state, not a failure, and a program reading it takes a path
//! it already has rather than a path that has never been tested.
//!
//! The day this kernel grows a second keyboard layout, this file
//! should be deleted rather than extended.

#![no_std]
#![allow(non_snake_case)]

use core::ffi::c_void;

type Handle = *mut c_void;

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {
        core::hint::spin_loop();
    }
}

/// No window here has an input context. A program that gets null
/// skips its composition handling entirely, which is correct.
#[unsafe(no_mangle)]
pub extern "win64" fn ImmGetContext(_window: Handle) -> Handle {
    core::ptr::null_mut()
}

/// Releasing a context nobody was given. True, because nothing was
/// left held.
#[unsafe(no_mangle)]
pub extern "win64" fn ImmReleaseContext(
    _window: Handle, _context: Handle,
) -> i32 {
    1
}

/// Where a composition window should sit. There is no composition, so
/// the position is accepted and forgotten.
#[unsafe(no_mangle)]
pub extern "win64" fn ImmSetCompositionWindow(
    _context: Handle, _form: *const u8,
) -> i32 {
    1
}

/// Which font a composition should use. Same.
#[unsafe(no_mangle)]
pub extern "win64" fn ImmSetCompositionFontA(
    _context: Handle, _font: *const u8,
) -> i32 {
    1
}

/// How many bytes the composition string holds: none, because there
/// is none.
#[unsafe(no_mangle)]
pub extern "win64" fn ImmGetCompositionStringW(
    _context: Handle, _kind: u32, _buf: *mut c_void, _len: u32,
) -> i32 {
    0
}
