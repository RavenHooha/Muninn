//! What the compiler assumes exists.
//!
//! This library links no C runtime, and the compiler turns an array
//! initialiser into `memset`, a struct copy into `memcpy` and a frame
//! over a page into a call to `__chkstk` regardless. Importing them from
//! elsewhere would mean this library could not be loaded before whatever
//! provided them, so they are here. Small and obvious on purpose: they
//! are not the interesting part of anything.

use core::ffi::c_void;

#[unsafe(no_mangle)]
pub unsafe extern "C" fn memset(to: *mut c_void, value: i32, n: usize) -> *mut c_void {
    let to = to as *mut u8;
    for i in 0..n {
        unsafe { *to.add(i) = value as u8 };
    }
    to as *mut c_void
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn memcpy(to: *mut c_void, from: *const c_void, n: usize) -> *mut c_void {
    let (to, from) = (to as *mut u8, from as *const u8);
    for i in 0..n {
        unsafe { *to.add(i) = *from.add(i) };
    }
    to as *mut c_void
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn memmove(to: *mut c_void, from: *const c_void, n: usize) -> *mut c_void {
    let (to, from) = (to as *mut u8, from as *const u8);
    // Backwards when they overlap the wrong way, which is the whole
    // difference between this and `memcpy`.
    if (to as usize) < (from as usize) {
        for i in 0..n {
            unsafe { *to.add(i) = *from.add(i) };
        }
    } else {
        for i in (0..n).rev() {
            unsafe { *to.add(i) = *from.add(i) };
        }
    }
    to as *mut c_void
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn memcmp(a: *const c_void, b: *const c_void, n: usize) -> i32 {
    let (a, b) = (a as *const u8, b as *const u8);
    for i in 0..n {
        let (x, y) = unsafe { (*a.add(i), *b.add(i)) };
        if x != y {
            return x as i32 - y as i32;
        }
    }
    0
}

/// The stack probe the compiler calls before a frame over a page: it
/// touches each page of the new frame in turn, top down, so a stack that
/// grows on touch grows in order. `rax` is the frame's size, and every
/// register but the flags comes back as it went in.
///
/// The demangler's working store is most of a page, so a frame that
/// holds it and anything else crosses the line.
#[unsafe(naked)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __chkstk() {
    core::arch::naked_asm!(
        "push rcx",
        "push rax",
        "lea rcx, [rsp + 24]",
        "2:",
        "cmp rax, 0x1000",
        "jb 3f",
        "sub rcx, 0x1000",
        "test [rcx], rcx",
        "sub rax, 0x1000",
        "jmp 2b",
        "3:",
        "sub rcx, rax",
        "test [rcx], rcx",
        "pop rax",
        "pop rcx",
        "ret",
    );
}
