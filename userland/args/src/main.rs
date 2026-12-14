//! A program that reads its command line and its standard input.
//!
//! Both are what a program needs before it can be told what to do. Until
//! now a program here could only ever do the one thing it was compiled
//! to do: it was started with no arguments and had nothing to read, so
//! every program was its own command.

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
    fn GetCommandLineA() -> *const u8;
    fn ReadConsoleA(
        handle: Handle,
        buffer: *mut u8,
        to_read: u32,
        read: *mut u32,
        reserved: *mut c_void,
    ) -> i32;
    fn ExitProcess(code: u32) -> !;
}

const STD_OUTPUT_HANDLE: u32 = -11i32 as u32;
const STD_INPUT_HANDLE: u32 = -10i32 as u32;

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

fn length(at: *const u8) -> usize {
    let mut n = 0usize;
    unsafe {
        while n < 4096 && *at.add(n) != 0 {
            n += 1;
        }
    }
    n
}

#[unsafe(no_mangle)]
pub extern "win64" fn start() -> ! {
    unsafe {
        let out = GetStdHandle(STD_OUTPUT_HANDLE);
        say(out, b"hello from a program with arguments\n");

        let line = GetCommandLineA();
        let n = length(line);
        if n == 0 {
            say(out, b"  WRONG - no command line at all\n");
            ExitProcess(60)
        }
        say(out, b"  my command line is: ");
        say(out, core::slice::from_raw_parts(line, n));
        say(out, b"\n");

        // The whole point: a program can be told something. The kernel
        // starts this one with a word after its name, and finding that
        // word is the difference between a command line and a filename.
        let bytes = core::slice::from_raw_parts(line, n);
        let has_argument = bytes.windows(7).any(|w| w == b"--prove");
        if !has_argument {
            say(out, b"  WRONG - the argument did not survive the trip\n");
            ExitProcess(61)
        }
        say(out, b"  and it carries the argument it was given\n");

        // And standard input, which is the other half of being told
        // something - the half that arrives after the program starts.
        let input = GetStdHandle(STD_INPUT_HANDLE);
        let mut buffer = [0u8; 128];
        let mut read: u32 = 0;
        say(out, b"  reading a line: ");
        if ReadConsoleA(input, buffer.as_mut_ptr(), 128, &mut read, core::ptr::null_mut()) == 0 {
            say(out, b"\n  WRONG - reading failed\n");
            ExitProcess(62)
        }
        if read == 0 {
            say(out, b"\n  WRONG - nothing came back\n");
            ExitProcess(63)
        }
        say(out, b"  it read back: ");
        say(out, &buffer[..read as usize]);

        // Checked rather than only echoed, so that a read returning
        // whatever happened to be in the buffer cannot pass.
        if !buffer[..read as usize].windows(5).any(|w| w == b"typed") {
            say(out, b"  WRONG - that is not what was sent\n");
            ExitProcess(64)
        }
        say(out, b"  and it was what was sent\n");

        ExitProcess(7)
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    unsafe { ExitProcess(101) }
}
