//! `version.dll`: a file's version resource, which nothing here reads
//! yet.
//!
//! DXVK's dxgi.dll imports `GetFileVersionInfoSizeA`,
//! `GetFileVersionInfoA` and `VerQueryValueA` (read off its import
//! table) to log which version of a program or driver it is running
//! under. Unity reads driver versions the same way. Both treat a
//! failure as "version unknown" and carry on.
//!
//! Reading a version resource means finding RT_VERSION in a file's
//! resource directory and walking the VS_VERSIONINFO tree under it. None
//! of that is written, so these fail - and say why truthfully:
//!
//! - A file that is not there fails the way the file system says it is
//!   not there: the error `GetFileAttributesA` set is left in place
//!   (ERROR_FILE_NOT_FOUND, usually).
//! - A file that is there fails with ERROR_NOT_SUPPORTED, not with
//!   ERROR_RESOURCE_TYPE_NOT_FOUND. The second is what Windows says of a
//!   file with no version resource, and most of the files a program asks
//!   about - its own executable, a driver - have one. Saying otherwise
//!   would be this library claiming to have looked.
//!
//! `GetFileVersionInfoSize*` returns zero on failure, and
//! `GetFileVersionInfo*` and `VerQueryValue*` return FALSE (Microsoft's
//! documentation of each). `VerQueryValue*` is handed a block that
//! `GetFileVersionInfo*` never filled, so the named value does not exist
//! in it: FALSE, with the out-pointers cleared.

#![no_std]
#![allow(non_snake_case)]

use core::ffi::c_void;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn SetLastError(code: u32);
    fn GetFileAttributesA(name: *const u8) -> u32;
}

const ERROR_FILE_NOT_FOUND: u32 = 2;
const ERROR_NOT_SUPPORTED: u32 = 50;
const INVALID_FILE_ATTRIBUTES: u32 = u32::MAX;

#[unsafe(no_mangle)]
pub extern "system" fn DllMain(_module: *mut c_void, _reason: u32, _reserved: *mut c_void) -> i32 {
    1
}

/// Why a version resource cannot be had for this file. Sets the error
/// and returns nothing: every caller fails the same way.
fn refuse_narrow(name: *const u8) {
    if name.is_null() {
        unsafe { SetLastError(ERROR_FILE_NOT_FOUND) };
        return;
    }
    if unsafe { GetFileAttributesA(name) } == INVALID_FILE_ATTRIBUTES {
        // GetFileAttributesA's own error stands.
        return;
    }
    unsafe { SetLastError(ERROR_NOT_SUPPORTED) };
}

/// The same for a UTF-16 name, narrowed first. Every name this system
/// stores is ASCII; a name that is not cannot be on its disks.
fn refuse_wide(name: *const u16) {
    // Uninitialised rather than zeroed: zeroing compiles to a call to
    // `memset`, and there is no C runtime here to provide one. Every
    // byte read is written first.
    let mut buffer = core::mem::MaybeUninit::<[u8; 260]>::uninit();
    let narrow = buffer.as_mut_ptr() as *mut u8;
    const ROOM: usize = 260;
    if name.is_null() {
        refuse_narrow(core::ptr::null());
        return;
    }
    let mut n = 0;
    loop {
        let c = unsafe { name.add(n).read_unaligned() };
        if c == 0 {
            break;
        }
        if c >= 0x80 || n + 1 >= ROOM {
            unsafe { SetLastError(ERROR_FILE_NOT_FOUND) };
            return;
        }
        unsafe { narrow.add(n).write(c as u8) };
        n += 1;
    }
    unsafe { narrow.add(n).write(0) };
    refuse_narrow(narrow);
}

fn clear_handle(handle: *mut u32) {
    if !handle.is_null() {
        unsafe { handle.write_unaligned(0) };
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn GetFileVersionInfoSizeA(name: *const u8, handle: *mut u32) -> u32 {
    clear_handle(handle);
    refuse_narrow(name);
    0
}

#[unsafe(no_mangle)]
pub extern "system" fn GetFileVersionInfoSizeW(name: *const u16, handle: *mut u32) -> u32 {
    clear_handle(handle);
    refuse_wide(name);
    0
}

#[unsafe(no_mangle)]
pub extern "system" fn GetFileVersionInfoA(
    name: *const u8, _handle: u32, _size: u32, _data: *mut c_void,
) -> i32 {
    refuse_narrow(name);
    0
}

#[unsafe(no_mangle)]
pub extern "system" fn GetFileVersionInfoW(
    name: *const u16, _handle: u32, _size: u32, _data: *mut c_void,
) -> i32 {
    refuse_wide(name);
    0
}

fn no_value(out: *mut *mut c_void, length: *mut u32) -> i32 {
    unsafe {
        if !out.is_null() {
            out.write_unaligned(core::ptr::null_mut());
        }
        if !length.is_null() {
            length.write_unaligned(0);
        }
    }
    0
}

#[unsafe(no_mangle)]
pub extern "system" fn VerQueryValueA(
    _block: *const c_void, _sub: *const u8, out: *mut *mut c_void, length: *mut u32,
) -> i32 {
    no_value(out, length)
}

#[unsafe(no_mangle)]
pub extern "system" fn VerQueryValueW(
    _block: *const c_void, _sub: *const u16, out: *mut *mut c_void, length: *mut u32,
) -> i32 {
    no_value(out, length)
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {
        core::hint::spin_loop();
    }
}
