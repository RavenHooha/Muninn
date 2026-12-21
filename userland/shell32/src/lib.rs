//! `shell32.dll`: the shell, which on this machine is the prompt.
//!
//! PuTTY names one function here and it is the one every Windows
//! program names: `ShellExecute`, to open a help file or a web page
//! in whatever the user has chosen for it. Nothing here has chosen
//! anything, so the call reports that no application is associated -
//! a documented return a program already handles, usually by showing
//! a message.
//!
//! Drag-and-drop is the other half of this library's usual job, and a
//! window that never accepts a drop never asks.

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

/// SE_ERR_NOASSOC (31): there is no application associated with the
/// file. Returns above 32 mean success, so this is unambiguous.
#[unsafe(no_mangle)]
pub extern "win64" fn ShellExecuteA(
    _window: Handle, _verb: *const u8, _file: *const u8,
    _params: *const u8, _dir: *const u8, _show: i32,
) -> Handle {
    31 as Handle
}

#[unsafe(no_mangle)]
pub extern "win64" fn ShellExecuteW(
    _window: Handle, _verb: *const u16, _file: *const u16,
    _params: *const u16, _dir: *const u16, _show: i32,
) -> Handle {
    31 as Handle
}

/// How many files were dropped on a window: none, since nothing here
/// drags.
#[unsafe(no_mangle)]
pub extern "win64" fn DragQueryFileA(
    _drop: Handle, _index: u32, _buf: *mut u8, _len: u32,
) -> u32 {
    0
}

#[unsafe(no_mangle)]
pub extern "win64" fn DragFinish(_drop: Handle) {}

#[unsafe(no_mangle)]
pub extern "win64" fn DragAcceptFiles(_window: Handle, _accept: i32) {}
