//! `comdlg32.dll`: the common dialogs - and, for choosing a file, the
//! Windows side of Muninn's own file picker.
//!
//! Muninn has one way of asking a person for a file, and it is not a
//! part of this library: it is a program of the desktop's,
//! `userland/picker`, which any program of any kind reaches through a
//! few lines of text over a pipe (ARCHITECTURE.md, "Choosing a file").
//! What is here is what turns a Windows program's way of asking into
//! those lines and the answer back into what the program expects:
//! `GetOpenFileName` and `GetSaveFileName` with their one structure
//! (ofn.rs), and the `IFileOpenDialog` and `IFileSaveDialog` objects
//! (dialog.rs), both through ask.rs, which is the only file that knows
//! the picker is there.
//!
//! The Font and Colour dialogs are a different matter. Each is a dialog
//! of Windows' own with nothing behind it here, so each answers the way
//! a dialog answers when the person presses Cancel: zero, with the
//! extended error left at zero too, because nothing went wrong - nobody
//! chose anything. A program told "the dialog failed" may give up or
//! show an error; a program told "cancelled" carries on with the font
//! or the colour it had.

#![no_std]
#![allow(non_snake_case)]

extern crate alloc;

mod ask;
#[path = "../../common/bare.rs"]
mod bare;
#[path = "../../common/com.rs"]
mod com;
mod dialog;
mod error;
#[path = "../../common/heap.rs"]
mod heap;
mod ofn;
#[path = "../../common/sync.rs"]
#[allow(dead_code)]
mod sync;

/// Cancelled, as far as any caller can tell.
#[unsafe(no_mangle)]
pub extern "win64" fn ChooseFontA(_cf: *mut u8) -> i32 {
    error::set_extended(0);
    0
}

#[unsafe(no_mangle)]
pub extern "win64" fn ChooseColorA(_cc: *mut u8) -> i32 {
    error::set_extended(0);
    0
}

/// The handler named by the unwinding tables of Rust's own `alloc`, which
/// is built to unwind. This library is built to stop at a panic, so
/// nothing here ever unwinds and it is never called.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __CxxFrameHandler3() -> ! {
    unsafe { core::arch::asm!("ud2", options(noreturn)) }
}
