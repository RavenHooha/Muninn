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
//!
//! Two jobs here are real, because a program cannot start without them:
//! splitting a command line into arguments (`CommandLineToArgvW`, which
//! a Unity player calls before anything else), and saying where the
//! user's folders are (`SHGetKnownFolderPath`, `SHGetFolderPathW`) -
//! which is where a game writes its log and its settings. See `folders`
//! for where those are on this machine and why.

#![no_std]
#![allow(non_snake_case)]

use core::ffi::c_void;

mod arguments;
mod folders;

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

/// Copying, moving, renaming and deleting whole sets of files, with the
/// shell's progress window and its recycle bin. Refused: ERROR_NOT_SUPPORTED,
/// returned and set as the last error. None of it is here - there is no
/// recycle bin to move to, and a partial version that deleted where the
/// program asked for "undoable" would be worse than a refusal - and a
/// program uses it for housekeeping it can live without. Nothing is
/// reported as aborted by the user, because no user was asked.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SHFileOperationW(operation: *mut u8) -> i32 {
    const ERROR_NOT_SUPPORTED: u32 = 50;
    if !operation.is_null() {
        // fAnyOperationsAborted, after hwnd, wFunc, pFrom, pTo and fFlags.
        unsafe { (operation.add(36) as *mut i32).write_unaligned(0) };
    }
    unsafe { folders::SetLastError(ERROR_NOT_SUPPORTED) };
    ERROR_NOT_SUPPORTED as i32
}
