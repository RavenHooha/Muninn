//! Letters made large and small. A value with nothing in its high half is
//! one letter and comes back as one; anything else is a string, changed
//! where it is.

use crate::wm::{narrowed, widened};

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn LCMapStringW(locale: u32, flags: u32, from: *const u16, n: i32, into: *mut u16, room: i32) -> i32;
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
