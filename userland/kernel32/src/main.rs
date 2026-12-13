//! kernel32, as much of it as this kernel can honestly provide.
//!
//! Compiled rather than hand-assembled. The first version of this was
//! three naked functions in the kernel, copied into a user page - fine
//! for moving registers from where Windows puts them to where a system
//! call wants them, and not fine for anything with logic in it.
//! `CreateFileW` takes a UTF-16 path and has to narrow it; `HeapAlloc`
//! has flags; `GetLastError` has state. Those are programs, not
//! thunks.
//!
//! It is linked for the address it is mapped at and refers to nothing
//! outside itself, so the loader copies it in and does no relocation.
//! The table at the front names every function and where it starts, so
//! an import can be resolved by name without the kernel being
//! recompiled when this changes.
//!
//! What a Windows program expects of kernel32 is enormous. This is the
//! part a console program touches on its way to printing something and
//! exiting, and the shape of the rest.

#![no_std]
#![no_main]

use core::ffi::c_void;

// ---- the system calls underneath ------------------------------------

const SYS_EXIT: u64 = 0;
const SYS_WRITE: u64 = 1;
const SYS_ALLOC: u64 = 3;
const SYS_UPTIME: u64 = 4;
const SYS_OPEN: u64 = 5;
const SYS_READ: u64 = 6;
const SYS_CLOSE: u64 = 7;
const SYS_SIZE: u64 = 8;

const REFUSED: u64 = u64::MAX;

#[inline(always)]
unsafe fn call(n: u64, a: u64, b: u64, c: u64) -> u64 {
    let out: u64;
    unsafe {
        core::arch::asm!(
            "syscall",
            inlateout("rax") n => out,
            in("rdi") a,
            in("rsi") b,
            in("rdx") c,
            lateout("rcx") _,
            lateout("r11") _,
            options(nostack),
        );
    }
    out
}

// ---- what Windows programs are given --------------------------------
//
// Every function below is `extern "win64"` and not `extern "system"`.
// They mean the same thing when the target is Windows, and this is
// compiled for bare metal, where "system" is the SysV convention -
// arguments in rdi, rsi, rdx. The caller is a Windows binary and puts
// them in rcx, rdx, r8, r9. Getting this wrong does not fail to build
// and does not fault: every function simply reads whatever happened to
// be in the registers it was looking at, and a program prints nothing
// for no visible reason.

type Handle = *mut c_void;

/// Distinguishable from null and from each other. A Windows program
/// passes these back in and never looks inside one.
const HANDLE_STDOUT: u64 = 1;
const HANDLE_STDERR: u64 = 2;
const HANDLE_INVALID: u64 = u64::MAX;

/// The last error, which Windows keeps per thread and this keeps once,
/// because there is one thread.
static LAST_ERROR: core::sync::atomic::AtomicU32 =
    core::sync::atomic::AtomicU32::new(0);

const ERROR_SUCCESS: u32 = 0;
const ERROR_FILE_NOT_FOUND: u32 = 2;
const ERROR_NOT_ENOUGH_MEMORY: u32 = 8;
const ERROR_INVALID_PARAMETER: u32 = 87;

fn set_error(code: u32) {
    LAST_ERROR.store(code, core::sync::atomic::Ordering::Relaxed);
}

// ---- console --------------------------------------------------------

