//! `shell32.dll`: the shell, which on this machine is the prompt.
//!
//! What is real is what a program asks the shell because it is the one
//! that knows: how a command line splits into arguments (`arguments`),
//! where the user's folders are (`folders`), what files a dropped or
//! copied list names (`drop`), which places there are below the desktop
//! and what they are called (`places`, `items`), and starting a program
//! by name (`run`).
//!
//! What is refused is what the shell would do with the user's choices,
//! because nobody has made any: opening a document or an address in the
//! program chosen for it, and the pictures of a theme. Each says so with
//! the error Windows documents for it, and none of them puts up a
//! window.

#![no_std]
#![allow(non_snake_case)]

extern crate alloc;

use core::ffi::c_void;

mod arguments;
mod arrays;
#[path = "../../common/bare.rs"]
mod bare;
#[path = "../../common/com.rs"]
mod com;
mod drop;
mod folders;
#[path = "../../common/heap.rs"]
mod heap;
mod items;
mod places;
mod run;
mod wanted_by_chromium;

type Handle = *mut c_void;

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

/// One of the pictures the shell has for ordinary things: a folder, a
/// printer, a warning. They are the theme's, and there is no theme here:
/// a picture that exists on Windows is ERROR_FILE_NOT_FOUND, and a
/// program draws its own or none. A number that is no picture, or a
/// structure of another size, is E_INVALIDARG.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SHGetStockIconInfo(which: i32, _wanted: u32, info: *mut u8) -> i32 {
    /// SHSTOCKICONINFO: its size, an icon, two numbers and a path.
    const SIZE: u32 = 544;
    /// SIID_MAX_ICONS.
    const PICTURES: i32 = 181;
    if info.is_null()
        || unsafe { (info as *const u32).read_unaligned() } != SIZE
        || !(0..PICTURES).contains(&which)
    {
        return com::E_INVALIDARG;
    }
    places::NOT_FOUND
}

/// Which shell this is, in a DLLVERSIONINFO, the short form only. Windows
/// 11 says 10.0.10586 whatever it is, and so does this. A Unity player
/// without a window asks before it does anything, and goes no further
/// without an answer.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn DllGetVersion(info: *mut u32) -> i32 {
    const SIZE: u32 = 20;
    const DLLVER_PLATFORM_NT: u32 = 2;
    if info.is_null() || unsafe { info.read_unaligned() } != SIZE {
        return com::E_INVALIDARG;
    }
    for (i, v) in [10, 0, 10586, DLLVER_PLATFORM_NT].into_iter().enumerate() {
        unsafe { info.add(1 + i).write_unaligned(v) };
    }
    com::S_OK
}
