//! What a library without a C runtime has to bring itself: the entry
//! point, what to do on a panic, and the four calls the compiler makes
//! for copying, clearing and comparing memory. Included by path.
//!
//! The loops read and write volatile, so that the compiler does not see
//! in `memcpy` a `memcpy` and make it call itself.

use core::ffi::c_void;

#[unsafe(no_mangle)]
pub extern "system" fn DllMain(_module: *mut c_void, _reason: u32, _reserved: *mut c_void) -> i32 {
    1
}

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetCurrentProcess() -> *mut c_void;
    fn TerminateProcess(process: *mut c_void, code: u32) -> i32;
}

/// A panic is a mistake in the library, and there is nobody to hand it
/// to: the program ends, as it does on Windows when a system library
/// finds its own state broken, with STATUS_FAIL_FAST_EXCEPTION.
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {
        unsafe { TerminateProcess(GetCurrentProcess(), 0xC000_0602) };
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn memset(to: *mut c_void, value: i32, n: usize) -> *mut c_void {
    for i in 0..n {
        unsafe { (to as *mut u8).add(i).write_volatile(value as u8) };
    }
    to
}

#[unsafe(no_mangle)]
unsafe extern "C" fn memcpy(to: *mut c_void, from: *const c_void, n: usize) -> *mut c_void {
    for i in 0..n {
        unsafe { (to as *mut u8).add(i).write_volatile((from as *const u8).add(i).read_volatile()) };
    }
    to
}

#[unsafe(no_mangle)]
unsafe extern "C" fn memmove(to: *mut c_void, from: *const c_void, n: usize) -> *mut c_void {
    if (to as usize) <= from as usize {
        return unsafe { memcpy(to, from, n) };
    }
    for i in (0..n).rev() {
        unsafe { (to as *mut u8).add(i).write_volatile((from as *const u8).add(i).read_volatile()) };
    }
    to
}

#[unsafe(no_mangle)]
unsafe extern "C" fn memcmp(a: *const c_void, b: *const c_void, n: usize) -> i32 {
    let (a, b) = (a as *const u8, b as *const u8);
    for i in 0..n {
        let (x, y) = unsafe { (a.add(i).read_volatile(), b.add(i).read_volatile()) };
        if x != y {
            return x as i32 - y as i32;
        }
    }
    0
}
