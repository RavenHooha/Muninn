//! A program's own thread block, on both sides of starting a child.
//!
//! The parent makes a pipe, starts a copy of itself with the write end as
//! the copy's standard output, and reads everything the copy writes. The
//! copy writes sixty-four kilobytes into a four-kilobyte pipe, so it
//! fills the pipe and waits inside the kernel for the parent to drain it,
//! sixteen times over. Both of them read their thread block's self
//! pointer through GS, the way compiled code finds everything thread-
//! local, before and after every call that can give up the core - and
//! set and read back the last error, which is that block's field too.
//!
//! What it is for: a program's CreateProcess lays the child out on the
//! program's own thread, borrowing it for the child, and a switch in the
//! middle of that left the kernel's own block where the program's GS base
//! should have been parked. The call came back to ring 3 with GS pointing
//! at kernel memory, and the first `gs:` read after it faulted - as did
//! the exception dispatcher sent to deal with that, which reads the same
//! field. The suite has the kernel give the core away during the next
//! layout (`user::LAYOUT_GIVES_WAY`), so this happens every time rather
//! than when a disk read or a held lock happens to make it.
//!
//! Exit status 7 is a pass. Every failure has its own number and says
//! which on the console.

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
    fn CloseHandle(handle: Handle) -> i32;
    fn SetHandleInformation(handle: Handle, mask: u32, flags: u32) -> i32;
    fn CreateProcessA(
        application: *const u8, command_line: *const u8,
        process_attributes: *mut c_void, thread_attributes: *mut c_void,
        inherit: i32, flags: u32, environment: *mut c_void,
        directory: *const u8, startup: *mut c_void,
        info: *mut ProcessInformation,
    ) -> i32;
    fn WaitForSingleObject(handle: Handle, millis: u32) -> u32;
    fn GetExitCodeProcess(handle: Handle, code: *mut u32) -> i32;
    fn SetLastError(code: u32);
    fn GetLastError() -> u32;
    fn Sleep(ms: u32);
    fn ExitProcess(code: u32) -> !;
}

const STD_OUTPUT_HANDLE: u32 = -11i32 as u32;
const STD_ERROR_HANDLE: u32 = -12i32 as u32;
const STARTF_USESTDHANDLES: u32 = 0x0000_0100;

/// What the child sends: sixteen writes of a pipe's worth each.
const CHUNK: usize = 4096;
const CHUNKS: usize = 16;

/// A page each way, in memory of its own rather than on the stack: a
/// frame this large wants the compiler's stack probe, and there is no
/// runtime here to supply one.
static mut SENT: [u8; CHUNK] = [b'g'; CHUNK];
static mut RECEIVED: [u8; CHUNK] = [0; CHUNK];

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

/// Copies of small arrays may become calls to this, and nothing here
/// supplies one either.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn memcpy(dst: *mut u8, src: *const u8, n: usize) -> *mut u8 {
    unsafe {
        let mut i = 0;
        while i < n {
            dst.add(i).write_volatile(src.add(i).read_volatile());
            i += 1;
        }
    }
    dst
}

/// The compiler recognises the loop that measures the command line and
/// emits a call to this, and there is no C runtime here to supply one.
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

