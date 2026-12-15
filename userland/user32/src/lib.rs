//! `user32.dll`: windows, and there are none.
//!
//! Every function here reports that there is no window and no message,
//! which is the truth. A program that asks for a message and is told
//! there is none goes round its loop again; a program handed a
//! fabricated message dispatches it to a window procedure that was never
//! registered.
//!
//! This library exists so a console program that was linked against
//! `user32` for one or two calls can run. A program that genuinely wants
//! a window needs Stage 2, which is a window system rather than a file
//! of refusals.

#![no_std]
#![allow(non_snake_case)]

use core::ffi::c_void;

/// `MSG`, which has to be the right size even when it is never filled:
/// a program allocates one on its stack and passes a pointer, and
/// writing fewer bytes than it reserved is fine while writing more is
/// not.
#[repr(C)]
pub struct Msg {
    pub window: *mut c_void,
    pub message: u32,
    pub wparam: usize,
    pub lparam: isize,
    pub time: u32,
    pub x: i32,
    pub y: i32,
    pub private: u32,
}

/// No message is waiting, and none ever will be. A peek that reports
/// nothing is exactly what a program's idle path is written for.
#[unsafe(no_mangle)]
pub extern "win64" fn PeekMessageA(
    _msg: *mut Msg, _window: *mut c_void, _first: u32, _last: u32, _remove: u32,
) -> i32 { 0 }

#[unsafe(no_mangle)]
pub extern "win64" fn TranslateMessage(_msg: *const Msg) -> i32 { 0 }

#[unsafe(no_mangle)]
pub extern "win64" fn DispatchMessageA(_msg: *const Msg) -> isize { 0 }

/// Nothing is minimised and nothing is visible, because nothing is a
/// window. Both answers are false and both are correct.
#[unsafe(no_mangle)]
pub extern "win64" fn IsIconic(_window: *mut c_void) -> i32 { 0 }

#[unsafe(no_mangle)]
pub extern "win64" fn IsWindowVisible(_window: *mut c_void) -> i32 { 0 }

/// Returns whether the window had been visible, which it had not.
#[unsafe(no_mangle)]
pub extern "win64" fn ShowWindow(_window: *mut c_void, _how: i32) -> i32 { 0 }

/// Waits for a message or a handle. There are no messages, so this is a
/// wait on the handles alone - and with nothing here able to signal one,
/// it reports the timeout immediately rather than blocking forever. A
/// program that spins is better than a program that stops.
#[unsafe(no_mangle)]
pub extern "win64" fn MsgWaitForMultipleObjects(
    _count: u32, _handles: *const *mut c_void, _all: i32, _millis: u32, _mask: u32,
) -> u32 {
    // WAIT_TIMEOUT.
    0x102
}

#[unsafe(no_mangle)]
pub extern "system" fn DllMain(_module: *mut c_void, _reason: u32, _reserved: *mut c_void) -> i32 { 1 }

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop { core::hint::spin_loop(); }
}
