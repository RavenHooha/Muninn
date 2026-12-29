//! `comdlg32.dll`: the common dialogs, which need a dialog manager.
//!
//! Open, Save, Font and Colour are each a dialog built from a template
//! and a set of standard controls, and this kernel has neither yet. So
//! every one of them answers the way a dialog answers when the user
//! presses Cancel: zero, with the extended error left at zero too,
//! because nothing went wrong - the user simply did not choose
//! anything.
//!
//! That distinction is the point of this file. A program told "the
//! dialog failed" may give up or show an error; a program told "the
//! user cancelled" carries on with what it had. The second is both
//! more useful and more true, since there is no user able to choose.
//!
//! This is the file to delete first when the dialog manager lands.

#![no_std]
#![allow(non_snake_case)]

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    // An illegal instruction, which the kernel reports with the name of
    // this library and the address, and which ends the program. Spinning
    // here left it running with nothing said.
    unsafe { core::arch::asm!("ud2", options(noreturn)) }
}

/// Cancelled, as far as any caller can tell.
#[unsafe(no_mangle)]
pub extern "win64" fn GetOpenFileNameA(_ofn: *mut u8) -> i32 {
    0
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetOpenFileNameW(_ofn: *mut u8) -> i32 {
    0
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetSaveFileNameA(_ofn: *mut u8) -> i32 {
    0
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetSaveFileNameW(_ofn: *mut u8) -> i32 {
    0
}

#[unsafe(no_mangle)]
pub extern "win64" fn ChooseFontA(_cf: *mut u8) -> i32 {
    0
}

#[unsafe(no_mangle)]
pub extern "win64" fn ChooseColorA(_cc: *mut u8) -> i32 {
    0
}

/// What went wrong with the last dialog: nothing.
#[unsafe(no_mangle)]
pub extern "win64" fn CommDlgExtendedError() -> u32 {
    0
}