#[unsafe(no_mangle)]
pub extern "win64" fn GetStdHandle(which: u32) -> Handle {
    // -11 is stdout, -12 is stderr. Anything else gets stdout, because
    // this kernel has one place for text to go and refusing would be a
    // lie about why.
    match which {
        0xFFFF_FFF4 => HANDLE_STDERR as Handle,
        _ => HANDLE_STDOUT as Handle,
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn WriteConsoleA(
    _handle: Handle,
    buffer: *const u8,
    to_write: u32,
    written: *mut u32,
    _reserved: *mut c_void,
) -> i32 {
    let n = unsafe { call(SYS_WRITE, buffer as u64, to_write as u64, 0) };
    if !written.is_null() {
        unsafe { *written = if n == REFUSED { 0 } else { n as u32 } };
    }
    if n == REFUSED {
        set_error(ERROR_INVALID_PARAMETER);
        0
    } else {
        1
    }
}

/// The wide one, which is what a Rust or C++ program actually calls.
///
/// Narrowed a character at a time into a small buffer and written in
/// pieces. Anything outside ASCII becomes a question mark: this kernel
/// has a bitmap font with 128 glyphs in it and pretending otherwise
/// would put mojibake on the screen rather than an honest substitute.
#[unsafe(no_mangle)]
pub extern "win64" fn WriteConsoleW(
    _handle: Handle,
    buffer: *const u16,
    to_write: u32,
    written: *mut u32,
    _reserved: *mut c_void,
) -> i32 {
    const CHUNK: usize = 256;
    let mut buf = [0u8; CHUNK];
    let mut held = 0usize;
    let mut done = 0u32;

    for i in 0..to_write as usize {
        let wide = unsafe { *buffer.add(i) };
        buf[held] = if wide < 0x80 { wide as u8 } else { b'?' };
        held += 1;
        done += 1;
        if held == CHUNK {
            unsafe { call(SYS_WRITE, buf.as_ptr() as u64, held as u64, 0) };
            held = 0;
        }
    }
    if held > 0 {
        unsafe { call(SYS_WRITE, buf.as_ptr() as u64, held as u64, 0) };
    }
    if !written.is_null() {
        unsafe { *written = done };
    }
    1
}

// ---- files ----------------------------------------------------------

const GENERIC_READ: u32 = 0x8000_0000;

/// `CreateFileW(name, access, ...)`.
///
/// Read-only: this kernel's filesystem layer writes whole files and
/// has no notion of a file open for writing, so claiming to support it
/// would be a lie that fails later rather than now.
#[unsafe(no_mangle)]
pub extern "win64" fn CreateFileW(
    name: *const u16,
    access: u32,
    _share: u32,
    _security: *mut c_void,
    _disposition: u32,
    _flags: u32,
    _template: Handle,
) -> Handle {
    if name.is_null() || (access & GENERIC_READ) == 0 {
        set_error(ERROR_INVALID_PARAMETER);
        return HANDLE_INVALID as Handle;
    }
    let mut narrow = [0u8; 64];
    let mut n = 0usize;
    loop {
        let wide = unsafe { *name.add(n) };
        if wide == 0 || n == narrow.len() {
            break;
        }
        // A path this kernel cannot represent is refused rather than
        // silently flattened into a name that means something else.
        if wide >= 0x80 || wide == b'\\' as u16 || wide == b'/' as u16 {
            set_error(ERROR_FILE_NOT_FOUND);
            return HANDLE_INVALID as Handle;
        }
        narrow[n] = wide as u8;
        n += 1;
    }
    if n == 0 {
        set_error(ERROR_INVALID_PARAMETER);
        return HANDLE_INVALID as Handle;
    }
    let h = unsafe { call(SYS_OPEN, narrow.as_ptr() as u64, n as u64, 0) };
    if h == 0 {
        set_error(ERROR_FILE_NOT_FOUND);
        return HANDLE_INVALID as Handle;
    }
    set_error(ERROR_SUCCESS);
    h as Handle
}

#[unsafe(no_mangle)]
pub extern "win64" fn ReadFile(
    handle: Handle,
    buffer: *mut u8,
    to_read: u32,
    read: *mut u32,
    _overlapped: *mut c_void,
) -> i32 {
    let n = unsafe { call(SYS_READ, handle as u64, buffer as u64, to_read as u64) };
    if n == REFUSED {
        if !read.is_null() {
            unsafe { *read = 0 };
        }
        set_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    if !read.is_null() {
        unsafe { *read = n as u32 };
    }
    1
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetFileSize(handle: Handle, high: *mut u32) -> u32 {
    if !high.is_null() {
        unsafe { *high = 0 };
    }
    let n = unsafe { call(SYS_SIZE, handle as u64, 0, 0) };
    if n == REFUSED { u32::MAX } else { n as u32 }
}

#[unsafe(no_mangle)]
pub extern "win64" fn CloseHandle(handle: Handle) -> i32 {
    // The console handles are not files and closing one is not an
    // error - a program that closes stdout on its way out is doing
    // something ordinary.
    let h = handle as u64;
    if h == HANDLE_STDOUT || h == HANDLE_STDERR {
        return 1;
    }
    if unsafe { call(SYS_CLOSE, h, 0, 0) } == REFUSED { 0 } else { 1 }
}

// ---- memory ---------------------------------------------------------

/// A process heap handle. There is one heap and it is the kernel's, so
/// the value only has to be something to pass back in.
const HEAP: u64 = 0x48_4541_5000;

#[unsafe(no_mangle)]
pub extern "win64" fn GetProcessHeap() -> Handle {
    HEAP as Handle
}

const HEAP_ZERO_MEMORY: u32 = 0x08;

#[unsafe(no_mangle)]
pub extern "win64" fn HeapAlloc(_heap: Handle, flags: u32, bytes: usize) -> *mut c_void {
    let p = unsafe { call(SYS_ALLOC, bytes as u64, 0, 0) };
    if p == 0 {
        set_error(ERROR_NOT_ENOUGH_MEMORY);
        return core::ptr::null_mut();
    }
    // The kernel hands out pages it has already zeroed, so this flag
    // costs nothing to honour and is honoured rather than ignored.
    if flags & HEAP_ZERO_MEMORY != 0 {
        unsafe { core::ptr::write_bytes(p as *mut u8, 0, bytes) };
    }
    p as *mut c_void
}

/// There is no free. Saying so by returning success would be a lie
/// that shows up as a leak; saying so by failing would break programs
/// that are behaving correctly. Success, and the comment is the
/// honesty.
#[unsafe(no_mangle)]
pub extern "win64" fn HeapFree(_heap: Handle, _flags: u32, _mem: *mut c_void) -> i32 {
    1
}

#[unsafe(no_mangle)]
pub extern "win64" fn VirtualAlloc(
    _at: *mut c_void,
    bytes: usize,
    _kind: u32,
    _protect: u32,
) -> *mut c_void {
    HeapAlloc(HEAP as Handle, 0, bytes)
}

// ---- process and time ------------------------------------------------

#[unsafe(no_mangle)]
pub extern "win64" fn ExitProcess(code: u32) -> ! {
    unsafe { call(SYS_EXIT, code as u64, 0, 0) };
    // Not reached. If it ever is, stop rather than wander.
    loop {
        core::hint::spin_loop();
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetLastError() -> u32 {
    LAST_ERROR.load(core::sync::atomic::Ordering::Relaxed)
}

#[unsafe(no_mangle)]
pub extern "win64" fn SetLastError(code: u32) {
    set_error(code);
}

/// Milliseconds since boot, which is what the only caller of this ever
/// wants it for.
#[unsafe(no_mangle)]
pub extern "win64" fn GetTickCount() -> u32 {
    // The system call returns cycles; a program wanting a clock wants
    // something monotonic more than it wants a unit, and this is both.
    let cycles = unsafe { call(SYS_UPTIME, 0, 0, 0) };
    (cycles / 3_000_000) as u32
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetCommandLineW() -> *const u16 {
    // One argument, the program's own name, which is what a program
    // with no arguments sees on Windows too.
    static ARGV: [u16; 8] = [b'h' as u16, b'e' as u16, b'k' as u16, b'a' as u16, 0, 0, 0, 0];
    ARGV.as_ptr()
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetCurrentProcessId() -> u32 {
    1
}

#[unsafe(no_mangle)]
pub extern "win64" fn Sleep(ms: u32) {
    let start = unsafe { call(SYS_UPTIME, 0, 0, 0) };
    let want = ms as u64 * 3_000_000;
    while unsafe { call(SYS_UPTIME, 0, 0, 0) }.wrapping_sub(start) < want {
        core::hint::spin_loop();
    }
}

// The table the loader reads is not here. A `const` cannot hold a
// function's address - at compile time a pointer has no integer value -
// so it is generated by tools/mkshim.py from the symbols the linker
// actually produced, and written into the space link.ld reserves at the
// front of the image. Which is better anyway: nothing has to agree with
// anything by hand, and adding a function here is one line rather than
// two in two places.

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    ExitProcess(101)
}
