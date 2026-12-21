//! `ole32.dll`: COM, enough of it to say there is none.
//!
//! A program calls `CoInitialize` near the top of `main` whether or not
//! it will ever make an object, because a library it links might. So
//! the initialise calls succeed - there is nothing to set up and
//! nothing to fail - and the one call that would actually hand back an
//! object refuses with a real COM error rather than a null a program
//! might dereference.
//!
//! `REGDB_E_CLASSNOTREG` is the honest refusal: the class is not
//! registered on this machine, which is true, and is an error every
//! program that uses COM optionally already knows how to take.

#![no_std]
#![allow(non_snake_case)]

use core::ffi::c_void;

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {
        core::hint::spin_loop();
    }
}

/// S_OK, and nothing happened.
#[unsafe(no_mangle)]
pub extern "win64" fn CoInitialize(_reserved: *mut c_void) -> i32 {
    0
}

/// The threading model is accepted and ignored: there is one
/// apartment here and every thread is in it.
#[unsafe(no_mangle)]
pub extern "win64" fn CoInitializeEx(
    _reserved: *mut c_void, _model: u32,
) -> i32 {
    0
}

#[unsafe(no_mangle)]
pub extern "win64" fn CoUninitialize() {}

/// 0x80040154 - the class is not registered. A program asking for a
/// shell link or a drop target gets a refusal it has a path for,
/// instead of a null pointer it does not.
#[unsafe(no_mangle)]
pub extern "win64" fn CoCreateInstance(
    _class: *const u8, _outer: *mut c_void, _context: u32,
    _iid: *const u8, out: *mut *mut c_void,
) -> i32 {
    if !out.is_null() {
        unsafe { out.write(core::ptr::null_mut()) };
    }
    0x8004_0154u32 as i32
}

/// Memory COM would have freed. Nothing was ever allocated through
/// this library, so there is nothing to free.
#[unsafe(no_mangle)]
pub extern "win64" fn CoTaskMemFree(_at: *mut c_void) {}