/// The thread block's own address, read the way compiled code reads it:
/// through GS, at the self pointer's offset. With the wrong base this is
/// the instruction that faults.
fn block_self() -> u64 {
    let at: u64;
    unsafe {
        core::arch::asm!("mov {}, gs:[0x30]", out(reg) at,
                         options(nostack, readonly, preserves_flags));
    }
    at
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

fn fail(handle: Handle, who: &[u8], what: &[u8], code: u32) -> ! {
    say(handle, who);
    say(handle, what);
    say(handle, b"\n");
    unsafe { ExitProcess(code) }
}

/// Whether the GS base still names this thread's block, and the last
/// error still round-trips through it.
fn block_holds(mine: u64, error: u32) -> bool {
    if block_self() != mine {
        return false;
    }
    unsafe { SetLastError(error) };
    unsafe { GetLastError() == error }
}

/// Whether the command line ends in "child".
unsafe fn is_child() -> bool {
    unsafe {
        let line = GetCommandLineA();
        let n = strlen(line);
        n >= 5 && memcmp(line.add(n - 5), b"child".as_ptr(), 5) == 0
    }
}

fn child(mine: u64) -> ! {
    // Standard output is the pipe; anything to say goes to the console
    // through standard error.
    let out = unsafe { GetStdHandle(STD_OUTPUT_HANDLE) };
    let err = unsafe { GetStdHandle(STD_ERROR_HANDLE) };
    let who: &[u8] = b"  child: ";
    let chunk = &raw const SENT as *const u8;
    for i in 0..CHUNKS {
        let mut put = 0u32;
        let ok = unsafe {
            WriteFile(out, chunk, CHUNK as u32, &mut put, core::ptr::null_mut())
        };
        if ok == 0 || put as usize != CHUNK {
            fail(err, who, b"a write into the pipe came up short", 2);
        }
        // Back from a write that waited for the reader, very likely
        // after a switch to the other process and back.
        if !block_holds(mine, 1000 + i as u32) {
            fail(err, who, b"GS no longer names my thread block after a write that waited", 3);
        }
    }
    unsafe { ExitProcess(0) }
}

#[unsafe(no_mangle)]
pub extern "win64" fn start() -> ! {
    let mine = block_self();
    if unsafe { is_child() } {
        child(mine);
    }

    let out = unsafe { GetStdHandle(STD_OUTPUT_HANDLE) };
    let who: &[u8] = b"  parent: ";
    if !block_holds(mine, 5) {
        fail(out, who, b"the thread block is wrong before anything has happened", 10);
    }

    let mut read_end: Handle = core::ptr::null_mut();
    let mut write_end: Handle = core::ptr::null_mut();
    if unsafe { CreatePipe(&mut read_end, &mut write_end, core::ptr::null_mut(), 0) } == 0 {
        fail(out, who, b"no pipe", 11);
    }
    // The child has the end it writes to, and not the other.
    const HANDLE_FLAG_INHERIT: u32 = 1;
    unsafe { SetHandleInformation(write_end, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) };

    // STARTUPINFOA on x64: cb at 0, dwFlags at 60, the three standard
    // handles at 80, 88 and 96, 104 bytes in all.
    let mut startup = [0u8; 104];
    startup[0..4].copy_from_slice(&104u32.to_le_bytes());
    startup[60..64].copy_from_slice(&STARTF_USESTDHANDLES.to_le_bytes());
    startup[88..96].copy_from_slice(&(write_end as u64).to_le_bytes());

    let mut info = ProcessInformation {
        process: core::ptr::null_mut(), thread: core::ptr::null_mut(),
        process_id: 0, thread_id: 0,
    };
    let started = unsafe {
        CreateProcessA(b"GSPIPE.EXE\0".as_ptr(), b"GSPIPE.EXE child\0".as_ptr(),
                       core::ptr::null_mut(), core::ptr::null_mut(), 1, 0,
                       core::ptr::null_mut(), core::ptr::null(),
                       startup.as_mut_ptr() as *mut c_void, &mut info)
    };
    // The first thing after the call that laid the child out on this
    // thread. This is where the parked block was the kernel's.
    if !block_holds(mine, 6) {
        fail(out, who, b"GS no longer names my thread block after CreateProcess", 12);
    }
    if started == 0 {
        fail(out, who, b"the child would not start", 13);
    }
    // The child holds the write end now; this copy would keep the
    // stream from ever ending.
    unsafe { CloseHandle(write_end) };

    // Long enough for the child to fill the pipe and wait on it.
    unsafe { Sleep(20) };

    let buffer = &raw mut RECEIVED as *mut u8;
    let mut total = 0usize;
    let mut wrong = 0usize;
    loop {
        let mut got = 0u32;
        let ok = unsafe {
            ReadFile(read_end, buffer, CHUNK as u32, &mut got,
                     core::ptr::null_mut())
        };
        if !block_holds(mine, 7) {
            fail(out, who, b"GS no longer names my thread block after a read", 14);
        }
        if ok == 0 || got == 0 {
            break;
        }
        for i in 0..got as usize {
            if unsafe { buffer.add(i).read_volatile() } != b'g' {
                wrong += 1;
            }
        }
        total += got as usize;
    }
    unsafe { CloseHandle(read_end) };

    unsafe { WaitForSingleObject(info.process, 0xFFFF_FFFF) };
    let mut code = u32::MAX;
    unsafe { GetExitCodeProcess(info.process, &mut code) };
    if !block_holds(mine, 8) {
        fail(out, who, b"GS no longer names my thread block after the wait", 15);
    }

    say(out, who);
    say(out, b"read ");
    number(out, total as u64);
    say(out, b" bytes, the child ended with ");
    number(out, code as u64);
    say(out, b"\n");
    if code != 0 {
        fail(out, who, b"the child did not finish cleanly", 20 + code.min(9));
    }
    if total != CHUNK * CHUNKS || wrong != 0 {
        fail(out, who, b"what came through the pipe is not what was sent", 16);
    }
    unsafe { ExitProcess(7) }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    unsafe { ExitProcess(101) }
}
