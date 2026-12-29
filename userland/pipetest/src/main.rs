//! A pipe, with a writer in one process and a reader in another.
//!
//! The parent makes a pipe, starts a copy of itself with the read end's
//! handle on the command line, writes a line into the write end, closes
//! it, and waits. The child reads until the stream ends and reports what
//! it got.
//!
//! The handle travels as a number on the command line rather than by
//! inheriting a table, because that is what this system has: a handle is
//! an index into one table the whole machine shares, so the number means
//! the same thing in both processes. On Windows it would be inherited
//! instead, and a number passed this way would mean nothing.
//!
//! What this proves and what it does not: the pipe carries bytes between
//! two address spaces, the reader waits rather than seeing an early end,
//! and closing the write end is what ends the stream. It does not prove
//! that a program which expects to find its *standard input* already
//! connected will - that needs the descriptor table to be inherited, and
//! it is not.

#![no_std]
#![no_main]

use core::ffi::c_void;

type Handle = *mut c_void;

#[repr(C)]
struct ProcessInformation {
    process: Handle,
    thread: Handle,
    process_id: u32,
    thread_id: u32,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetStdHandle(which: u32) -> Handle;
    fn WriteConsoleA(
        handle: Handle, buffer: *const u8, to_write: u32,
        written: *mut u32, reserved: *mut c_void,
    ) -> i32;
    fn GetCommandLineA() -> *const u8;
    fn CreatePipe(
        read_end: *mut Handle, write_end: *mut Handle,
        security: *mut c_void, size: u32,
    ) -> i32;
    fn WriteFile(
        handle: Handle, buffer: *const u8, to_write: u32,
        written: *mut u32, overlapped: *mut c_void,
    ) -> i32;
    fn ReadFile(
        handle: Handle, buffer: *mut u8, to_read: u32,
        read: *mut u32, overlapped: *mut c_void,
    ) -> i32;
    fn SetHandleInformation(handle: Handle, mask: u32, flags: u32) -> i32;
    fn GetExitCodeProcess(process: Handle, code: *mut u32) -> i32;
    fn CloseHandle(handle: Handle) -> i32;
    fn GetLastError() -> u32;
    fn CreateProcessA(
        application: *const u8, command_line: *const u8,
        process_attributes: *mut c_void, thread_attributes: *mut c_void,
        inherit: i32, flags: u32, environment: *mut c_void,
        directory: *const u8, startup: *mut c_void,
        info: *mut ProcessInformation,
    ) -> i32;
    fn WaitForSingleObject(handle: Handle, millis: u32) -> u32;
    fn ExitProcess(code: u32) -> !;
}

const STD_OUTPUT_HANDLE: u32 = -11i32 as u32;
const MESSAGE: &[u8] = b"a line through a pipe";

#[unsafe(no_mangle)]
pub unsafe extern "C" fn memset(dst: *mut u8, value: i32, n: usize) -> *mut u8 {
    unsafe {
        let mut i = 0;
        while i < n {
            dst.add(i).write_volatile(value as u8);
            i += 1;
        }
    }
    dst
}

/// The compiler recognises the loop that measures the command line and
/// emits a call to this, and there is no C runtime here to supply one.
/// Volatile, so it is not itself turned back into a call to itself.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn strlen(s: *const u8) -> usize {
    unsafe {
        let mut n = 0usize;
        while s.add(n).read_volatile() != 0 {
            n += 1;
        }
        n
    }
}

/// The same for comparing two runs of bytes, which `==` on slices needs.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn memcmp(a: *const u8, b: *const u8, n: usize) -> i32 {
    unsafe {
        let mut i = 0usize;
        while i < n {
            let x = a.add(i).read_volatile();
            let y = b.add(i).read_volatile();
            if x != y {
                return x as i32 - y as i32;
            }
            i += 1;
        }
        0
    }
}

fn say(handle: Handle, text: &[u8]) {
    let mut written: u32 = 0;
    unsafe {
        WriteConsoleA(handle, text.as_ptr(), text.len() as u32,
                      &mut written, core::ptr::null_mut());
    }
}

fn number(handle: Handle, mut value: u64) {
    let mut digits = [0u8; 20];
    let mut n = 0;
    loop {
        digits[n] = b'0' + (value % 10) as u8;
        value /= 10;
        n += 1;
        if value == 0 { break }
    }
    let mut out = [0u8; 20];
    for i in 0..n { out[i] = digits[n - 1 - i]; }
    say(handle, &out[..n]);
}

