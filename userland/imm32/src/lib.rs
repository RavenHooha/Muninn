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
//! it already has rather than a path that has never been tested. The
//! calls that need a context to act on - reading its conversion mode,
//! notifying its input method, setting its composition - fail, exactly
//! as they fail on Windows when handed the null context every caller
//! here was given.
//!
//! The day this kernel grows a second keyboard layout, this file
//! should be deleted rather than extended.

#![no_std]
#![allow(non_snake_case)]

use core::ffi::c_void;

type Handle = *mut c_void;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn SetLastError(code: u32);
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    // An illegal instruction, which the kernel reports with the name of
    // this library and the address, and which ends the program. Spinning
    // here left it running with nothing said.
    unsafe { core::arch::asm!("ud2", options(noreturn)) }
}

/// The file of the input method a keyboard layout has. No layout here
/// has one: nothing copied, as for a layout on Windows that is only a
/// layout.
#[unsafe(no_mangle)]
pub extern "win64" fn ImmGetIMEFileNameW(_layout: Handle, _name: *mut u16, _room: u32) -> u32 {
    0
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

/// Gives a window an input context and returns the one it had. No
/// window here has ever had one, so the previous context is null -
/// which is also what Windows returns for a window that had none.
#[unsafe(no_mangle)]
pub extern "win64" fn ImmAssociateContext(_window: Handle, _context: Handle) -> Handle {
    core::ptr::null_mut()
}

/// The newer form. Associating no context, or asking for the default
/// one back (IACE_DEFAULT), describes the state every window here is
/// already in, so it succeeds. Associating a real context cannot: none
/// was ever handed out, so whatever was passed is not one, and the call
/// fails with ERROR_INVALID_HANDLE rather than pretending a composition
/// window will now appear.
#[unsafe(no_mangle)]
pub extern "win64" fn ImmAssociateContextEx(_window: Handle, context: Handle, flags: u32) -> i32 {
    const IACE_DEFAULT: u32 = 0x0010;
    if context.is_null() || flags & IACE_DEFAULT != 0 {
        return 1;
    }
    unsafe { SetLastError(6) };
    0
}

/// The conversion and sentence modes of a context. There is no context
/// to have them - every caller got null from ImmGetContext - so this
/// fails, as Windows does when handed a null context, and writes
/// nothing.
#[unsafe(no_mangle)]
pub extern "win64" fn ImmGetConversionStatus(
    _context: Handle, _conversion: *mut u32, _sentence: *mut u32,
) -> i32 {
    0
}

/// Tells the input method to open, close or cancel a composition. There
/// is no input method to tell, so this fails, as for a null context.
#[unsafe(no_mangle)]
pub extern "win64" fn ImmNotifyIME(
    _context: Handle, _action: u32, _index: u32, _value: u32,
) -> i32 {
    0
}

/// Replaces a composition string. There is no composition to replace,
/// so this fails, as for a null context.
#[unsafe(no_mangle)]
pub extern "win64" fn ImmSetCompositionStringW(
    _context: Handle, _index: u32, _composition: *const c_void, _composition_length: u32,
    _reading: *const c_void, _reading_length: u32,
) -> i32 {
    0
}
