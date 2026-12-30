//! Letters made large and small. A value with nothing in its high half is
//! one letter and comes back as one; anything else is a string, changed
//! where it is.

use crate::wm::{narrowed, widened};

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn LCMapStringW(locale: u32, flags: u32, from: *const u16, n: i32, into: *mut u16, room: i32) -> i32;
}

// ---- the OEM page -----------------------------------------------------------
//
// The page a console's bytes are in, 437 here. Asked of Windows 11 for
// every character and byte: to it is kernel32's conversion with `_` for
// what the page has not got; from it, kernel32's to wide and on to the
// ANSI page, but for three control bytes that are taken for the pictures
// the screen shows for them - the sun, the pilcrow and the section sign.

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn MultiByteToWideChar(page: u32, flags: u32, from: *const u8, n: i32, into: *mut u16, room: i32) -> i32;
    fn WideCharToMultiByte(
        page: u32, flags: u32, from: *const u16, n: i32, into: *mut u8, room: i32, default: *const u8, used: *mut i32,
    ) -> i32;
}

const CP_ACP: u32 = 0;
const CP_OEMCP: u32 = 1;

/// `n` wide characters as that many bytes of the OEM page. No terminator
/// is looked for or written.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CharToOemBuffW(from: *const u16, into: *mut u8, n: u32) -> i32 {
    if from.is_null() || into.is_null() {
        return 0;
    }
    for i in 0..n as usize {
        unsafe { WideCharToMultiByte(CP_OEMCP, 0, from.add(i), 1, into.add(i), 1, b"_".as_ptr(), core::ptr::null_mut()) };
    }
    1
}

/// `n` bytes of the OEM page as that many of the ANSI page. The two may
/// be one buffer.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn OemToCharBuffA(from: *const u8, into: *mut u8, n: u32) -> i32 {
    if from.is_null() || into.is_null() {
        return 0;
    }
    for i in 0..n as usize {
        unsafe {
            let byte = from.add(i).read();
            let ansi = match byte {
                0x0F => 0xA4,
                0x14 => 0xB6,
                0x15 => 0xA7,
                _ => {
                    let (mut wide, mut ansi) = (0u16, byte);
                    MultiByteToWideChar(CP_OEMCP, 0, &byte, 1, &mut wide, 1);
                    WideCharToMultiByte(CP_ACP, 0, &wide, 1, &mut ansi, 1, core::ptr::null(), core::ptr::null_mut());
                    ansi
                }
            };
            into.add(i).write(ansi);
        }
    }
    1
}

/// The same of a string, with its end.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn OemToCharA(from: *const u8, into: *mut u8) -> i32 {
    if from.is_null() || into.is_null() {
        return 0;
    }
    let mut n = 0;
    // Volatile, or the loop is made a call to `strlen`.
    while unsafe { from.add(n).read_volatile() } != 0 {
        n += 1;
    }
    unsafe { OemToCharBuffA(from, into, n as u32 + 1) }
}

const LOWER: u32 = 0x100;
const UPPER: u32 = 0x200;

unsafe fn wide(text: *mut u16, n: usize, how: u32) {
    if n > 0 {
        unsafe { LCMapStringW(0x409, how, text, n as i32, text, n as i32) };
    }
}

unsafe fn wide_or_one(text: *mut u16, how: u32) -> *mut u16 {
    unsafe {
        if text as usize <= 0xFFFF {
            let mut c = text as usize as u16;
            wide(&mut c, 1, how);
            return c as usize as *mut u16;
        }
        let mut n = 0;
        // Volatile, or the loop is made a call to `wcslen`.
        while text.add(n).read_volatile() != 0 {
            n += 1;
        }
        wide(text, n, how);
        text
    }
}

/// The narrow forms, by way of the wide: in this code page a letter and its
/// other case are one byte each, so the length does not change.
unsafe fn narrow(text: *mut u8, n: usize, how: u32) {
    unsafe {
        for i in 0..n {
            let p = text.add(i);
            let one = [p.read(), 0];
            let mut w = widened(one.as_ptr());
            wide(w.as_mut_ptr(), w.len(), how);
            if let [b] = narrowed(&w)[..] {
                p.write(b);
            }
        }
    }
}

unsafe fn narrow_or_one(text: *mut u8, how: u32) -> *mut u8 {
    unsafe {
        if text as usize <= 0xFFFF {
            let mut c = text as usize as u8;
            narrow(&mut c, 1, how);
            return c as usize as *mut u8;
        }
        let mut n = 0;
        while text.add(n).read_volatile() != 0 {
            n += 1;
        }
        narrow(text, n, how);
        text
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CharUpperW(text: *mut u16) -> *mut u16 { unsafe { wide_or_one(text, UPPER) } }
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CharLowerW(text: *mut u16) -> *mut u16 { unsafe { wide_or_one(text, LOWER) } }
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CharUpperA(text: *mut u8) -> *mut u8 { unsafe { narrow_or_one(text, UPPER) } }
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CharLowerA(text: *mut u8) -> *mut u8 { unsafe { narrow_or_one(text, LOWER) } }

/// The counted forms say how many they changed.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CharUpperBuffW(text: *mut u16, n: u32) -> u32 {
    unsafe { wide(text, n as usize, UPPER) };
    n
}
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CharLowerBuffW(text: *mut u16, n: u32) -> u32 {
    unsafe { wide(text, n as usize, LOWER) };
    n
}
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CharUpperBuffA(text: *mut u8, n: u32) -> u32 {
    unsafe { narrow(text, n as usize, UPPER) };
    n
}
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CharLowerBuffA(text: *mut u8, n: u32) -> u32 {
    unsafe { narrow(text, n as usize, LOWER) };
    n
}
