//! A Windows program.
//!
//! Compiled by the MSVC toolchain into a real PE: a DOS stub, NT
//! headers, sections, a relocation table and an import table naming
//! kernel32.dll. Nothing here is shaped to suit the loader that will
//! read it - that is the point of using a real one.
//!
//! It links against no C runtime and provides its own entry point, so
//! everything it does arrives through the import table and nowhere
//! else.

#![no_std]
#![no_main]

use core::ffi::c_void;

type Handle = *mut c_void;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn QueryPerformanceCounter(out: *mut u64) -> i32;
    fn GetSystemTimeAsFileTime(out: *mut u64);
    fn GetCurrentThreadId() -> u32;
    fn GetStdHandle(which: u32) -> Handle;
    fn WriteConsoleA(
        handle: Handle,
        buffer: *const u8,
        to_write: u32,
        written: *mut u32,
        reserved: *mut c_void,
    ) -> i32;
    fn ExitProcess(code: u32) -> !;
}

const STD_OUTPUT_HANDLE: u32 = -11i32 as u32;

fn say(handle: Handle, text: &[u8]) {
    let mut written: u32 = 0;
    unsafe {
        WriteConsoleA(
            handle,
            text.as_ptr(),
            text.len() as u32,
            &mut written,
            core::ptr::null_mut(),
        );
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn start() -> ! {
    unsafe {
        let out = GetStdHandle(STD_OUTPUT_HANDLE);
        say(out, b"  hello from a windows binary\n");
        say(out, b"  nothing here was compiled for muninn\n");

        // The same four calls the C runtime makes before it reaches
        // main, in the same order, in a binary small enough to read
        // end to end. If this breaks the way the big one does, the
        // fault is in something these touch rather than in anything a
        // runtime does.
        let mut filetime: u64 = 0;
        GetSystemTimeAsFileTime(&mut filetime);
        say(out, b"  survived GetSystemTimeAsFileTime\n");

        let _ = GetCurrentThreadId();
        say(out, b"  survived GetCurrentThreadId\n");

        let mut counter: u64 = 0;
        QueryPerformanceCounter(&mut counter);
        say(out, b"  survived QueryPerformanceCounter\n");

        ExitProcess(7)
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    unsafe { ExitProcess(101) }
}
