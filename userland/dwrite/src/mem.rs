//! What the compiler assumes exists.
//!
//! This library links no C runtime, and the compiler turns an array
//! initialiser into `memset`, a struct copy into `memcpy` and a frame
//! over a page into a call to `__chkstk` regardless. Importing them would
//! mean this library could not be loaded before whatever provided them,
//! so they are here, as in crypt32.
//!
//! Copying and filling are the processor's own string instructions: a
//! picture of a page of text is cleared and copied through these.

use core::arch::asm;
use core::ffi::c_void;

#[unsafe(no_mangle)]
pub unsafe extern "C" fn memset(to: *mut c_void, value: i32, n: usize) -> *mut c_void {
    unsafe {
        asm!("rep stosb", inout("rcx") n => _, inout("rdi") to => _, in("al") value as u8,
            options(nostack, preserves_flags));
    }
    to
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn memcpy(to: *mut c_void, from: *const c_void, n: usize) -> *mut c_void {
    unsafe {
        asm!("rep movsb", inout("rcx") n => _, inout("rdi") to => _, inout("rsi") from => _,
            options(nostack, preserves_flags));
    }
    to
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn memmove(to: *mut c_void, from: *const c_void, n: usize) -> *mut c_void {
    if (to as usize).wrapping_sub(from as usize) >= n {
        return unsafe { memcpy(to, from, n) };
    }
    // The end of what is read is where writing would begin, so from the
    // end backwards.
    unsafe {
        asm!("std", "rep movsb", "cld", inout("rcx") n => _,
            inout("rdi") (to as usize + n).wrapping_sub(1) => _,
            inout("rsi") (from as usize + n).wrapping_sub(1) => _, options(nostack));
    }
    to
}

/// Volatile, so that the optimiser cannot see a comparison here and call
/// the function being defined.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn memcmp(a: *const c_void, b: *const c_void, n: usize) -> i32 {
    let (a, b) = (a as *const u8, b as *const u8);
    for i in 0..n {
        let (x, y) = unsafe { (a.add(i).read_volatile(), b.add(i).read_volatile()) };
        if x != y {
            return x as i32 - y as i32;
        }
    }
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bcmp(a: *const c_void, b: *const c_void, n: usize) -> i32 {
    unsafe { memcmp(a, b, n) }
}

/// How long a wide string is, for the windows crate, which takes every
/// `PCWSTR` apart with it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wcslen(s: *const u16) -> usize {
    let mut n = 0;
    while unsafe { s.add(n).read_volatile() } != 0 {
        n += 1;
    }
    n
}

/// The handler named by the unwinding tables of Rust's own `alloc`, which
/// is built to unwind. This library is built to stop at a panic, so
/// nothing here ever unwinds and it is never called.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __CxxFrameHandler3() -> ! {
    unsafe { asm!("ud2", options(noreturn)) }
}

#[unsafe(no_mangle)]
pub static _fltused: i32 = 0;

/// The stack probe the compiler calls before a frame over a page: it
/// touches each page of the new frame in turn, top down. `rax` is the
/// frame's size, and every register but the flags comes back as it went
/// in.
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
