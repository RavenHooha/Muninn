//! A Windows program that calls into a separate DLL.
//!
//! The point of this one is the *second* name in its import table. The
//! other Windows programs import only from `kernel32`, which Muninn
//! answers with a shim it builds itself; this one also imports from
//! `muninn.dll`, which is a real library that has to be found on disk,
//! placed in the process, relocated, and have its exports read before a
//! single call here can land.
//!
//! `raw-dylib` rather than linking against an import library, because it
//! writes the import table directly and so does not need the `.lib` that
//! the DLL build produces - the name in the table is exactly the name
//! given here plus `.dll`, which the attribute appends - naming it
//! "muninn.dll" there produces an import for "muninn.dll.dll".

#![no_std]
#![no_main]

use core::ffi::c_void;

type Handle = *mut c_void;

#[link(name = "kernel32")]
unsafe extern "system" {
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

#[link(name = "muninn", kind = "raw-dylib")]
unsafe extern "win64" {
    fn muninn_answer() -> u64;
    fn muninn_add(a: u64, b: u64) -> u64;
    fn muninn_length(s: *const u8) -> u64;
    fn muninn_initialised() -> u64;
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

/// Sixteen hex digits, so a wrong answer is visibly wrong rather than
/// plausibly wrong.
fn hex(mut v: u64, into: &mut [u8; 16]) {
    for i in (0..16).rev() {
        let d = (v & 0xF) as u8;
        into[i] = if d < 10 { b'0' + d } else { b'a' + d - 10 };
        v >>= 4;
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn start() -> ! {
    unsafe {
        let out = GetStdHandle(STD_OUTPUT_HANDLE);
        say(out, b"hello from a program with a dll behind it\n");

        // Known constant. If the loader placed the library at the wrong
        // address, or read the export table off by one, this is where it
        // shows - a wrong function returns a wrong number rather than
        // faulting, which is the failure worth catching deliberately.
        let answer = muninn_answer();
        let mut digits = [0u8; 16];
        hex(answer, &mut digits);
        say(out, b"  muninn_answer said 0x");
        say(out, &digits);
        say(out, b"\n");
        if answer != 0x4D554E494E4E {
            say(out, b"  WRONG - that is not the expected constant\n");
            ExitProcess(70)
        }

        // Arguments across the boundary, in both directions.
        if muninn_add(40, 2) != 42 {
            say(out, b"  WRONG - muninn_add did not add\n");
            ExitProcess(71)
        }
        say(out, b"  muninn_add added\n");

        // A pointer the library dereferences, which only works if it is
        // reading the same address space the program is writing.
        if muninn_length(b"twelve chars\0".as_ptr()) != 12 {
            say(out, b"  WRONG - muninn_length miscounted\n");
            ExitProcess(72)
        }
        say(out, b"  muninn_length counted a string the program owns\n");

        // And the thing none of the above proves: that the library's
        // own DllMain ran before this program's first instruction. A
        // library that is placed and relocated correctly but never
        // initialised passes every other check here.
        let ready = muninn_initialised();
        if ready != 0xD11_1417 {
            say(out, b"  WRONG - DllMain did not run, the library is uninitialised\n");
            ExitProcess(73)
        }
        say(out, b"  and its DllMain ran before this program started\n");

        ExitProcess(7)
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    unsafe { ExitProcess(101) }
}