/// The last word of the command line as a number, or none.
unsafe fn trailing_number() -> Option<u64> {
    unsafe {
        let line = GetCommandLineA();
        let mut n = 0usize;
        while *line.add(n) != 0 {
            n += 1;
        }
        let mut at = n;
        while at > 0 && *line.add(at - 1) != b' ' {
            at -= 1;
        }
        if at == 0 || at == n {
            return None;
        }
        let mut value = 0u64;
        let mut any = false;
        let mut i = at;
        while i < n {
            let c = *line.add(i);
            if !c.is_ascii_digit() {
                return None;
            }
            value = value * 10 + (c - b'0') as u64;
            any = true;
            i += 1;
        }
        if any { Some(value) } else { None }
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn start() -> ! {
    let out = unsafe { GetStdHandle(STD_OUTPUT_HANDLE) };

    if let Some(given) = unsafe { trailing_number() } {
        let read_end = given as usize as Handle;
        // Only the read end was marked for a child, so this is all there
        // is of the pipe here. A child that had the write end too would
        // be waiting for itself, and never reach the end of the stream.
        let mut buffer = [0u8; 64];
        let mut total = 0usize;
        loop {
            let mut got = 0u32;
            let ok = unsafe {
                ReadFile(read_end, buffer.as_mut_ptr().add(total),
                         (buffer.len() - total) as u32, &mut got,
                         core::ptr::null_mut())
            };
            // The end of the stream, as Windows says it: no writer is left.
            if ok == 0 && unsafe { GetLastError() } == 109 {
                break;
            }
            if ok == 0 {
                say(out, b"  child: the read failed\n");
                unsafe { ExitProcess(1) }
            }
            // Zero is the end of the stream, which only happens once the
            // writer has closed - not merely because nothing was there
            // yet.
            if got == 0 {
                break;
            }
            total += got as usize;
            if total >= buffer.len() {
                break;
            }
        }
        say(out, b"  child: read ");
        number(out, total as u64);
        say(out, b" bytes: ");
        say(out, &buffer[..total]);
        say(out, b"\n");
        unsafe { CloseHandle(read_end) };
        let matched = total == MESSAGE.len() && &buffer[..total] == MESSAGE;
        unsafe { ExitProcess(if matched { 0 } else { 2 }) }
    }

    let mut read_end: Handle = core::ptr::null_mut();
    let mut write_end: Handle = core::ptr::null_mut();
    if unsafe { CreatePipe(&mut read_end, &mut write_end, core::ptr::null_mut(), 0) } == 0 {
        say(out, b"  parent: no pipe\n");
        unsafe { ExitProcess(3) }
    }

    const HANDLE_FLAG_INHERIT: u32 = 1;
    if unsafe { SetHandleInformation(read_end, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) } == 0 {
        say(out, b"  parent: the read end cannot be marked for a child\n");
        unsafe { ExitProcess(3) }
    }

    // The read end's handle, written into the child's command line.
    let mut line = *b"PIPETEST.EXE 0000000000\0";
    let mut v = read_end as usize as u64;
    let mut at = 22usize;
    while at >= 13 {
        line[at] = b'0' + (v % 10) as u8;
        v /= 10;
        at -= 1;
    }

    let mut info = ProcessInformation {
        process: core::ptr::null_mut(), thread: core::ptr::null_mut(),
        process_id: 0, thread_id: 0,
    };
    // A STARTUPINFO with nothing chosen but its size: without one
    // Windows starts nothing.
    let mut startup = [104u64, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    let started = unsafe {
        CreateProcessA(b"PIPETEST.EXE\0".as_ptr(), line.as_ptr(),
                       core::ptr::null_mut(), core::ptr::null_mut(), 1, 0,
                       core::ptr::null_mut(), core::ptr::null(),
                       startup.as_mut_ptr() as *mut c_void, &mut info)
    };
    if started == 0 {
        say(out, b"  parent: the child would not start\n");
        unsafe { ExitProcess(4) }
    }

    let mut put = 0u32;
    unsafe {
        WriteFile(write_end, MESSAGE.as_ptr(), MESSAGE.len() as u32,
                  &mut put, core::ptr::null_mut());
    }
    say(out, b"  parent: wrote ");
    number(out, put as u64);
    say(out, b" bytes\n");
    // Closing is what ends the stream. Without it the child waits for
    // bytes that are never coming.
    unsafe { CloseHandle(write_end) };

    unsafe { WaitForSingleObject(info.process, 0xFFFF_FFFF) };
    // What the child says of it, which this did not ask for a while: its
    // child could not read at all, and it still passed.
    let mut code = u32::MAX;
    unsafe { GetExitCodeProcess(info.process, &mut code) };
    say(out, b"  parent: the child is done, with ");
    number(out, code as u64);
    say(out, b"\n");

    // 7 only if everything the child was sent arrived.
    unsafe { ExitProcess(if put as usize == MESSAGE.len() && code == 0 { 7 } else { 5 }) }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    unsafe { ExitProcess(101) }
}
