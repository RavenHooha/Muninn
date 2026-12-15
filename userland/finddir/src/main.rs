//! Calls `FindFirstFileA` and says exactly what came back.
//!
//! Written because `busybox ls` was failing with no system call reaching
//! the kernel at all, and three rounds of reading code had not said why.
//! A program that does only this separates "the shim's directory search
//! is broken" from "busybox never gets that far", which no amount of
//! reading either one can settle.

#![no_std]
#![no_main]

use core::ffi::c_void;

type Handle = *mut c_void;

#[repr(C)]
struct FindData {
    attributes: u32,
    // Two 32-bit words each, as `FILETIME` is - not a `u64`, which
    // Rust would align to eight and shift the name by four bytes.
    created: [u32; 2],
    accessed: [u32; 2],
    written: [u32; 2],
    size_high: u32,
    size_low: u32,
    reserved0: u32,
    reserved1: u32,
    name: [u8; 260],
    alternate: [u8; 14],
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetStdHandle(which: u32) -> Handle;
    fn WriteConsoleA(
        handle: Handle, buffer: *const u8, to_write: u32,
        written: *mut u32, reserved: *mut c_void,
    ) -> i32;
    fn FindFirstFileA(pattern: *const u8, into: *mut FindData) -> Handle;
    fn FindNextFileA(handle: Handle, into: *mut FindData) -> i32;
    fn FindClose(handle: Handle) -> i32;
    fn GetLastError() -> u32;
    fn ExitProcess(code: u32) -> !;
}

const STD_OUTPUT_HANDLE: u32 = -11i32 as u32;

/// The compiler emits a call to this to zero the 300-byte find record,
/// and there is no C runtime here to provide it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn memset(dst: *mut u8, value: i32, n: usize) -> *mut u8 {
    unsafe {
        let mut i = 0;
        while i < n {
            *dst.add(i) = value as u8;
            i += 1;
        }
    }
    dst
}

fn say(handle: Handle, text: &[u8]) {
    let mut written: u32 = 0;
    unsafe {
        WriteConsoleA(
            handle, text.as_ptr(), text.len() as u32,
            &mut written, core::ptr::null_mut(),
        );
    }
}

fn number(handle: Handle, mut value: u64) {
    let mut digits = [0u8; 20];
    let mut n = 0;
    loop {
        digits[n] = b'0' + (value % 10) as u8;
        value /= 10;
        n += 1;
        if value == 0 {
            break;
        }
    }
    let mut out = [0u8; 20];
    for i in 0..n {
        out[i] = digits[n - 1 - i];
    }
    say(handle, &out[..n]);
}

#[unsafe(no_mangle)]
pub extern "win64" fn start() -> ! {
    let out = unsafe { GetStdHandle(STD_OUTPUT_HANDLE) };

    for pattern in [b"*\0".as_slice(), b".\\*\0".as_slice(), b"./*\0".as_slice()] {
        say(out, b"pattern ");
        say(out, &pattern[..pattern.len() - 1]);
        say(out, b": ");

        let mut found = FindData {
            attributes: 0, created: [0; 2], accessed: [0; 2], written: [0; 2],
            size_high: 0, size_low: 0, reserved0: 0, reserved1: 0,
            name: [0; 260], alternate: [0; 14],
        };
        let handle = unsafe { FindFirstFileA(pattern.as_ptr(), &mut found) };
        if handle as isize == -1 {
            say(out, b"no handle, error ");
            number(out, unsafe { GetLastError() } as u64);
            say(out, b"\n");
            continue;
        }

        let mut count = 0u64;
        loop {
            let mut n = 0;
            while n < found.name.len() && found.name[n] != 0 {
                n += 1;
            }
            say(out, b"\n  ");
            say(out, &found.name[..n]);
            count += 1;
            if unsafe { FindNextFileA(handle, &mut found) } == 0 {
                break;
            }
        }
        unsafe { FindClose(handle) };
        say(out, b"\n  ");
        number(out, count);
        say(out, b" entries\n");
    }

    unsafe { ExitProcess(0) }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    unsafe { ExitProcess(1) }
}
