//! What version a file says it is. Chromium asks kernel32.dll as it
//! starts, and stops if it is not told (design/CHROMIUM.md).
//!
//! The answers are Windows 11's, and the group runs there too
//! (`apitest only version nowrite`); it writes nothing.

use core::ffi::c_void;
use core::ptr::null_mut;

use crate::{check, check_val, last_error, section, set_last_error, w, wide_eq};

#[link(name = "version", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetFileVersionInfoSizeW(name: *const u16, handle: *mut u32) -> u32;
    fn GetFileVersionInfoSizeA(name: *const u8, handle: *mut u32) -> u32;
    fn GetFileVersionInfoW(name: *const u16, handle: u32, room: u32, into: *mut u8) -> i32;
    fn VerQueryValueW(copy: *mut u8, path: *const u16, out: *mut *mut c_void, count: *mut u32) -> i32;
    fn VerQueryValueA(copy: *mut u8, path: *const u8, out: *mut *mut c_void, count: *mut u32) -> i32;
}

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetModuleFileNameW(module: *mut c_void, into: *mut u16, room: u32) -> u32;
}

/// More than either system's libraries need. One of these, made once: a
/// second would take a stack frame past the page it may be.
const ROOM: usize = 2400;

/// One file's copy, and what there is in it.
unsafe fn read(name: *const u16, copy: &mut [u8; ROOM]) -> u32 {
    unsafe {
        let mut handle = 7;
        let size = GetFileVersionInfoSizeW(name, &mut handle);
        if handle != 0 || size == 0 || size as usize > ROOM {
            return 0;
        }
        if GetFileVersionInfoW(name, 0, size, copy.as_mut_ptr()) == 0 { 0 } else { size }
    }
}

fn libraries(copy: &mut [u8; ROOM]) {
    unsafe {
        for (name, what) in [
            (w!("kernel32.dll").as_ptr(), b"kernel32.dll says it is version 10.0" as &[u8]),
            (w!("ntdll.dll").as_ptr(), b"and ntdll.dll"),
            (w!("version").as_ptr(), b"and version.dll, asked for without its extension"),
        ] {
            let size = read(name, copy);
            let (mut at, mut n) = (null_mut(), 0);
            let ok = size != 0 && VerQueryValueW(copy.as_mut_ptr(), w!("\\").as_ptr(), &mut at, &mut n) != 0 && n == 52;
            let numbers = at as *const u32;
            check_val(ok && numbers.read_unaligned() == 0xFEEF_04BD && numbers.add(2).read_unaligned() == 0xA_0000,
                      what, size as u64);
        }
        let (mut at, mut n) = (null_mut(), 0);
        let path = w!("\\VarFileInfo\\Translation").as_ptr();
        check(VerQueryValueW(copy.as_mut_ptr(), path, &mut at, &mut n) != 0 && n == 4
              && (at as *const u32).read_unaligned() == 0x04B0_0409, b"its text is American English in UTF-16");
        let path = w!("\\stringfileinfo\\040904b0\\originalfilename").as_ptr();
        check(VerQueryValueW(copy.as_mut_ptr(), path, &mut at, &mut n) != 0
              && (wide_eq(at as *const u16, "version.dll") || wide_eq(at as *const u16, "VERSION.DLL")) && n == 12,
              b"a name in it is found whatever its case, and its length counts the NUL");
        let path = b"\\StringFileInfo\\040904B0\\OriginalFilename\0";
        let ok = VerQueryValueA(copy.as_mut_ptr(), path.as_ptr(), &mut at, &mut n) != 0 && n == 12;
        check(ok && (at as *const u8).read() | 0x20 == b'v' && (at as *const u8).add(11).read() == 0,
              b"the A call gives it in the ANSI page");
        let before = at;
        set_last_error(0);
        let path = w!("\\StringFileInfo\\040904B0\\Nothing").as_ptr();
        let found = VerQueryValueW(copy.as_mut_ptr(), path, &mut at, &mut n);
        check_val(found == 0 && n == 0 && at == before && last_error() == 1813,
                  b"a name not in it: ERROR_RESOURCE_TYPE_NOT_FOUND, no length, the pointer left", last_error() as u64);
    }
}

fn refusals(copy: &mut [u8; ROOM]) {
    unsafe {
        let mut own = [0u16; 512];
        GetModuleFileNameW(null_mut(), own.as_mut_ptr(), 511);
        for (name, error, what) in [
            (own.as_ptr(), 1813, b"a program with no version: ERROR_RESOURCE_TYPE_NOT_FOUND" as &[u8]),
            (w!("nosuch.dll").as_ptr(), 2, b"a file that is not there: ERROR_FILE_NOT_FOUND"),
            (w!("C:\\nosuch\\a.dll").as_ptr(), 2, b"nor its directory: the same"),
            (w!("C:\\").as_ptr(), 1812, b"a directory: ERROR_RESOURCE_DATA_NOT_FOUND"),
            (w!("").as_ptr(), 1812, b"no name: the same"),
        ] {
            set_last_error(0);
            let size = GetFileVersionInfoSizeW(name, null_mut());
            check_val(size == 0 && last_error() == error, what, last_error() as u64);
        }
        set_last_error(0);
        let size = GetFileVersionInfoSizeA(b"nosuch.dll\0".as_ptr(), null_mut());
        check(size == 0 && last_error() == 2, b"the A call says the same of a file that is not there");
        set_last_error(0);
        let ok = GetFileVersionInfoW(w!("version.dll").as_ptr(), 0, 50, copy.as_mut_ptr());
        check_val(ok == 0 && last_error() == 122, b"too little room: ERROR_INSUFFICIENT_BUFFER", last_error() as u64);
        let ok = GetFileVersionInfoW(w!("version.dll").as_ptr(), 0, 400, copy.as_mut_ptr());
        let (mut at, mut n) = (null_mut(), 0);
        check(ok != 0 && VerQueryValueW(copy.as_mut_ptr(), w!("\\").as_ptr(), &mut at, &mut n) != 0 && n == 52,
              b"room for some of it: the numbers are there");
        let path = w!("\\StringFileInfo\\040904B0\\ProductVersion").as_ptr();
        check(VerQueryValueW(copy.as_mut_ptr(), path, &mut at, &mut n) == 0, b"and what was cut off is not found");
    }
}

pub fn run() {
    section(b"versions");
    let mut copy = [0u8; ROOM];
    libraries(&mut copy);
    refusals(&mut copy);
}
