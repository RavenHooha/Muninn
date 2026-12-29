//! kernel32, ntdll and the C runtime, as far as this kernel can
//! honestly go.
//!
//! Compiled, linked for the address it is mapped at, and read off a
//! disk. The loader reads the table at the front and resolves a PE's
//! imports against it by name, so the kernel does not know this list
//! and does not get rebuilt when it changes.
//!
//! The import table of an ordinary Rust program built for Windows
//! names eighty-two functions across nine libraries. Resolution here
//! is by name alone and ignores which library asked, which is wrong in
//! general - two DLLs may export the same name - and is right for this
//! set, where none of them collide.
//!
//! Three kinds of thing live here, and the difference matters:
//!
//! - Real implementations. `memcpy`, `_initterm`, `MultiByteToWideChar`.
//!   These do the thing.
//! - Honest answers. `GetEnvironmentVariableW` returns zero because
//!   there is no environment, not because it failed.
//! - Stubs that are only correct while nothing exercises them. The
//!   structured-exception functions are here so the runtime can take
//!   their addresses during startup; if anything ever throws, they
//!   will not save it. Each one says so.
//!
//! What is not here is anything that pretends. A function that cannot
//! do its job reports failure in the way its caller expects rather
//! than returning success and leaving the damage downstream.

#![no_std]
#![no_main]
#![allow(non_snake_case)]

use core::ffi::c_void;
use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

// ---- the system calls underneath ------------------------------------

mod wanted_by_putty;
mod loader;
mod sync;
mod wanted_by_dxvk;
mod winpath;
mod files;
mod wanted_by_unity;
mod nls;
mod appmodel;
mod heap;
mod mem;
mod apc;
mod iocp;
mod threadpool;
mod wanted_by_game;
mod context;
mod handles;
mod machine;
mod io_ex;
mod wanted_by_chromium;
mod ntkeys;
mod pipes;
use mem::heap_os;
use mem::{heap_alloc, heap_free, HeapFree};
use sync::*;
use files::*;

const SYS_EXIT: u64 = 0;
const SYS_WRITE: u64 = 1;
const SYS_ALLOC: u64 = 3;
const SYS_UPTIME: u64 = 4;
const SYS_CLOCK_HZ: u64 = 55;
const SYS_WALLCLOCK: u64 = 56;

/// How fast `SYS_UPTIME` counts, asked of the kernel once. It used to be
/// assumed: three gigahertz, "near enough" - and on the laptop it was ten
/// percent out, so GetTickCount ran fast and a program timing itself at
/// the panel's 165 frames a second measured 150.
fn clock_hz() -> u64 {
    use core::sync::atomic::{AtomicU64, Ordering};
    static HZ: AtomicU64 = AtomicU64::new(0);
    match HZ.load(Ordering::Relaxed) {
        0 => {
            let hz = match unsafe { call(SYS_CLOCK_HZ, 0, 0, 0) } {
                0 | u64::MAX => 3_000_000_000,
                hz => hz,
            };
            HZ.store(hz, Ordering::Relaxed);
            hz
        }
        hz => hz,
    }
}
const SYS_OPEN: u64 = 5;
const SYS_READ: u64 = 6;
const SYS_CLOSE: u64 = 7;
const SYS_SIZE: u64 = 8;
const SYS_SEEK: u64 = 9;
const SYS_YIELD: u64 = 2;
const SYS_SPAWN: u64 = 10;
const SYS_SUSPEND: u64 = 61;
const SYS_TERMINATE: u64 = 93;
const SYS_JOINED: u64 = 11;
const SYS_LEAVE: u64 = 12;
const SYS_RUN: u64 = 13;
const SYS_STAT: u64 = 14;
const SYS_REMOVE: u64 = 15;
const SYS_MKDIR: u64 = 16;
const SYS_RENAME: u64 = 17;
/// About a path: attributes, size and times, or whether it can be
/// changed. See the kernel's `SYS_FILEINFO`.
pub const SYS_FILEINFO: u64 = 74;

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

/// Five, for the one call that needs it. The fifth goes in r8, which is
/// where Linux puts its fifth too.
#[inline(always)]
unsafe fn call_five(n: u64, a: u64, b: u64, c: u64, d: u64, e: u64) -> u64 {
    let out: u64;
    unsafe {
        core::arch::asm!(
            "syscall",
            inlateout("rax") n => out,
            in("rdi") a,
            in("rsi") b,
            in("rdx") c,
            in("r10") d,
            in("r8") e,
            lateout("rcx") _,
            lateout("r11") _,
            options(nostack),
        );
    }
    out
}

/// Four arguments. The fourth goes in r10 because that is where the
/// kernel's dispatcher looks for it - `syscall` destroys rcx, which is
/// why neither Linux nor this uses it for an argument.
#[inline(always)]
unsafe fn call_four(n: u64, a: u64, b: u64, c: u64, d: u64) -> u64 {
    let out: u64;
    unsafe {
        core::arch::asm!(
            "syscall",
            inlateout("rax") n => out,
            in("rdi") a,
            in("rsi") b,
            in("rdx") c,
            in("r10") d,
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

const HANDLE_STDIN: u64 = 0;
const HANDLE_STDOUT: u64 = 1;
const HANDLE_STDERR: u64 = 2;
const HANDLE_INVALID: u64 = u64::MAX;

const ERROR_SUCCESS: u32 = 0;
const ERROR_FILE_NOT_FOUND: u32 = 2;
const ERROR_NOT_ENOUGH_MEMORY: u32 = 8;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_NOT_SUPPORTED: u32 = 50;
const ERROR_ENVVAR_NOT_FOUND: u32 = 203;
const ERROR_INVALID_HANDLE: u32 = 6;
const GENERIC_WRITE: u32 = 0x4000_0000;

/// Per thread, in the thread's own block, where Windows keeps it.
fn set_error(code: u32) {
    loader::set_last_error(code);
}

fn say(text: &[u8]) {
    unsafe { call(SYS_WRITE, text.as_ptr() as u64, text.len() as u64, 0) };
}

// ---- console --------------------------------------------------------

#[unsafe(no_mangle)]
pub extern "win64" fn GetStdHandle(which: u32) -> Handle {
    // What the parent chose, if it chose anything.
    //
    // This used to answer from a two-case match, which was right while
    // the console was the only place output could go. A shell pipeline
    // makes one program's output another's input, and the program at
    // each end asks this and writes to whatever it gets - it is not told
    // that its output is a pipe, which is the whole point.
    let slot = match which {
        0xFFFF_FFF6 => 0u64, // STD_INPUT_HANDLE
        0xFFFF_FFF4 => 2,    // STD_ERROR_HANDLE
        _ => 1,              // STD_OUTPUT_HANDLE
    };
    let given = unsafe { call(SYS_STD, slot, 0, 0) };
    if given != 0 {
        return given as Handle;
    }
    match which {
        0xFFFF_FFF6 => HANDLE_STDIN as Handle,
        0xFFFF_FFF4 => HANDLE_STDERR as Handle,
        _ => HANDLE_STDOUT as Handle,
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn WriteConsoleA(
    handle: Handle,
    buffer: *const u8,
    to_write: u32,
    written: *mut u32,
    _reserved: *mut c_void,
) -> i32 {
    // The handle used to be ignored, because everything went to the
    // console. It cannot be once standard output might be a pipe: a
    // program writing through this is writing to whatever its output
    // was set to, and sending that to the screen instead loses it.
    let n = if is_pipe(handle) {
        unsafe { call(SYS_WRITE_TO, handle as u64, buffer as u64, to_write as u64) }
    } else {
        console_write(buffer, to_write as usize)
    };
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

/// Bytes to the console, however many: the kernel's write takes at most
/// 4096 bytes of UTF-8 at a time and refuses anything else, so a longer
/// write is given to it in pieces cut between characters, and a piece
/// that is not UTF-8 - code page 437's upper half - goes with its bytes
/// past ASCII as question marks rather than not at all. How many bytes
/// were written, which is all of them, or REFUSED.
fn console_write(buffer: *const u8, len: usize) -> u64 {
    if len == 0 {
        return 0;
    }
    if buffer.is_null() {
        return REFUSED;
    }
    let all = unsafe { core::slice::from_raw_parts(buffer, len) };
    let mut done = 0;
    while done < len {
        let mut end = (done + 4096).min(len);
        // Back to the start of a character if the cut is inside one.
        if end < len {
            let mut k = end;
            while k > done && k > end.saturating_sub(3) && all[k] & 0xC0 == 0x80 {
                k -= 1;
            }
            if k > done && all[k] & 0xC0 != 0x80 {
                end = k;
            }
        }
        let piece = &all[done..end];
        if core::str::from_utf8(piece).is_ok() {
            unsafe { call(SYS_WRITE, piece.as_ptr() as u64, piece.len() as u64, 0) };
        } else {
            let mut plain = [0u8; 256];
            for chunk in piece.chunks(256) {
                for (i, &b) in chunk.iter().enumerate() {
                    plain[i] = if b < 0x80 { b } else { b'?' };
                }
                unsafe { call(SYS_WRITE, plain.as_ptr() as u64, chunk.len() as u64, 0) };
            }
        }
        done = end;
    }
    len as u64
}

/// Narrowed a character at a time. Anything outside ASCII becomes a
/// question mark: this kernel's font has 128 glyphs and pretending
/// otherwise puts mojibake on the screen rather than an honest
/// substitute.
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
    for i in 0..to_write as usize {
        let wide = unsafe { *buffer.add(i) };
        buf[held] = if wide < 0x80 { wide as u8 } else { b'?' };
        held += 1;
        if held == CHUNK {
            say(&buf[..held]);
            held = 0;
        }
    }
    if held > 0 {
        say(&buf[..held]);
    }
    if !written.is_null() {
        unsafe { *written = to_write };
    }
    1
}

/// Rust's standard library writes to stdout through this rather than
/// WriteFile. The status is NTSTATUS, where zero is success.
#[unsafe(no_mangle)]
pub extern "win64" fn NtWriteFile(
    file: Handle,
    _event: Handle,
    _apc: *mut c_void,
    _apc_context: *mut c_void,
    status_block: *mut u64,
    buffer: *const u8,
    length: u32,
    offset: *mut u64,
    _key: *mut u32,
) -> i32 {
    // A file is written as a file - it went to the console, whatever the
    // handle - at the offset if one is given: all ones is the end of the
    // file (FILE_WRITE_TO_END_OF_FILE), all ones but one the handle's
    // position (FILE_USE_FILE_POINTER_POSITION).
    if is_file(file) {
        let at = if offset.is_null() { AT_POSITION } else { unsafe { *offset } };
        let at = match at {
            u64::MAX => AT_END,
            v if v == u64::MAX - 1 => AT_POSITION,
            v => v,
        };
        let n = write_all(file, buffer, length as u64, at);
        let status: u32 = match refusal(n) {
            None => 0,
            Some(5) => 0xC000_0022,   // STATUS_ACCESS_DENIED
            Some(112) => 0xC000_007F, // STATUS_DISK_FULL
            Some(19) => 0xC000_00A2,  // STATUS_MEDIA_WRITE_PROTECTED
            Some(_) => 0xC000_0008,   // STATUS_INVALID_HANDLE
        };
        if !status_block.is_null() {
            unsafe {
                *status_block = status as u64;
                *status_block.add(1) = if status == 0 { n } else { 0 };
            }
        }
        return status as i32;
    }
    // A pipe is written as a pipe, and the console as the console - it
    // used to be the console for anything that was not a file, so a
    // program whose output was a pipe printed on the screen instead.
    let n = if is_pipe(file) {
        unsafe { call(SYS_WRITE_TO, file as u64, buffer as u64, length as u64) }
    } else if handles::console_of(file) == Some(handles::CONSOLE_OUTPUT) {
        console_write(buffer, length as usize)
    } else {
        if !status_block.is_null() {
            unsafe {
                *status_block = 0xC000_0008; // STATUS_INVALID_HANDLE
                *status_block.add(1) = 0;
            }
        }
        return 0xC000_0008u32 as i32;
    };
    if !status_block.is_null() {
        unsafe {
            // IO_STATUS_BLOCK is a status and an "information" count.
            *status_block = 0;
            *status_block.add(1) = if n == REFUSED { 0 } else { n };
        }
    }
    if n == REFUSED { -1 } else { 0 }
}

/// Asked about the device behind a handle. Refused, and the caller
/// falls back to treating it as a console, which it is.
#[unsafe(no_mangle)]
pub extern "win64" fn NtQueryVolumeInformationFile(
    _file: Handle,
    _status: *mut u64,
    _buffer: *mut c_void,
    _length: u32,
    _class: u32,
) -> i32 {
    // STATUS_NOT_IMPLEMENTED
    0xC000_0002u32 as i32
}

#[unsafe(no_mangle)]
pub extern "win64" fn RtlNtStatusToDosError(status: i32) -> u32 {
    match status {
        0 => ERROR_SUCCESS,
        s => pipes::error_of(s as u32).unwrap_or(ERROR_NOT_SUPPORTED),
    }
}

// ---- text conversion -------------------------------------------------

const CP_UTF8: u32 = 65_001;
const MB_ERR_INVALID_CHARS: u32 = 0x08;
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
const ERROR_NO_UNICODE_TRANSLATION: u32 = 1113;

/// Whether a code page is UTF-8. Every other one a program names is
/// taken as the ANSI code page, 437: `CP_ACP`, `CP_OEMCP`, the thread's,
/// 437 itself - and any other, which used to be ignored entirely and is
/// now at least the one single-byte page there is rather than a refusal
/// a program written for a Western Windows has never seen.
fn is_utf8(code_page: u32) -> bool {
    code_page == CP_UTF8
}

/// Text in a code page to UTF-16.
///
/// It turned every byte past ASCII into `?`, whatever the code page -
/// UTF-8 included, so a name with an `é` in it came out as two question
/// marks, and a program converting a path before opening it opened a
/// different path. Now the ANSI page is code page 437, as `GetACP` has
/// always said, and UTF-8 is UTF-8.
///
/// The counts are the documented ones: asked how much room, the answer
/// is the whole length; given too little, nothing useful is promised and
/// the call fails with ERROR_INSUFFICIENT_BUFFER rather than returning a
/// short count a caller would take for the whole.
#[unsafe(no_mangle)]
pub extern "win64" fn MultiByteToWideChar(
    code_page: u32,
    flags: u32,
    narrow: *const u8,
    narrow_len: i32,
    wide: *mut u16,
    wide_len: i32,
) -> i32 {
    if narrow.is_null() || narrow_len == 0 || wide_len < 0 {
        set_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let n = if narrow_len < 0 {
        let mut i = 0usize;
        while unsafe { *narrow.add(i) } != 0 {
            i += 1;
        }
        i + 1
    } else {
        narrow_len as usize
    };
    let from = unsafe { core::slice::from_raw_parts(narrow, n) };
    let room = if wide.is_null() { 0 } else { wide_len as usize };
    let out = |i: usize, u: u16| {
        if i < room {
            unsafe { *wide.add(i) = u };
        }
    };
    let mut count = 0usize;
    if is_utf8(code_page) {
        let mut i = 0;
        while i < n {
            let (c, len) = winpath::next_char(&from[i..]);
            if c == 0xFFFD && flags & MB_ERR_INVALID_CHARS != 0
                && !from[i..].starts_with("\u{FFFD}".as_bytes())
            {
                set_error(ERROR_NO_UNICODE_TRANSLATION);
                return 0;
            }
            i += len;
            if c >= 0x10000 {
                let v = c - 0x10000;
                out(count, 0xD800 + (v >> 10) as u16);
                out(count + 1, 0xDC00 + (v & 0x3FF) as u16);
                count += 2;
            } else {
                out(count, c as u16);
                count += 1;
            }
        }
    } else {
        for (i, &b) in from.iter().enumerate() {
            out(i, winpath::wide_from_ansi(b));
        }
        count = n;
    }
    if wide_len != 0 && count > room {
        set_error(ERROR_INSUFFICIENT_BUFFER);
        return 0;
    }
    count as i32
}

/// UTF-16 to a code page: UTF-8, or the ANSI page with the caller's
/// default character (or `?`) for whatever it does not have, and
/// `used_default` saying whether that happened.
#[unsafe(no_mangle)]
pub extern "win64" fn WideCharToMultiByte(
    code_page: u32,
    _flags: u32,
    wide: *const u16,
    wide_len: i32,
    narrow: *mut u8,
    narrow_len: i32,
    default: *const u8,
    used_default: *mut i32,
) -> i32 {
    if wide.is_null() || wide_len == 0 || narrow_len < 0 {
        set_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let n = if wide_len < 0 {
        let mut i = 0usize;
        while unsafe { *wide.add(i) } != 0 {
            i += 1;
        }
        i + 1
    } else {
        wide_len as usize
    };
    let from = unsafe { core::slice::from_raw_parts(wide, n) };
    let room = if narrow.is_null() { 0 } else { narrow_len as usize };
    let mut count = 0usize;
    let mut put = |b: u8| {
        if count < room {
            unsafe { *narrow.add(count) = b };
        }
        count += 1;
    };
    let mut defaulted = false;
    if is_utf8(code_page) {
        let mut i = 0;
        while i < n {
            // A lone surrogate has no UTF-8; U+FFFD stands in, as it does
            // on Windows.
            let u = from[i] as u32;
            let c = if (0xD800..0xDC00).contains(&u) && i + 1 < n
                && (0xDC00..0xE000).contains(&(from[i + 1] as u32))
            {
                i += 1;
                0x10000 + ((u - 0xD800) << 10) + (from[i] as u32 - 0xDC00)
            } else if (0xD800..0xE000).contains(&u) {
                0xFFFD
            } else {
                u
            };
            i += 1;
            let mut bytes = [0u8; 4];
            let s = char::from_u32(c).unwrap_or('\u{FFFD}').encode_utf8(&mut bytes);
            for &b in s.as_bytes() {
                put(b);
            }
        }
    } else {
        let fallback = if default.is_null() { b'?' } else { unsafe { *default } };
        for &u in from {
            match winpath::ansi_from_wide(u) {
                Some(b) => put(b),
                None => {
                    defaulted = true;
                    put(fallback);
                }
            }
        }
    }
    if !used_default.is_null() {
        unsafe { *used_default = defaulted as i32 };
    }
    if narrow_len != 0 && count > room {
        set_error(ERROR_INSUFFICIENT_BUFFER);
        return 0;
    }
    count as i32
}

#[unsafe(no_mangle)]
pub extern "win64" fn lstrlenW(s: *const u16) -> i32 {
    wcslen(s) as i32
}

#[unsafe(no_mangle)]
pub extern "win64" fn wcslen(s: *const u16) -> usize {
    if s.is_null() {
        return 0;
    }
    let mut i = 0usize;
    while unsafe { *s.add(i) } != 0 {
        i += 1;
    }
    i
}

// ---- memory, the real ones -------------------------------------------

// Named `win_` here and exported as `memcpy` in the table.
//
// Rust reserves these four names for the ones the compiler emits calls
// to, with the SysV signature, and refuses to let them be defined
// another way. The Windows caller passes arguments in different
// registers, so a win64 version is exactly what is needed and exactly
// what cannot be called `memcpy` in this file. The table maps a name
// to an address and does not care what the symbol was called, so the
// import resolves and the compiler keeps its own.
#[unsafe(no_mangle)]
pub extern "win64" fn win_memcpy(dst: *mut u8, src: *const u8, n: usize) -> *mut u8 {
    unsafe { core::ptr::copy_nonoverlapping(src, dst, n) };
    dst
}

#[unsafe(no_mangle)]
pub extern "win64" fn win_memmove(dst: *mut u8, src: *const u8, n: usize) -> *mut u8 {
    unsafe { core::ptr::copy(src, dst, n) };
    dst
}

#[unsafe(no_mangle)]
pub extern "win64" fn win_memset(dst: *mut u8, value: i32, n: usize) -> *mut u8 {
    unsafe { core::ptr::write_bytes(dst, value as u8, n) };
    dst
}

#[unsafe(no_mangle)]
pub extern "win64" fn win_memcmp(a: *const u8, b: *const u8, n: usize) -> i32 {
    for i in 0..n {
        let (x, y) = unsafe { (*a.add(i), *b.add(i)) };
        if x != y {
            return x as i32 - y as i32;
        }
    }
    0
}

// ---- the heap and pages ----------------------------------------------
//
// In mem.rs (the calls) and heap.rs (the allocator).

#[unsafe(no_mangle)]
pub extern "win64" fn _set_new_mode(_mode: i32) -> i32 {
    0
}

// ---- files -----------------------------------------------------------

#[unsafe(no_mangle)]
pub extern "win64" fn ReadFile(
    handle: Handle,
    buffer: *mut u8,
    to_read: u32,
    read: *mut u32,
    overlapped: *mut c_void,
) -> i32 {
    // With an OVERLAPPED the read is at the offset it names, not at the
    // file pointer - a Unity player reads its asset bundles this way, a
    // block from here and a block from there, and reading them all from
    // wherever the file happened to be returned the wrong bytes. The read
    // finishes before the call returns, so the OVERLAPPED is filled in
    // and its event set on the way out, and `GetOverlappedResult` finds
    // it done. A pipe or the console has no offsets and ignores them, as
    // on Windows.
    // The console's input, by any of its handles, is read as the
    // standard input is; its output cannot be read.
    let handle = match handles::console_of(handle) {
        Some(handles::CONSOLE_INPUT) => HANDLE_STDIN as Handle,
        Some(_) if handle as isize != 1 && handle as isize != 2 => {
            set_error(ERROR_INVALID_HANDLE);
            return 0;
        }
        _ => handle,
    };
    let ov = overlapped as *mut usize;
    if is_pipe(handle) {
        return unsafe { pipes::read(handle, buffer, to_read, read, ov) };
    }
    let n = if !ov.is_null() && is_file(handle) {
        // At the offset, through the kernel's positional read, which
        // moves the handle's position past what it read unless the
        // handle was opened FILE_FLAG_OVERLAPPED - Windows' rule both
        // ways.
        read_at_offset(handle, buffer, to_read as u64, unsafe { wanted_by_unity::offset_of(ov) })
    } else {
        read_all(handle, buffer, to_read as u64)
    };
    if let Some(code) = refusal(n) {
        if !read.is_null() {
            unsafe { *read = 0 };
        }
        // Opened without read access is said as such; anything else is a
        // handle that is not an open file - or, for a pipe or the console,
        // the answer this has always given.
        let code = match code {
            0 if is_file(handle) => ERROR_INVALID_HANDLE,
            0 => ERROR_INVALID_PARAMETER,
            c => c,
        };
        report(false, |l| {
            use core::fmt::Write;
            let _ = l.write_str("ReadFile ");
            l.handle(handle);
            let _ = write!(l, " ({} bytes{})", to_read, if ov.is_null() { "" } else { ", overlapped" });
            l.error(code);
        });
        set_error(code);
        return 0;
    }
    if !read.is_null() {
        unsafe { *read = n as u32 };
    }
    if !ov.is_null() {
        // Reading at or past the end with an OVERLAPPED is
        // ERROR_HANDLE_EOF, where a plain read past the end is a
        // successful read of nothing.
        if n == 0 && to_read > 0 {
            unsafe { wanted_by_unity::complete(ov, wanted_by_unity::STATUS_END_OF_FILE, 0) };
            set_error(38);
            return 0;
        }
        // Through the completion-port hook: a handle associated with a
        // port gets its packet (iocp.rs).
        unsafe { iocp::complete(handle, ov, 0, n) };
    }
    1
}

/// Reads up to `len` bytes at `offset`, in calls of the kernel's most.
fn read_at_offset(handle: Handle, buffer: *mut u8, len: u64, offset: u64) -> u64 {
    const MOST: u64 = 4 * 1024 * 1024;
    let mut done = 0u64;
    while done < len {
        let ask = (len - done).min(MOST);
        let n = unsafe { call_four(SYS_READ_AT, handle as u64, offset + done, buffer as u64 + done, ask) };
        if refusal(n).is_some() {
            return if done == 0 { n } else { done };
        }
        done += n;
        if n < ask {
            break;
        }
    }
    done
}

/// Reads up to `len` bytes, in as many calls as the kernel's limit per
/// call makes it - Windows reads what was asked for unless the file ends
/// first, and a program asking for eight megabytes and getting four
/// would take the rest as the end of the file. The total, or REFUSED if
/// the first call was.
fn read_all(handle: Handle, buffer: *mut u8, len: u64) -> u64 {
    const MOST: u64 = 4 * 1024 * 1024;
    if len == 0 {
        return 0;
    }
    let mut done = 0u64;
    while done < len {
        let ask = (len - done).min(MOST);
        let n = unsafe { call(SYS_READ, handle as u64, buffer as u64 + done, ask) };
        if refusal(n).is_some() {
            return if done == 0 { n } else { done };
        }
        done += n;
        if n < ask {
            break;
        }
    }
    done
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetFileSize(handle: Handle, high: *mut u32) -> u32 {
    if !high.is_null() {
        unsafe { *high = 0 };
    }
    let n = unsafe { call(SYS_SIZE, handle as u64, 0, 0) };
    if n == REFUSED {
        report(false, |l| {
            l.text("GetFileSize ");
            l.handle(handle);
            l.error(ERROR_INVALID_HANDLE);
        });
        set_error(ERROR_INVALID_HANDLE);
        return u32::MAX;
    }
    if !high.is_null() {
        unsafe { *high = (n >> 32) as u32 };
    }
    n as u32
}

// Threads and processes, the console's own handles, and what every
// handle is: handles.rs.
pub use handles::{process_handle, process_of, thread_handle, thread_of};

#[unsafe(no_mangle)]
pub extern "win64" fn CloseHandle(handle: Handle) -> i32 {
    let done = close_handle(handle);
    if done != 0 {
        // Its flags go with it, so a later handle with the same number
        // starts clean.
        handles::forget_flags(handle);
    }
    done
}

/// Closes one handle - the handle, not the object: an object with other
/// handles open on it (a duplicate, a second open of a name) lives until
/// the last of them is closed. A handle that is not open is
/// ERROR_INVALID_HANDLE, whatever its kind.
fn close_handle(handle: Handle) -> i32 {
    let h = handle as u64;
    // The pseudo-handles for this thread and this process are not closed
    // on Windows either, and closing one succeeds.
    if h == u64::MAX || h == u64::MAX - 1 {
        return 1;
    }
    // SetHandleInformation's HANDLE_FLAG_PROTECT_FROM_CLOSE: Windows'
    // close answers STATUS_HANDLE_NOT_CLOSABLE, which is this.
    if handles::protected(handle) {
        set_error(ERROR_INVALID_HANDLE);
        return 0;
    }
    // Standard output and error stand for the console, which is not
    // closed by closing them.
    if h == HANDLE_STDOUT || h == HANDLE_STDERR {
        return 1;
    }
    // Threads, processes and the console's own handles: a place in a
    // table of this library's. A thread holds nothing the handle could
    // release - the kernel recycles a finished thread's slot itself - but
    // the handle is closed, and using it afterwards is refused.
    if let Some(open) = handles::close_own(handle) {
        if open {
            return 1;
        }
        set_error(ERROR_INVALID_HANDLE);
        return 0;
    }
    // A pipe, before it stops being associated with a port: calls left
    // waiting on it are reported there.
    if is_pipe(handle) {
        let open = pipes::close(handle);
        iocp::forget(handle);
        if !open {
            set_error(ERROR_INVALID_HANDLE);
        }
        return open as i32;
    }
    // A completion port is closed here; anything else stops being
    // associated with one, so a later handle with the same number does
    // not inherit its port (iocp.rs).
    if let Some(done) = iocp::close(handle) {
        return done;
    }
    iocp::forget(handle);
    // A handle here is a small number with a mark in its high byte
    // saying what kind of thing it refers to. A mapping closed as though
    // it were a file would close whichever file has that number.
    if let Some(done) = mem::close_mapping(handle) {
        return done;
    }
    if (h as usize) & 0xFF00_0000 == SEARCH_MARK {
        return unsafe { FindClose(handle) };
    }
    if sync::is_sync_handle(handle) {
        return sync::close(handle);
    }
    // A socket closes through CloseHandle on Windows as well as through
    // closesocket; one handle on it, the socket with the last.
    if handles::is_socket(handle) {
        if unsafe { call(SYS_SHUT, h, 0, 0) } == REFUSED {
            set_error(ERROR_INVALID_HANDLE);
            return 0;
        }
        return 1;
    }
    if unsafe { call(SYS_CLOSE, h, 0, 0) } == REFUSED {
        // Not a handle this process holds: Windows says so by name.
        set_error(ERROR_INVALID_HANDLE);
        return 0;
    }
    if is_file(handle) {
        forget_handle_name(handle);
    }
    1
}

/// Rust's standard library reads through this rather than ReadFile,
/// the same way it writes through NtWriteFile.
///
/// The offset argument is honoured when it is given: a read at a
/// stated position is a seek and a read, and ignoring the position
/// would return the right bytes from the wrong place.
#[unsafe(no_mangle)]
pub extern "win64" fn NtReadFile(
    file: Handle,
    _event: Handle,
    _apc: *mut c_void,
    _apc_context: *mut c_void,
    status_block: *mut u64,
    buffer: *mut u8,
    length: u32,
    offset: *mut i64,
    _key: *mut u32,
) -> i32 {
    unsafe {
        if !offset.is_null() {
            let want = *offset;
            // A negative offset means "wherever the file already is",
            // which is how the current position is spelled here.
            if want >= 0 {
                call(SYS_SEEK, file as u64, want as u64, 0);
            }
        }
        let n = read_all(file, buffer, length as u64);
        if !status_block.is_null() {
            *status_block = 0;
            *status_block.add(1) = if n == REFUSED { 0 } else { n };
        }
        if n == REFUSED {
            // STATUS_INVALID_HANDLE
            return 0xC000_0008u32 as i32;
        }
        if n == 0 {
            // STATUS_END_OF_FILE, which the caller reads as "no more"
            // rather than as a failure.
            return 0xC000_0011u32 as i32;
        }
    }
    0
}

#[unsafe(no_mangle)]
pub extern "win64" fn SetFilePointerEx(
    file: Handle,
    distance: i64,
    new_position: *mut i64,
    method: u32,
) -> i32 {
    let at = unsafe { call(SYS_SEEK, file as u64, distance as u64, method as u64) };
    if let Some(code) = refusal(at) {
        // Before the start is ERROR_NEGATIVE_SEEK, which a C runtime
        // opening a file in text mode counts on: it seeks to one byte
        // before the end to look for a Ctrl+Z, and an empty file must
        // answer exactly that or the open fails.
        let code = if code == 0 { ERROR_INVALID_HANDLE } else { code };
        if code != 131 {
            report(false, |l| {
                use core::fmt::Write;
                let _ = l.write_str("SetFilePointerEx ");
                l.handle(file);
                let _ = write!(l, " distance {} method {}", distance, method);
                l.error(code);
            });
        }
        set_error(code);
        return 0;
    }
    if !new_position.is_null() {
        unsafe { *new_position = at as i64 };
    }
    1
}

const FILE_ATTRIBUTE_NORMAL: u32 = 0x80;

/// Everything this kernel knows about a file, which is its length.
///
/// The times are zero and the volume serial is zero. A program that
/// sorts by date will find every file equally old, which is true here
/// - the filesystem records times and this kernel has no clock to
/// compare them against.
#[unsafe(no_mangle)]
pub extern "win64" fn GetFileInformationByHandle(
    file: Handle,
    info: *mut u8,
) -> i32 {
    if info.is_null() {
        set_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let size = unsafe { call(SYS_SIZE, file as u64, 0, 0) };
    if size == REFUSED {
        set_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    unsafe {
        core::ptr::write_bytes(info, 0, 52);
        (info as *mut u32).write_unaligned(FILE_ATTRIBUTE_NORMAL);
        (info.add(32) as *mut u32).write_unaligned((size >> 32) as u32);
        (info.add(36) as *mut u32).write_unaligned(size as u32);
        (info.add(40) as *mut u32).write_unaligned(1); // one link
    }
    1
}

/// The same, in whichever of several shapes was asked for.
///
/// Only the two classes a program reaching for a file's length
/// actually uses. Anything else is refused by name rather than filled
/// with zeroes, because a caller that gets a successful answer to a
/// question this does not understand will believe it.
#[unsafe(no_mangle)]
pub extern "win64" fn GetFileInformationByHandleEx(
    file: Handle,
    class: u32,
    info: *mut u8,
    length: u32,
) -> i32 {
    const FILE_BASIC_INFO: u32 = 0;
    const FILE_STANDARD_INFO: u32 = 1;

    if info.is_null() {
        set_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let size = unsafe { call(SYS_SIZE, file as u64, 0, 0) };
    if size == REFUSED {
        set_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    match class {
        FILE_BASIC_INFO if length >= 40 => unsafe {
            core::ptr::write_bytes(info, 0, 40);
            (info.add(32) as *mut u32).write_unaligned(FILE_ATTRIBUTE_NORMAL);
            1
        },
        FILE_STANDARD_INFO if length >= 24 => unsafe {
            core::ptr::write_bytes(info, 0, 24);
            (info as *mut i64).write_unaligned(size as i64);      // allocated
            (info.add(8) as *mut i64).write_unaligned(size as i64); // end of file
            (info.add(16) as *mut u32).write_unaligned(1);          // links
            1
        },
        _ => {
            set_error(ERROR_NOT_SUPPORTED);
            0
        }
    }
}

/// The classes that change a file through its handle: deleting it when
/// the handle closes (FILE_DISPOSITION_INFO, and the Ex form's DELETE
/// flag), and where it ends (FILE_END_OF_FILE_INFO). How much is
/// allocated for it is a hint the filesystem has no use for, and is
/// accepted. Anything else is refused by name - times and attributes
/// are not kept here yet.
#[unsafe(no_mangle)]
pub extern "win64" fn SetFileInformationByHandle(
    file: Handle,
    class: u32,
    info: *mut u8,
    length: u32,
) -> i32 {
    const FILE_DISPOSITION_INFO: u32 = 4;
    const FILE_ALLOCATION_INFO: u32 = 5;
    const FILE_END_OF_FILE_INFO: u32 = 6;
    const FILE_DISPOSITION_INFO_EX: u32 = 21;
    if info.is_null() {
        set_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let answer = unsafe {
        match class {
            FILE_DISPOSITION_INFO if length >= 1 => call(SYS_FCTL, file as u64, 0, (*info != 0) as u64),
            FILE_DISPOSITION_INFO_EX if length >= 4 => {
                call(SYS_FCTL, file as u64, 0, ((info as *const u32).read_unaligned() & 1) as u64)
            }
            FILE_END_OF_FILE_INFO if length >= 8 => {
                call(SYS_SET_LEN, file as u64, (info as *const u64).read_unaligned(), 0)
            }
            FILE_ALLOCATION_INFO if length >= 8 => 0,
            _ => {
                set_error(ERROR_NOT_SUPPORTED);
                return 0;
            }
        }
    };
    match refusal(answer) {
        None => 1,
        Some(code) => {
            let code = if code == 0 { ERROR_INVALID_HANDLE } else { code };
            report(false, |l| {
                use core::fmt::Write;
                let _ = l.write_str("SetFileInformationByHandle ");
                l.handle(file);
                let _ = write!(l, " class {}", class);
                l.error(code);
            });
            set_error(code);
            0
        }
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn SetFileTime(
    _file: Handle,
    _created: *const u64,
    _accessed: *const u64,
    _written: *const u64,
) -> i32 {
    set_error(ERROR_NOT_SUPPORTED);
    0
}

// ---- process, thread, module -----------------------------------------

/// Where the image was mapped. The loader writes it here before the
/// program starts, because a program asking for its own module handle
/// is asking for this and there is no other way to know it.
#[unsafe(no_mangle)]
pub static IMAGE_BASE: AtomicUsize = AtomicUsize::new(0);

/// Libraries the kernel placed for this program, and where each one's
/// `DllMain` is.
///
/// Filled in by the kernel before ring 3 starts, read by `muninn_start`
/// below. It lives here rather than being called from the kernel
/// because `DllMain` is a Win64 function taking three arguments in rcx,
/// rdx and r8, and the kernel's way into ring 3 passes exactly one, in
/// rdi. Arranging three argument registers across a privilege boundary
/// from assembly is work; calling a function from Rust is not.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct LoadedLibrary {
    /// Where it was placed, which is also its module handle.
    pub base: u64,
    /// Its `DllMain`, already an absolute address. Zero if it has none.
    pub entry: u64,
}

/// Sixty-four, and it has to match `SHIM_LIBRARIES` in kernel/src/user.rs.
/// Sixteen was more than anything here loaded until DXVK, which brings
/// two libraries that between them import from a dozen more. A fixed
/// array means the kernel can write it without the shim having a heap.
///
/// The kernel appends here for a library loaded at run time as well as
/// for those placed with the program, always in the order they must be
/// started in; `loader::start_pending` starts whatever has not been.
pub const MAX_LIBRARIES: usize = 64;

#[unsafe(no_mangle)]
pub static mut DLL_TABLE: [LoadedLibrary; MAX_LIBRARIES] =
    [LoadedLibrary { base: 0, entry: 0 }; MAX_LIBRARIES];

#[unsafe(no_mangle)]
pub static DLL_COUNT: AtomicUsize = AtomicUsize::new(0);

/// Where ring 3 actually begins.
///
/// The kernel enters here rather than at the program's entry point, with
/// that entry point as the argument, so that every library's `DllMain`
/// has run before the program's first instruction. That is the order
/// Windows guarantees and the order a C runtime library depends on -
/// `ucrtbase` and `vcruntime140` do all of their setup in `DllMain`, so
/// a program linked against them that is started without it runs with an
/// uninitialised runtime and fails somewhere with no relationship to the
/// cause.
///
/// `reserved` is non-zero to mean the library was loaded with the
/// program rather than by a later `LoadLibrary` call, which is what
/// Windows passes and what some libraries check.
///
/// Declared `sysv64` on purpose: the kernel's way into ring 3 leaves its
/// one argument in rdi, which is the first argument in that convention
/// and the fourth in Windows'. Saying so here is cheaper than being
/// wrong about it later.
#[unsafe(no_mangle)]
pub unsafe extern "sysv64" fn muninn_start(program_entry: u64) -> ! {
    // The process's id is its first thread's, which is what the parent's
    // CreateProcess was told it was (PROCESS_INFORMATION.dwProcessId).
    MAIN_THREAD.store(GetCurrentThreadId(), Ordering::Relaxed);
    // Where the kernel should send a fault instead of ending the
    // program. Registered before any of the program's own code runs,
    // including a library's `DllMain` - a fault in one of those is as
    // catchable as a fault anywhere else, and a program that registers
    // this itself would be too late.
    unsafe { call(SYS_HANDLER, 0, muninn_dispatch as usize as u64, 0) };

    // Every library, in the order the kernel worked out - each after
    // the ones it imports from - with its TLS callbacks before its
    // `DllMain`, and then the program's own TLS callbacks. Windows
    // refuses to start a program whose library said no, and so does
    // this; that happens in there.
    unsafe { loader::start_process() };

    let entry: unsafe extern "win64" fn() -> ! =
        unsafe { core::mem::transmute(program_entry) };
    unsafe { entry() }
}

#[unsafe(no_mangle)]
pub extern "win64" fn ExitProcess(code: u32) -> ! {
    // What the program wrote into views of files reaches the files.
    mem::write_back_all();
    unsafe { call(SYS_EXIT, code as u64, 0, 0) };
    loop {
        core::hint::spin_loop();
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn exit(code: i32) -> ! {
    ExitProcess(code as u32)
}

#[unsafe(no_mangle)]
pub extern "win64" fn _exit(code: i32) -> ! {
    ExitProcess(code as u32)
}

#[unsafe(no_mangle)]
pub extern "win64" fn _cexit() {}

#[unsafe(no_mangle)]
pub extern "win64" fn _c_exit() {}

#[unsafe(no_mangle)]
pub extern "win64" fn terminate() -> ! {
    say(b"  the runtime called terminate\n");
    ExitProcess(3)
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetLastError() -> u32 {
    loader::last_error()
}

#[unsafe(no_mangle)]
pub extern "win64" fn SetLastError(code: u32) {
    set_error(code);
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetCurrentProcess() -> Handle {
    // Windows returns a pseudo-handle meaning "me". So does this.
    (-1i64) as u64 as Handle
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetCurrentThread() -> Handle {
    (-2i64) as u64 as Handle
}

/// The id of the thread the process began on (see `muninn_start`).
static MAIN_THREAD: AtomicU32 = AtomicU32::new(0);

/// The process's id: its first thread's id, which is the id its parent
/// was given for it, so a handle opened on it (`OpenProcess`, or a
/// duplicate of `GetCurrentProcess()`) names this process's first thread
/// to the kernel. It answered 1 for every process, which named no
/// process in particular - a process handle made from it asked the
/// kernel about whatever thread had that number.
#[unsafe(no_mangle)]
pub extern "win64" fn GetCurrentProcessId() -> u32 {
    match MAIN_THREAD.load(Ordering::Relaxed) {
        0 => 1,
        id => id,
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetCurrentThreadId() -> u32 {
    // Asked of the kernel rather than answered with 1, which is what
    // this returned until something keyed on it. See `SYS_SELF`.
    unsafe { call(SYS_SELF, 0, 0, 0) as u32 }
}

#[unsafe(no_mangle)]
pub extern "win64" fn IsThreadAFiber() -> i32 {
    0
}

#[unsafe(no_mangle)]
pub extern "win64" fn SetThreadStackGuarantee(bytes: *mut u32) -> i32 {
    if !bytes.is_null() {
        unsafe { *bytes = 0 };
    }
    1
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetModuleHandleA(name: *const u8) -> Handle {
    unsafe { wanted_by_putty::module_handle(name) }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetModuleHandleW(name: *const u16) -> Handle {
    unsafe { wanted_by_putty::module_handle_wide(name) }
}

/// By name, or - with GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS - by an
/// address inside the module, which is how a library finds itself (IL2CPP
/// and the Microsoft C++ runtime both ask). The flag used to be ignored
/// and the address read as a name.
#[unsafe(no_mangle)]
pub extern "win64" fn GetModuleHandleExW(
    flags: u32,
    name: *const u16,
    out: *mut Handle,
) -> i32 {
    let h = if flags & wanted_by_dxvk::FROM_ADDRESS != 0 {
        unsafe { wanted_by_dxvk::module_from_address(name as u64) }
    } else {
        unsafe { GetModuleHandleW(name) }
    };
    if !out.is_null() {
        unsafe { *out = h };
    }
    if h.is_null() { 0 } else { 1 }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetProcAddress(module: Handle, name: *const u8) -> *mut c_void {
    unsafe { wanted_by_putty::proc_address(module, name) }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn LoadLibraryA(name: *const u8) -> Handle {
    unsafe { wanted_by_putty::load_library(name) }
}

// ---- environment and the command line --------------------------------

/// Where the kernel writes this program's command line, in both
/// encodings, inside the program's own memory.
///
/// These must match PE_CMDLINE and PE_CMDLINE_W in kernel/src/user.rs.
/// Two places know this number and there is no third to check them
/// against - the same arrangement as the executable magic, and worth the
/// same wariness.
const CMDLINE: *const u8 = 0x8_0000_804000 as *const u8;
const CMDLINE_W: *const u16 = 0x8_0000_805000 as *const u16;

/// What to say when the kernel wrote nothing - a program started by the
/// kernel's own startup rather than by another program.
static ARGV0: [u16; 7] = [
    b'm' as u16, b'u' as u16, b'n' as u16, b'i' as u16, b'n' as u16, b'n' as u16, 0,
];
static ARGV0_NARROW: [u8; 7] = *b"muninn\0";
static ARGC: i32 = 1;
static mut ARGV_PTRS: [*const u8; 2] = [core::ptr::null(), core::ptr::null()];
/// An environment block is a run of NUL-terminated strings ending in
/// an empty one. This is the empty one.
static EMPTY_ENVIRONMENT: [u8; 2] = [0, 0];

/// Windows hands a program one string, not an argument array - splitting
/// it is the runtime's job, which is why this exists at all and why two
/// programs can disagree about how to parse the same line.
///
/// An empty first byte means the kernel wrote nothing, which happens for
/// a program its own startup began rather than one a program asked for.
/// Falling back to the name is better than handing back an empty string
/// that a runtime will treat as "invoked with nothing, not even argv[0]"
/// and refuse to start on.
#[unsafe(no_mangle)]
pub extern "win64" fn GetCommandLineA() -> *const u8 {
    if unsafe { *CMDLINE } == 0 {
        return ARGV0_NARROW.as_ptr();
    }
    CMDLINE
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetCommandLineW() -> *const u16 {
    if unsafe { *CMDLINE_W } == 0 {
        return ARGV0.as_ptr();
    }
    CMDLINE_W
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetEnvironmentVariableW(
    name: *const u16,
    buffer: *mut u16,
    size: u32,
) -> u32 {
    unsafe { wanted_by_putty::env_get(name, buffer, size) }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetCurrentDirectoryW(size: u32, buffer: *mut u16) -> u32 {
    // The root, which is the only current directory there is, with its
    // drive - see GetCurrentDirectoryA. It said `\` alone, which no
    // Windows says.
    let text = wanted_by_putty::CURRENT_DIRECTORY;
    let n = text.len() as u32;
    unsafe {
        if buffer.is_null() || size <= n {
            return n + 1;
        }
        for (i, &b) in text.iter().enumerate() {
            buffer.add(i).write_unaligned(b as u16);
        }
        buffer.add(n as usize).write_unaligned(0);
        n
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn FormatMessageW(
    _flags: u32,
    _source: *const c_void,
    _id: u32,
    _language: u32,
    buffer: *mut u16,
    size: u32,
    _args: *mut c_void,
) -> u32 {
    if !buffer.is_null() && size > 0 {
        unsafe { *buffer = 0 };
    }
    0
}

#[unsafe(no_mangle)]
pub extern "win64" fn _configure_narrow_argv(_mode: u32) -> i32 {
    unsafe {
        ARGV_PTRS[0] = ARGV0_NARROW.as_ptr();
        ARGV_PTRS[1] = core::ptr::null();
    }
    0
}

#[unsafe(no_mangle)]
pub extern "win64" fn _initialize_narrow_environment() -> i32 {
    0
}

#[unsafe(no_mangle)]
pub extern "win64" fn _get_initial_narrow_environment() -> *const u8 {
    EMPTY_ENVIRONMENT.as_ptr()
}

#[unsafe(no_mangle)]
pub extern "win64" fn __p___argc() -> *const i32 {
    &ARGC
}

/// `__argv`, the variable: what `__p___argv` hands out the address of.
static mut ARGV: *mut *const u8 = core::ptr::null_mut();

/// The address of `__argv` - a pointer to the variable holding the
/// array, one level more than the array itself.
///
/// This handed out the array, so a caller doing what the call is for,
/// `*__p___argv()`, took `"muninn"`'s first eight bytes as the array and
/// `argv[0]` as a pointer made of letters. Nothing noticed while every
/// program here ignored its arguments; MinGW's startup code copies them
/// before `main`, and its `strlen` of `argv[0]` faulted.
#[unsafe(no_mangle)]
pub extern "win64" fn __p___argv() -> *mut *mut *const u8 {
    unsafe {
        if ARGV.is_null() {
            ARGV = core::ptr::addr_of_mut!(ARGV_PTRS) as *mut *const u8;
        }
        &raw mut ARGV
    }
}

/// Mutable, because what a getter hands out is a place to write:
/// MinGW's startup code stores the program's own `_commode` and `_fmode`
/// through these, and a store into a read-only constant is a fault.
static mut COMMODE: i32 = 0;
static mut FMODE: i32 = 0;

#[unsafe(no_mangle)]
pub extern "win64" fn __p__commode() -> *const i32 {
    &raw const COMMODE
}

/// Text or binary as the default mode for files a program opens. The
/// two are the same here; the variable exists because MinGW's startup
/// code asks where it is before `main`.
#[unsafe(no_mangle)]
pub extern "win64" fn __p__fmode() -> *mut i32 {
    &raw mut FMODE
}

/// `environ` reached through a getter, which is how MinGW's startup
/// code finds it: the address of a variable holding an array of
/// `NAME=VALUE` pointers that ends in a null. There are no variables, so
/// the array is the null alone. Filled in on the call rather than in the
/// initialiser, so nothing depends on this library being relocated.
static mut NO_VARIABLES: [*mut u8; 1] = [core::ptr::null_mut()];
static mut ENVIRON: *mut *mut u8 = core::ptr::null_mut();

#[unsafe(no_mangle)]
pub extern "win64" fn __p__environ() -> *mut *mut *mut u8 {
    unsafe {
        if ENVIRON.is_null() {
            ENVIRON = (&raw mut NO_VARIABLES) as *mut *mut u8;
        }
        &raw mut ENVIRON
    }
}

/// Where a C runtime function would report being handed something
/// invalid. Kept and handed back, as the call promises; nothing here
/// calls it.
static INVALID_PARAMETER: AtomicUsize = AtomicUsize::new(0);

#[unsafe(no_mangle)]
pub extern "win64" fn _set_invalid_parameter_handler(handler: usize) -> usize {
    INVALID_PARAMETER.swap(handler, Ordering::Relaxed)
}

#[unsafe(no_mangle)]
pub extern "win64" fn _set_fmode(_mode: i32) -> i32 {
    0
}

#[unsafe(no_mangle)]
pub extern "win64" fn _set_app_type(_kind: i32) {}

#[unsafe(no_mangle)]
pub extern "win64" fn _configthreadlocale(_mode: i32) -> i32 {
    0
}

#[unsafe(no_mangle)]
pub extern "win64" fn __setusermatherr(_handler: *mut c_void) {}

// ---- runtime startup --------------------------------------------------

/// Calls every initialiser between two pointers.
///
/// This is how a C++ runtime runs static constructors, and it is the
/// one function in this file whose absence stops a program before it
/// starts. The table holds null entries where the linker left gaps and
/// they are skipped rather than called.
#[unsafe(no_mangle)]
pub extern "win64" fn _initterm(first: *const usize, last: *const usize) {
    let mut at = first;
    while at < last {
        let f = unsafe { *at };
        if f != 0 {
            let f: extern "win64" fn() = unsafe { core::mem::transmute(f) };
            f();
        }
        at = unsafe { at.add(1) };
    }
}

/// The same, for initialisers that can fail. Stops at the first that
/// does and reports it, which is what the runtime expects.
#[unsafe(no_mangle)]
pub extern "win64" fn _initterm_e(first: *const usize, last: *const usize) -> i32 {
    let mut at = first;
    while at < last {
        let f = unsafe { *at };
        if f != 0 {
            let f: extern "win64" fn() -> i32 = unsafe { core::mem::transmute(f) };
            let e = f();
            if e != 0 {
                return e;
            }
        }
        at = unsafe { at.add(1) };
    }
    0
}

/// The at-exit table. Entries are recorded and never called: this
/// process ends by `ExitProcess`, which does not come back here.
/// Recording them rather than refusing keeps the runtime happy during
/// startup, and what they would have done is flush buffers that have
/// already been written straight to the console.
static ONEXIT_COUNT: AtomicUsize = AtomicUsize::new(0);

#[unsafe(no_mangle)]
pub extern "win64" fn _initialize_onexit_table(_table: *mut c_void) -> i32 {
    0
}

#[unsafe(no_mangle)]
pub extern "win64" fn _register_onexit_function(
    _table: *mut c_void,
    _f: *mut c_void,
) -> i32 {
    ONEXIT_COUNT.fetch_add(1, Ordering::Relaxed);
    0
}

/// Runs what was registered. Nothing was kept, so nothing runs.
///
/// A library's `DllMain` calls this on detach. Returning success is the
/// honest answer for a table that recorded only a count: there is
/// nothing to execute and nothing failed. What these would have done is
/// flush buffers already written straight to the console.
#[unsafe(no_mangle)]
pub extern "win64" fn _execute_onexit_table(_table: *mut c_void) -> i32 {
    0
}

/// The same filter as `_seh_filter_exe`, for a library rather than a
/// program. A runtime takes its address during startup; if anything ever
/// reaches it, the kernel will have stopped the program first.
#[unsafe(no_mangle)]
pub extern "win64" fn _seh_filter_dll(_code: u32, _info: *mut c_void) -> i32 {
    0
}

/// C++ type information cleanup, called when a library unloads. Nothing
/// here allocates type information, so there is nothing to destroy.
#[unsafe(no_mangle)]
pub extern "win64" fn __std_type_info_destroy_list(_list: *mut c_void) {}


#[unsafe(no_mangle)]
pub extern "win64" fn _crt_atexit(_f: *mut c_void) -> i32 {
    ONEXIT_COUNT.fetch_add(1, Ordering::Relaxed);
    0
}

#[unsafe(no_mangle)]
pub extern "win64" fn _register_thread_local_exe_atexit_callback(_f: *mut c_void) {}


// ---- synchronisation ---------------------------------------------------
//
// The locks, the waits and the objects waited on are in sync.rs. What
// is left here is what does not wait: the list head and the sleeps.

#[unsafe(no_mangle)]
pub extern "win64" fn InitializeSListHead(head: *mut u64) {
    if !head.is_null() {
        unsafe {
            *head = 0;
            *head.add(1) = 0;
        }
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn Sleep(ms: u32) {
    // Gives the core up, which is the entire purpose of this call and is
    // what it did not do: it span on the clock, so a program that slept
    // held the processor for exactly as long as it had asked to be off
    // it. A kernel thread waiting on that program never ran.
    //
    // `Sleep(0)` is the special case and the common one - it means "let
    // somebody else go now" - and falls out of this without a branch:
    // the loop body runs once, yields, and the condition is already
    // satisfied.
    if ms == 0 {
        // "Let somebody else go now", which is a yield and not a sleep.
        unsafe { call(SYS_YIELD, 0, 0, 0) };
        return;
    }
    // The kernel works out each deadline, because it knows what a
    // millisecond is in cycles on this machine and this does not - the
    // three-million figure this used was a guess that is wrong on every
    // processor but one.
    //
    // Until the whole of it has passed, asked again for what is left.
    // One rest is not always the whole sleep: a core with nothing else
    // to run hands itself straight back to the sleeper rather than
    // stopping, and this returned at once - a thread that slept to let
    // another run had not slept at all. Looping here rather than in the
    // kernel keeps each trip short, and between them the program is in
    // ring 3 with interrupts on, so a long sleep never holds a core's
    // interrupts off.
    let per_ms = (clock_hz() / 1000).max(1);
    let until = unsafe { call(SYS_UPTIME, 0, 0, 0) } + ms as u64 * per_ms;
    loop {
        let now = unsafe { call(SYS_UPTIME, 0, 0, 0) };
        if now >= until {
            return;
        }
        let left = ((until - now) / per_ms).max(1);
        unsafe { call(SYS_REST, 1, left, 0) };
    }
}

/// Lets another thread run, without claiming to have slept.
///
/// `SwitchToThread` is the Windows name for exactly this, and a program
/// that spins waiting for something is supposed to call it. Exported
/// because `user32`'s message loop needs it: a program polling for
/// messages that never yields starves whatever was going to send one,
/// and on this system that includes the kernel's own thread.
#[unsafe(no_mangle)]
pub extern "win64" fn SwitchToThread() -> i32 {
    unsafe { call(SYS_YIELD, 0, 0, 0) };
    1
}

// ---- time ---------------------------------------------------------------

#[unsafe(no_mangle)]
pub extern "win64" fn GetTickCount() -> u32 {
    (unsafe { call(SYS_UPTIME, 0, 0, 0) } / (clock_hz() / 1000)) as u32
}

#[unsafe(no_mangle)]
pub extern "win64" fn QueryPerformanceCounter(out: *mut u64) -> i32 {
    if out.is_null() {
        return 0;
    }
    unsafe { *out = call(SYS_UPTIME, 0, 0, 0) };
    1
}

#[unsafe(no_mangle)]
pub extern "win64" fn QueryPerformanceFrequency(out: *mut u64) -> i32 {
    if out.is_null() {
        return 0;
    }
    // The counter is TSC cycles, so the frequency is the TSC's, as the
    // kernel measured it.
    unsafe { *out = clock_hz() };
    1
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetSystemTimeAsFileTime(out: *mut u64) {
    if out.is_null() {
        return;
    }
    // FILETIME counts hundred-nanosecond intervals since 1601. The date
    // is the battery-backed clock the kernel read at boot, carried
    // forward by the cycle counter, so it is monotonic and it is the
    // date - which a program checking a certificate's validity needs:
    // with time since boot offset from 1970, as this used to report,
    // every certificate in the world was "not yet valid". A machine
    // whose clock could not be read still gets time since boot from
    // 1970: honestly wrong about the date, and so every certificate is
    // refused rather than one wrongly believed.
    use core::sync::atomic::{AtomicU64, Ordering};
    static AT_BOOT: AtomicU64 = AtomicU64::new(u64::MAX);
    static CYCLES_THEN: AtomicU64 = AtomicU64::new(0);
    const EPOCH_1601_TO_1970: u64 = 116_444_736_000_000_000;
    if AT_BOOT.load(Ordering::Acquire) == u64::MAX {
        CYCLES_THEN.store(unsafe { call(SYS_WALLCLOCK, 1, 0, 0) }, Ordering::Relaxed);
        let base = match unsafe { call(SYS_WALLCLOCK, 0, 0, 0) } {
            u64::MAX => 0,
            b => b,
        };
        AT_BOOT.store(base, Ordering::Release);
    }
    let base = AT_BOOT.load(Ordering::Acquire);
    let cycles = unsafe { call(SYS_UPTIME, 0, 0, 0) };
    let since = if base == 0 { cycles } else { cycles.saturating_sub(CYCLES_THEN.load(Ordering::Relaxed)) };
    let hundreds_of_ns = (since as u128 * 10_000_000 / clock_hz() as u128) as u64;
    unsafe { *out = EPOCH_1601_TO_1970 + base * 10_000_000 + hundreds_of_ns };
}

// ---- what is left of the old stubs --------------------------------------
//
// The rest of structured exception handling is implemented at the bottom
// of this file and works. These two are the C++ half: a throw goes
// through `_CxxThrowException` into `__CxxFrameHandler3`, which reads
// the compiler's own type tables to decide which `catch` matches. That
// is a different and much larger thing, it sits on top of the machinery
// below, and it is not here - so a C++ program that throws is still
// stopped, and says so rather than returning into a corrupted frame.

#[unsafe(no_mangle)]
pub extern "win64" fn AddVectoredExceptionHandler(
    first: u32,
    handler: *mut c_void,
) -> *mut c_void {
    // Asked before any frame is walked, in the order they were added -
    // or ahead of the rest, for `first`. The handle is the slot's own
    // address, which RemoveVectoredExceptionHandler is given back.
    if handler.is_null() {
        return core::ptr::null_mut();
    }
    let slot = VECTORED.iter().position(|v| {
        v.handler.compare_exchange(0, handler as usize, Ordering::AcqRel, Ordering::Relaxed).is_ok()
    });
    let Some(i) = slot else { return core::ptr::null_mut() };
    let order = if first != 0 {
        VECTORED_FIRST.fetch_sub(1, Ordering::Relaxed)
    } else {
        VECTORED_LAST.fetch_add(1, Ordering::Relaxed)
    };
    VECTORED[i].order.store(order, Ordering::Release);
    &VECTORED[i] as *const Vectored as *mut c_void
}

#[unsafe(no_mangle)]
pub extern "win64" fn RemoveVectoredExceptionHandler(handle: *mut c_void) -> u32 {
    for v in VECTORED.iter() {
        if v as *const Vectored as *mut c_void == handle {
            v.handler.store(0, Ordering::Release);
            return 1;
        }
    }
    0
}

/// One vectored handler, and where it stands in the order.
struct Vectored {
    handler: AtomicUsize,
    order: core::sync::atomic::AtomicIsize,
}

const MAX_VECTORED: usize = 32;
static VECTORED: [Vectored; MAX_VECTORED] = [const {
    Vectored { handler: AtomicUsize::new(0), order: core::sync::atomic::AtomicIsize::new(0) }
}; MAX_VECTORED];
static VECTORED_FIRST: core::sync::atomic::AtomicIsize = core::sync::atomic::AtomicIsize::new(-1);
static VECTORED_LAST: core::sync::atomic::AtomicIsize = core::sync::atomic::AtomicIsize::new(1);

/// Offers an exception to the vectored handlers, lowest order first.
/// True when one of them said to carry on where it happened.
unsafe fn vectored(record: *mut u8, context: *mut u8) -> bool {
    type Vector = extern "win64" fn(*mut ExceptionPointers) -> i32;
    let mut done = [false; MAX_VECTORED];
    loop {
        let mut best: Option<(usize, isize)> = None;
        for (i, v) in VECTORED.iter().enumerate() {
            if done[i] || v.handler.load(Ordering::Acquire) == 0 {
                continue;
            }
            let o = v.order.load(Ordering::Acquire);
            if best.is_none_or(|(_, b)| o < b) {
                best = Some((i, o));
            }
        }
        let Some((i, _)) = best else { return false };
        done[i] = true;
        let h = VECTORED[i].handler.load(Ordering::Acquire);
        if h == 0 {
            continue;
        }
        let mut pointers = ExceptionPointers { record, context };
        let f: Vector = unsafe { core::mem::transmute(h) };
        // EXCEPTION_CONTINUE_EXECUTION.
        if f(&mut pointers) == -1 {
            return true;
        }
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn __current_exception() -> *mut c_void {
    core::ptr::null_mut()
}

#[unsafe(no_mangle)]
pub extern "win64" fn __current_exception_context() -> *mut c_void {
    core::ptr::null_mut()
}

#[unsafe(no_mangle)]
pub extern "win64" fn _seh_filter_exe(_code: u32, _info: *mut c_void) -> i32 {
    // EXCEPTION_EXECUTE_HANDLER, which lets the runtime's own top-level
    // handler run and report rather than returning into the fault.
    1
}

// The table the loader reads is not here. A `const` cannot hold a
// function's address - at compile time a pointer has no integer value -
// so it is generated by tools/mkshim.py from the symbols the linker
// actually produced, and written into the space link.ld reserves at the
// front of the image.

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    say(b"  the shim itself panicked\n");
    ExitProcess(102)
}

// ---- threads ---------------------------------------------------------

/// A thread's starting point, as `CreateThread` was given it.
///
/// The kernel's thread entry takes one argument in rdi, which is the
/// first argument in the convention the kernel uses and the fourth in
/// Windows'. A thread procedure is a Win64 function expecting its
/// argument in rcx. Rather than teach the kernel a second calling
/// convention for one case, the kernel starts every program thread at
/// `muninn_thread` below, which reads the pair and makes the call
/// properly.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct ThreadStart {
    pub routine: u64,
    pub parameter: u64,
}

/// Room for the starting points. Fixed, because the shim has no heap.
///
/// Sixty-four, and - the part that actually mattered - reused. This was
/// four and counted upwards for ever, so a program could create four
/// threads in its whole life however many of them it joined. The slot is
/// only needed between asking for a thread and that thread reading where
/// to begin, which is microseconds, so a table this size is not a limit
/// on how many threads a program may have at once but on how many may be
/// starting at the same instant.
///
/// The kernel's own list of threads is not bounded at all; this was the
/// only limit there was.
pub const MAX_THREADS: usize = 64;

#[unsafe(no_mangle)]
pub static mut THREAD_STARTS: [ThreadStart; MAX_THREADS] =
    [ThreadStart { routine: 0, parameter: 0 }; MAX_THREADS];

/// Which slots are in use, one bit each - which is why there are
/// sixty-four of them.
static TAKEN: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// Takes a free slot, or nothing if every one is mid-start.
fn claim_start() -> Option<usize> {
    loop {
        let held = TAKEN.load(Ordering::Relaxed);
        let free = (!held).trailing_zeros() as usize;
        if free >= MAX_THREADS {
            return None;
        }
        let bit = 1u64 << free;
        if TAKEN
            .compare_exchange(held, held | bit, Ordering::AcqRel, Ordering::Relaxed)
            .is_ok()
        {
            return Some(free);
        }
    }
}

/// Gives one back, once the thread it describes has read it.
fn release_start(which: usize) {
    if which < MAX_THREADS {
        TAKEN.fetch_and(!(1u64 << which), Ordering::Release);
    }
}

type ThreadProc = unsafe extern "win64" fn(parameter: u64) -> u32;

/// Where a program's thread begins, on this side of the boundary.
///
/// Declared `sysv64` for the same reason `muninn_start` is: the kernel
/// leaves its one argument in rdi.
#[unsafe(no_mangle)]
pub unsafe extern "sysv64" fn muninn_thread(which: u64) -> ! {
    let i = (which as usize).min(MAX_THREADS - 1);
    let start = unsafe { (&raw const THREAD_STARTS[i]).read() };
    // Read, so the slot is free. Released here rather than when the
    // thread ends, because that is when it stops being needed - holding
    // it for the life of the thread is what made four threads a lifetime
    // limit instead of a simultaneous-start one.
    release_start(i);
    // Every library that has started is told about the thread before
    // the thread runs anything of the program's, and told it is ending
    // after - which is when DXVK's runtime and winpthreads set up and
    // tear down what they keep per thread.
    unsafe { loader::thread_attach() };
    let mut code = 0u64;
    if start.routine != 0 {
        let f: ThreadProc = unsafe { core::mem::transmute(start.routine) };
        code = unsafe { f(start.parameter) } as u32 as u64;
    }
    unsafe { loader::thread_detach() };
    // The thread is finished; the program is not. `exit` would end the
    // whole process, which is the distinction this call exists for. What
    // the routine returned is its exit code.
    unsafe { call(SYS_LEAVE, code, 0, 0) };
    // Not reached. The kernel does not come back from `leave`.
    loop {
        core::hint::spin_loop();
    }
}

/// `CreateThread`. The handle is the kernel's thread number plus one, so
/// that zero stays available to mean failure the way Windows uses it.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CreateThread(
    _security: *mut c_void,
    stack_size: u64,
    routine: *mut c_void,
    parameter: *mut c_void,
    flags: u32,
    thread_id: *mut u32,
) -> Handle {
    unsafe { create_thread(stack_size, routine, parameter, flags, thread_id, None) }
}

/// `CreateThread`, and `CreateRemoteThreadEx` on this process with the
/// core it would like the thread on (`core`, counting from zero).
unsafe fn create_thread(
    stack_size: u64,
    routine: *mut c_void,
    parameter: *mut c_void,
    flags: u32,
    thread_id: *mut u32,
    core: Option<u8>,
) -> Handle {
    if routine.is_null() {
        return core::ptr::null_mut();
    }
    let Some(slot) = claim_start() else {
        set_error(ERROR_NOT_ENOUGH_MEMORY);
        return core::ptr::null_mut();
    };
    unsafe {
        let at = &raw mut THREAD_STARTS[slot];
        (*at).routine = routine as u64;
        (*at).parameter = parameter as u64;
    }

    // How much stack, as Windows reads the request. With
    // STACK_SIZE_PARAM_IS_A_RESERVATION the number is the stack. Without
    // it the number is how much to commit up front, and the stack is the
    // image's default unless that is smaller - this kernel commits all of
    // a stack, so either way it is the larger of the two that matters.
    // Zero is the image's default, which the kernel looks up itself.
    const STACK_SIZE_PARAM_IS_A_RESERVATION: u32 = 0x0001_0000;
    let stack = if flags & STACK_SIZE_PARAM_IS_A_RESERVATION != 0 || stack_size == 0 {
        stack_size
    } else {
        stack_size.max(loader::image_stack_reserve())
    };

    // Created suspended, if asked: the kernel holds it before its
    // first instruction until `ResumeThread`. winpthreads, which DXVK is
    // built with, creates every thread this way and fills in what the
    // thread will read in between - so a thread that started anyway
    // read it half written.
    const CREATE_SUSPENDED: u32 = 0x0000_0004;
    let suspended = (flags & CREATE_SUSPENDED != 0) as u64;
    // And where: bits 8-15, one more than the core, zero for the
    // creator's (the kernel's `SYS_SPAWN`).
    let placed = suspended | core.map_or(0, |c| (c as u64 + 1) << 8);

    // The kernel starts it at `muninn_thread` with the slot, not at the
    // program's routine with its parameter, because of the argument
    // register mismatch described above.
    let which = unsafe {
        call_four(SYS_SPAWN, muninn_thread as usize as u64, slot as u64, stack, placed)
    };
    if which == REFUSED {
        // Nothing will ever read that slot, so nothing else would ever
        // give it back.
        release_start(slot);
        set_error(ERROR_NOT_ENOUGH_MEMORY);
        return core::ptr::null_mut();
    }
    if !thread_id.is_null() {
        unsafe { *thread_id = which as u32 + 1 };
    }
    thread_handle(which)
}

/// `ExitThread`. Ends this thread and nothing else.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn ExitThread(code: u32) -> ! {
    // The libraries hear about it the same way as for a thread whose
    // routine returned: ending early is still ending.
    unsafe { loader::thread_detach() };
    unsafe { call(SYS_LEAVE, code as u64, 0, 0) };
    loop {
        core::hint::spin_loop();
    }
}

/// `TerminateThread`. The thread ends where it stands: no library hears of
/// it, nothing it held is let go - a lock of this library's included, as
/// one of Windows' own heap is there - and this does not wait for it. An
/// exit code of its own, if it had finished already, stays.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn TerminateThread(thread: Handle, code: u32) -> i32 {
    if thread as isize == -2 {
        unsafe { call(SYS_LEAVE, code as u64, 0, 0) };
    }
    let told = match thread_of(thread) {
        Some(which) => unsafe { call(SYS_TERMINATE, which as u64, code as u64, 0) },
        None => REFUSED,
    };
    if told == REFUSED {
        set_error(ERROR_INVALID_HANDLE);
        return 0;
    }
    1
}

// ---- starting another program ----------------------------------------

/// What `CreateProcess` fills in about what it started.
#[repr(C)]
pub struct ProcessInformation {
    pub process: Handle,
    pub thread: Handle,
    pub process_id: u32,
    pub thread_id: u32,
}

/// How long a NUL-terminated string from a program is, bounded.
fn name_len(at: *const u8) -> usize {
    if at.is_null() {
        return 0;
    }
    let mut n = 0usize;
    unsafe {
        while n < 255 && *at.add(n) != 0 {
            n += 1;
        }
    }
    n
}

/// `CreateProcessA`.
///
/// Ten arguments, of which this honours two: what to run, and where to
/// report what was started. The rest - security descriptors, handle
/// inheritance, an environment block, a working directory - describe
/// things Muninn does not have yet, and a function that accepted them
/// silently would be claiming to have applied them.
///
/// The name is taken from the application argument, or from the command
/// line when that is null, which is the order Windows uses. Arguments
/// within the command line are not passed on: there is nowhere to put
/// them yet, since a program here is started with no argument vector at
/// all.
///
/// Both handles in the result are the same value, because there is one
/// thread in a new process and waiting for it is waiting for the
/// program. Windows distinguishes them; nothing here can tell them
/// apart yet, and pretending otherwise would mean handing back a handle
/// that nothing understands.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CreateProcessA(
    application: *const u8,
    command_line: *const u8,
    _process_attributes: *mut c_void,
    _thread_attributes: *mut c_void,
    inherit_handles: i32,
    _flags: u32,
    _environment: *mut c_void,
    _directory: *const u8,
    startup: *mut c_void,
    info: *mut ProcessInformation,
) -> i32 {
    let name = if !application.is_null() { application } else { command_line };
    let len = name_len(name);
    if len == 0 {
        return 0;
    }
    // The program, as the kernel spells a path: the application name
    // whole, or the first word of the command line - quoted, or up to
    // the first space - and then through the same conversion every file
    // call uses, so `C:\BUSYBOX6.EXE` (which is what GetModuleFileName
    // says, and what a program re-launching itself passes) names the
    // same file `BUSYBOX6.EXE` does. Handed over raw, the drive letter
    // reached the kernel, which takes none, and busybox could not start
    // its own shell.
    let word: &[u8] = unsafe {
        let all = core::slice::from_raw_parts(name, len);
        if !application.is_null() {
            all
        } else if all[0] == b'"' {
            let end = all[1..].iter().position(|&c| c == b'"').map_or(all.len(), |p| p + 1);
            &all[1..end]
        } else {
            let end = all.iter().position(|&c| c == b' ' || c == b'\t').unwrap_or(all.len());
            &all[..end]
        }
    };
    let mut wide = [0u16; 256];
    for (w, &b) in wide.iter_mut().zip(word) {
        *w = winpath::wide_from_ansi(b);
    }
    let mut program = [0u8; 1024];
    let program_len = match winpath::to_kernel(&wide[..word.len()], winpath::OPEN, &mut program) {
        Ok(n) => n,
        Err(code) => {
            set_error(code);
            return 0;
        }
    };
    // The command line goes across as well as the name, because they are
    // different things: a program can be told it was invoked as
    // something other than the file it was loaded from, and a runtime
    // reads argv[0] from the line rather than from the image.
    let line = if !command_line.is_null() { command_line } else { name };

    // What the child's standard input, output and error should be, out
    // of the startup record - which this used to ignore entirely, so
    // every child wrote to the console no matter what its parent had
    // arranged. A shell pipeline is exactly this record: the first
    // program's output set to a pipe the second reads.
    //
    // STARTUPINFOA on x64: cb at 0 (padded to 8), three pointers at 8, 16
    // and 24, seven DWORDs from 32 (dwX .. dwFillAttribute), dwFlags at
    // 60, two WORDs at 64 and 66, lpReserved2 at 72, then the three
    // handles at 80, 88 and 96 - 104 bytes, the layout GetStartupInfoW
    // writes. The flag says whether the handles mean anything; without it
    // they are whatever the caller left on its stack. (This read 44 and
    // 56/64/72 - a 32-bit-style layout - until 2026-12-23; nothing in
    // the repository passes a STARTUPINFO, so only a third-party program
    // asking for its handles would have seen it.)
    // And, behind the three, whether the pipes marked for it go too.
    let mut standard = [0, 0, 0, (inherit_handles != 0) as u64];
    if !startup.is_null() {
        unsafe {
            const STARTF_USESTDHANDLES: u32 = 0x0000_0100;
            let flags = (startup as *const u8).add(60) as *const u32;
            if flags.read_unaligned() & STARTF_USESTDHANDLES != 0 {
                for (i, at) in [80usize, 88, 96].into_iter().enumerate() {
                    let h = ((startup as *const u8).add(at) as *const u64).read_unaligned();
                    // A pipe travels. So does an open file when handles
                    // are inherited: the kernel gives the child an entry
                    // of its own at the same number, for the same open,
                    // so the number means the same file there.
                    if (h as usize) & 0xFF00_0000 == PIPE_MARK || (inherit_handles != 0 && is_file(h as Handle)) {
                        standard[i] = h;
                    }
                }
            }
        }
    }

    let which = unsafe {
        call_five(SYS_RUN, program.as_ptr() as u64, program_len as u64, line as u64,
                  standard.as_ptr() as u64, startup as u64)
    };
    if which == REFUSED {
        return 0;
    }
    if !info.is_null() {
        unsafe {
            // Two handles, closed separately, as Windows gives: a program
            // closes the thread's at once and keeps the process's to
            // wait on.
            (*info).process = process_handle(which);
            (*info).thread = thread_handle(which);
            (*info).process_id = which as u32 + 1;
            (*info).thread_id = which as u32 + 1;
        }
    }
    1
}

// ---- standard input --------------------------------------------------

const SYS_READ_IN: u64 = 6;

/// `ReadConsoleA`. Returns when a line has been typed.
///
/// The count is in characters here and in bytes for `ReadFile`, which
/// for this kernel's single-byte console is the same number - and would
/// not be on a system with a wider one. Worth knowing before anybody
/// widens it.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn ReadConsoleA(
    _handle: Handle,
    buffer: *mut u8,
    to_read: u32,
    read: *mut u32,
    _reserved: *mut c_void,
) -> i32 {
    if buffer.is_null() || to_read == 0 {
        return 0;
    }
    let n = unsafe { call(SYS_READ_IN, 0, buffer as u64, to_read as u64) };
    if n == REFUSED {
        return 0;
    }
    if !read.is_null() {
        unsafe { *read = n as u32 };
    }
    1
}

// ---- what a real program turns out to ask for ------------------------
//
// Every function below was added because a downloaded program imported
// it. None of them were guessed at. Where one cannot do what it says, it
// fails in the way the interface specifies rather than returning a
// plausible zero - a program that is told "no" can take another path,
// and a program that is told "yes" falsely cannot.

/// Code page 437, the original IBM PC set, which is what a console with
/// 128 glyphs and no locale is closest to.
const CP_OEM: u32 = 437;

#[unsafe(no_mangle)]
pub extern "win64" fn GetACP() -> u32 { CP_OEM }
#[unsafe(no_mangle)]
pub extern "win64" fn GetOEMCP() -> u32 { CP_OEM }
#[unsafe(no_mangle)]
pub extern "win64" fn GetConsoleCP() -> u32 { CP_OEM }
#[unsafe(no_mangle)]
pub extern "win64" fn GetConsoleOutputCP() -> u32 { CP_OEM }
#[unsafe(no_mangle)]
pub extern "win64" fn SetConsoleCP(_cp: u32) -> i32 { 1 }
#[unsafe(no_mangle)]
pub extern "win64" fn SetConsoleOutputCP(_cp: u32) -> i32 { 1 }

/// The two code pages that convert as themselves: 437 and UTF-8.
/// Saying another is valid would invite a program to switch to it.
#[unsafe(no_mangle)]
pub extern "win64" fn IsValidCodePage(cp: u32) -> i32 {
    if cp == CP_OEM || cp == CP_UTF8 { 1 } else { 0 }
}

/// File APIs are the narrow ones here, which is what this answers.
#[unsafe(no_mangle)]
pub extern "win64" fn AreFileApisANSI() -> i32 { 1 }

/// No multi-byte lead bytes, because there is one single-byte code page.
#[unsafe(no_mangle)]
pub extern "win64" fn IsDBCSLeadByteEx(_cp: u32, _b: u8) -> i32 { 0 }

/// `CPINFO`: one byte per character, a default of '?', and no lead byte
/// ranges. The shape matters more than the values - a program reads
/// `MaxCharSize` to decide whether to walk a string one byte at a time.
#[repr(C)]
pub struct CpInfo {
    pub max_char_size: u32,
    pub default_char: [u8; 2],
    pub lead_byte: [u8; 12],
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetCPInfo(cp: u32, into: *mut CpInfo) -> i32 {
    if into.is_null() {
        return 0;
    }
    unsafe {
        (*into).max_char_size = if is_utf8(cp) { 4 } else { 1 };
        (*into).default_char = [b'?', 0];
        (*into).lead_byte = [0; 12];
    }
    1
}

// Critical sections are in sync.rs, with the other locks.

// ---- files, the narrow spellings -------------------------------------

/// Everything written through the handle onto the medium before this
/// returns. Nothing is held back in memory on the way to a disk, so
/// what is flushed is the device's own write cache - on the stick, a
/// SCSI SYNCHRONIZE CACHE. It answered "done" without doing anything,
/// which was true of kernel32 and not of the stick.
///
/// The console and pipes have nothing to flush; a handle opened only for
/// reading is refused with ERROR_ACCESS_DENIED, as on Windows.
#[unsafe(no_mangle)]
pub extern "win64" fn FlushFileBuffers(handle: Handle) -> i32 {
    if is_pipe(handle) {
        return pipes::flush(handle);
    }
    if !is_file(handle) {
        return 1;
    }
    let answer = unsafe { call(SYS_FLUSH, handle as u64, 0, 0) };
    match refusal(answer) {
        None => 1,
        Some(code) => {
            let code = if code == 0 { ERROR_INVALID_HANDLE } else { code };
            report(false, |l| {
                l.text("FlushFileBuffers ");
                l.handle(handle);
                l.error(code);
            });
            set_error(code);
            0
        }
    }
}

const FILE_TYPE_CHAR: u32 = 2;
const FILE_TYPE_DISK: u32 = 1;
const FILE_TYPE_PIPE: u32 = 3;

/// The three standard streams are a character device and everything else
/// is a disk file. A program uses this to decide whether seeking is
/// possible, and both answers here are true.
#[unsafe(no_mangle)]
pub extern "win64" fn GetFileType(handle: Handle) -> u32 {
    // Every console handle is a character device: the standard three as
    // this library numbers them (0, 1, 2), the STD_*_HANDLE values, and
    // CONIN$ and CONOUT$. Standard output said "disk" until CONOUT$ had
    // to agree with it.
    // A socket is a pipe to this, on Windows as here.
    if handles::console_of(handle).is_some() {
        FILE_TYPE_CHAR
    } else if is_pipe(handle) || handles::is_socket(handle) {
        FILE_TYPE_PIPE
    } else {
        FILE_TYPE_DISK
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetFileSizeEx(handle: Handle, into: *mut i64) -> i32 {
    unsafe {
        if into.is_null() {
            return 0;
        }
        // The whole size, not the low half of it: a file over 4 GB
        // has a size whose low word can be anything, u32::MAX included.
        let n = call(SYS_SIZE, handle as u64, 0, 0);
        if n == REFUSED {
            report(false, |l| {
                l.text("GetFileSizeEx ");
                l.handle(handle);
                l.error(ERROR_INVALID_HANDLE);
            });
            set_error(ERROR_INVALID_HANDLE);
            return 0;
        }
        *into = n as i64;
        1
    }
}

// ---- things that cannot be done, said so ------------------------------
//
// Each of these is a real capability this system does not have. They
// return the documented failure, which is a different thing from
// returning zero and leaving a program to guess.

// File mappings are in mem.rs.

#[unsafe(no_mangle)]
pub extern "win64" fn DeviceIoControl(
    _handle: Handle, _code: u32, _in: *mut c_void, _in_size: u32,
    _out: *mut c_void, _out_size: u32, _returned: *mut u32, _overlapped: *mut c_void,
) -> i32 {
    set_error(ERROR_NOT_SUPPORTED);
    0
}

#[unsafe(no_mangle)]
pub extern "win64" fn OpenProcess(_access: u32, _inherit: i32, id: u32) -> Handle {
    // A process's id and its handle are the same number here (see
    // CreateProcessA), so opening one by id is handing the id back.
    //
    // It refused every id. busybox-w32's waitpid opens the child by id
    // to wait on it, so every wait failed at once and the shell treated
    // a running child as finished: `cat | wc` gave the prompt back before
    // wc had printed, and a check reading the output caught "70" of
    // "707072". On one core the child had usually finished anyway.
    if id == 0 {
        set_error(ERROR_INVALID_PARAMETER);
        return core::ptr::null_mut();
    }
    process_handle(id as u64 - 1)
}

#[unsafe(no_mangle)]
pub extern "win64" fn CreateToolhelp32Snapshot(_flags: u32, _id: u32) -> Handle {
    set_error(ERROR_NOT_SUPPORTED);
    (-1isize) as Handle
}

// ReadProcessMemory is in wanted_by_chromium.rs, with WriteProcessMemory.

/// A thread in another process is not something one program may make
/// here; in its own process - the pseudo-handle - it is `CreateThread`.
#[unsafe(no_mangle)]
pub extern "win64" fn CreateRemoteThread(
    handle: Handle, security: *mut c_void, stack: usize, start: *mut c_void,
    param: *mut c_void, flags: u32, id: *mut u32,
) -> Handle {
    CreateRemoteThreadEx(handle, security, stack, start, param, flags, core::ptr::null_mut(), id)
}

/// `PROC_THREAD_ATTRIBUTE_GROUP_AFFINITY`: a GROUP_AFFINITY - the cores
/// the thread may run on (64 bits), then their group (16). One core is
/// where it is started; more than one is no choice made here.
const ATTRIBUTE_GROUP_AFFINITY: usize = 0x0003_0003;

/// `PROC_THREAD_ATTRIBUTE_IDEAL_PROCESSOR`: a PROCESSOR_NUMBER - group
/// (16 bits), number (8), reserved (8) - naming the core the thread
/// would best run on. Honoured by starting it there: a thread lives on
/// the core it starts on.
const ATTRIBUTE_IDEAL_PROCESSOR: usize = 0x0003_0005;

/// The same, with an attribute list. The attributes that mean anything
/// for a thread here are the two that say where it runs; others are
/// accepted and have no effect, as they had none before this read them.
#[unsafe(no_mangle)]
pub extern "win64" fn CreateRemoteThreadEx(
    handle: Handle, _security: *mut c_void, stack: usize, start: *mut c_void,
    param: *mut c_void, flags: u32, attributes: *mut u8, id: *mut u32,
) -> Handle {
    if handle as isize != -1 {
        set_error(ERROR_NOT_SUPPORTED);
        return core::ptr::null_mut();
    }
    let mut core = None;
    if !attributes.is_null() {
        unsafe {
            let used = (attributes.add(4) as *const u32).read_unaligned() as usize;
            for i in 0..used {
                let slot = attributes.add(8 + 24 * i);
                let attribute = (slot as *const usize).read_unaligned();
                let value = (slot.add(8) as *const usize).read_unaligned() as *const u8;
                let size = (slot.add(16) as *const usize).read_unaligned();
                if attribute == ATTRIBUTE_IDEAL_PROCESSOR && size >= 4 && !value.is_null() {
                    let group = (value as *const u16).read_unaligned();
                    if group == 0 {
                        core = Some(value.add(2).read());
                    }
                }
                if attribute == ATTRIBUTE_GROUP_AFFINITY && size >= 16 && !value.is_null() {
                    let mask = (value as *const u64).read_unaligned();
                    let group = (value.add(8) as *const u16).read_unaligned();
                    if group == 0 && mask.count_ones() == 1 {
                        core = Some(mask.trailing_zeros() as u8);
                    }
                }
            }
        }
    }
    unsafe { create_thread(stack as u64, start, param, flags, id, core) }
}

#[unsafe(no_mangle)]
pub extern "win64" fn LockFileEx(
    _handle: Handle, _flags: u32, _reserved: u32,
    _low: u32, _high: u32, _overlapped: *mut c_void,
) -> i32 {
    // Nothing else can be holding it, so claiming it succeeds is true
    // rather than convenient.
    1
}

// ---- odds and ends a runtime asks during startup ----------------------

#[unsafe(no_mangle)]
pub extern "win64" fn IsWow64Process(_handle: Handle, into: *mut i32) -> i32 {
    if !into.is_null() {
        unsafe { *into = 0 };
    }
    1
}

/// Which machine a process was built for, when that is not this one - 0
/// here always, "not under WOW64" - and which this one is.
#[unsafe(no_mangle)]
pub extern "win64" fn IsWow64Process2(process: Handle, theirs: *mut u16, ours: *mut u16) -> i32 {
    const IMAGE_FILE_MACHINE_AMD64: u16 = 0x8664;
    if process as isize != -1 && handles::process_of(process).is_none() {
        set_error(ERROR_INVALID_HANDLE);
        return 0;
    }
    if theirs.is_null() {
        set_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    unsafe {
        theirs.write_unaligned(0);
        if !ours.is_null() {
            ours.write_unaligned(IMAGE_FILE_MACHINE_AMD64);
        }
    }
    1
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetProcessId(handle: Handle) -> u32 {
    // The pseudo-handle for this process is -1; any other process handle
    // is its own id. It answered 1 for every handle, which made every
    // child of a busybox shell the same process.
    if handle as isize == -1 {
        return GetCurrentProcessId();
    }
    match thread_of(handle) {
        Some(which) => which as u32 + 1,
        None => {
            set_error(ERROR_INVALID_HANDLE);
            0
        }
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetProcessAffinityMask(
    _handle: Handle, process: *mut usize, system: *mut usize,
) -> i32 {
    // One core is available to a program, which is the truth until more
    // than one runs ring 3.
    unsafe {
        if !process.is_null() { *process = 1 };
        if !system.is_null() { *system = 1 };
    }
    1
}

#[unsafe(no_mangle)]
pub extern "win64" fn SetConsoleCtrlHandler(_handler: *mut c_void, _add: i32) -> i32 {
    // Accepted, and it will never be called: there is no key that
    // generates an interrupt. Refusing would stop a program that only
    // wanted to be tidy about being cancelled.
    1
}

#[unsafe(no_mangle)]
pub extern "win64" fn GenerateConsoleCtrlEvent(_event: u32, _group: u32) -> i32 {
    set_error(ERROR_NOT_SUPPORTED);
    0
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetConsoleMode(handle: Handle, mode: *mut u32) -> i32 {
    // Only a console handle has a console mode. This said yes for any
    // handle, so a runtime that asks it to decide whether it is writing
    // to the console (Rust's does) wrote a pipe's or a file's bytes to
    // the screen with WriteConsoleW.
    if handles::console_of(handle).is_none() {
        set_error(ERROR_INVALID_HANDLE);
        return 0;
    }
    if !mode.is_null() {
        // Line input, echo, and processed output - which is what the
        // console actually does.
        unsafe { *mode = 0x0007 };
    }
    1
}

#[unsafe(no_mangle)]
pub extern "win64" fn SetConsoleMode(handle: Handle, _mode: u32) -> i32 {
    if handles::console_of(handle).is_none() {
        set_error(ERROR_INVALID_HANDLE);
        return 0;
    }
    1
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetNumberOfConsoleInputEvents(_handle: Handle, count: *mut u32) -> i32 {
    if !count.is_null() {
        unsafe { *count = 0 };
    }
    1
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetConsoleWindow() -> Handle { core::ptr::null_mut() }

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn LocalFree(mem: *mut c_void) -> *mut c_void {
    unsafe { HeapFree(core::ptr::null_mut(), 0, mem) };
    core::ptr::null_mut()
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GlobalFree(mem: *mut c_void) -> *mut c_void {
    unsafe { LocalFree(mem) }
}

/// Writes to a file, which until now could not be done at all.
///
/// The shim could open a file and read it but not write to it, so
/// `fwrite` to anything but the console had nowhere to go. It goes
/// through `append` rather than a positioned write, which is the one
/// writing primitive the filesystem has: a positioned write means
/// finding the cluster, filling part of it and extending the chain, and
/// each of those has to survive being interrupted. So a write to a file
/// appends, and seeking before writing does not do what it says.
///
/// Stated rather than hidden, because a program that seeks and writes
/// will get the wrong answer and should be findable from here.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn WriteFile(
    handle: Handle,
    buffer: *const u8,
    to_write: u32,
    written: *mut u32,
    overlapped: *mut c_void,
) -> i32 {
    unsafe {
        let ov = overlapped as *mut usize;
        if is_pipe(handle) {
            return pipes::write(handle, buffer, to_write, written, ov);
        }
        let ok = write_file(handle, buffer, to_write, written, ov);
        // Finished before returning, like every write here: the
        // OVERLAPPED says so and its event is set.
        if ok != 0 && !ov.is_null() {
            let n = if written.is_null() { to_write } else { *written };
            iocp::complete(handle, ov, 0, n as u64);
        }
        ok
    }
}

unsafe fn write_file(
    handle: Handle,
    buffer: *const u8,
    to_write: u32,
    written: *mut u32,
    ov: *mut usize,
) -> i32 {
    unsafe {
        // The console, by handle. A program writing to standard output
        // through WriteFile rather than WriteConsoleA is doing a normal
        // thing and must not end up creating a file.
        let h = handle as isize;
        let console = handles::console_of(handle);
        if console == Some(handles::CONSOLE_INPUT) && h != 0 {
            // The console's input cannot be written to.
            set_error(ERROR_INVALID_HANDLE);
            return 0;
        }
        if (-12..=-10).contains(&h) || is_pipe(handle) || console == Some(handles::CONSOLE_OUTPUT) {
            let mut put = 0u32;
            let ok = WriteConsoleA(handle, buffer, to_write, &mut put, core::ptr::null_mut());
            if !written.is_null() {
                *written = put;
            }
            return ok;
        }

        // The sound device. A short write is not a failure here - it
        // means the buffer in front of the hardware is as full as it
        // can safely be, and the caller loops. Reporting the true count
        // rather than the asked-for one is the whole of that contract,
        // and a caller that ignores it writes silence over itself.
        if is_audio(handle) {
            let put = call(
                SYS_WRITE_TO,
                handle as u64,
                buffer as u64,
                to_write as u64,
            );
            if put == REFUSED {
                set_error(ERROR_NOT_SUPPORTED);
                return 0;
            }
            if !written.is_null() {
                *written = put as u32;
            }
            return 1;
        }

        if !written.is_null() {
            *written = 0;
        }
        // A file: at the handle's position, or at the offset an
        // OVERLAPPED names - all ones meaning the end of the file - and
        // only the clusters the bytes land in are written.
        let at = if ov.is_null() { AT_POSITION } else { wanted_by_unity::offset_of(ov) };
        let put = write_all(handle, buffer, to_write as u64, at);
        if let Some(code) = refusal(put) {
            let code = if code == 0 { ERROR_INVALID_HANDLE } else { code };
            report(false, |l| {
                use core::fmt::Write;
                let _ = l.write_str("WriteFile ");
                l.handle(handle);
                let _ = write!(l, " ({} bytes", to_write);
                match at {
                    AT_POSITION => {}
                    AT_END => { let _ = l.write_str(", at the end"); }
                    o => { let _ = write!(l, ", at {}", o); }
                }
                let _ = l.write_str(")");
                l.error(code);
            });
            set_error(code);
            return 0;
        }
        if !written.is_null() {
            *written = put as u32;
        }
        1
    }
}

/// Writes `len` bytes at `at` (an offset, `AT_END` or `AT_POSITION`) in
/// calls of the kernel's most. All of them, or the refusal.
fn write_all(handle: Handle, buffer: *const u8, len: u64, at: u64) -> u64 {
    const MOST: u64 = 4 * 1024 * 1024;
    if len == 0 {
        // Zero bytes is a successful write of nothing, and moves nothing -
        // but the handle must still be one that can be written.
        return match file_access(handle) {
            Some((access, _)) if access & 6 != 0 => 0,
            Some(_) => u64::MAX - ERROR_ACCESS_DENIED_CODE as u64,
            None => REFUSED,
        };
    }
    let mut done = 0u64;
    while done < len {
        let ask = (len - done).min(MOST);
        let offset = match at {
            AT_POSITION | AT_END => at,
            o => o + done,
        };
        let n = unsafe { call_four(SYS_WRITE_AT, handle as u64, offset, buffer as u64 + done, ask) };
        if refusal(n).is_some() {
            return n;
        }
        done += n;
    }
    done
}

const ERROR_ACCESS_DENIED_CODE: u32 = 5;

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetEnvironmentVariableA(
    _name: *const u8,
    buffer: *mut u8,
    size: u32,
) -> u32 {
    // Zero with an error set is "there is no such variable", which is
    // true of every variable: there is no environment.
    unsafe {
        if !buffer.is_null() && size > 0 {
            *buffer = 0;
        }
    }
    set_error(ERROR_ENVVAR_NOT_FOUND);
    0
}

// ---- enumerating a directory -----------------------------------------

const SYS_ENTRY: u64 = 19;
const SYS_STATUS: u64 = 20;
const SYS_SHARE: u64 = 21;
const SYS_VIEW: u64 = 22;
const SYS_UNSHARE: u64 = 23;
const SYS_PIPE: u64 = 24;
const SYS_WRITE_TO: u64 = 25;
const SYS_STD: u64 = 26;
const SYS_DESCRIPTOR: u64 = 27;
const SYS_MAP: u64 = 28;
const SYS_WINDOW: u64 = 29;
const SYS_GPU: u64 = 54;
const SYS_KEY: u64 = 30;
const SYS_MOUSE: u64 = 50;
const SYS_LIBRARY: u64 = 51;
const SYS_LOG: u64 = 52;
const SYS_SOCKREADY: u64 = 53;
const SYS_GLYPH: u64 = 32;
const SYS_REST: u64 = 33;
const SYS_CLONE: u64 = 34;
const SYS_SHUT: u64 = 43;
const SYS_HANDLER: u64 = 35;
const SYS_UNWIND: u64 = 36;
const SYS_SELF: u64 = 37;
const SYS_MODULE: u64 = 38;

/// A handle with this in its high byte is one end of a pipe, and the
/// extra bit says which end. The kernel uses the same encoding, because
/// a handle here is a number rather than an entry in a table and the
/// kind has to travel in the number.
const PIPE_MARK: usize = 0x5000_0000;
const PIPE_WRITER: usize = 0x0080_0000;

fn is_pipe(handle: Handle) -> bool {
    (handle as usize) & 0xFF00_0000 == PIPE_MARK
}

/// The sound device's handle, matching the kernel's. It was 0x6000_0000
/// under a top-byte test, which every socket handle also passed - so a
/// WriteFile to a socket went to the loudspeaker.
fn is_audio(handle: Handle) -> bool {
    handle as usize == handles::AUDIO_MARK
}

/// Whether a name asks for a device rather than a file.
///
/// `CreateFile` opening a device is how Windows has always reached one,
/// and the spelling is `\\.\name`. The other two spellings are here
/// because a program built for either personality should find the same
/// device - and because `audio` on its own is what somebody types at a
/// prompt before reading any documentation.
fn device_name(narrow: &[u8], n: usize) -> bool {
    let name = &narrow[..n];
    name.eq_ignore_ascii_case(b"audio")
        || name.eq_ignore_ascii_case(b"\\\\.\\audio")
        || name.eq_ignore_ascii_case(b"/dev/audio")
}

// ---- the console, as much of it as there is --------------------------

#[repr(C)]
pub struct ConsoleScreenBufferInfo {
    pub size_x: i16,
    pub size_y: i16,
    pub cursor_x: i16,
    pub cursor_y: i16,
    pub attributes: u16,
    pub left: i16,
    pub top: i16,
    pub right: i16,
    pub bottom: i16,
    pub max_x: i16,
    pub max_y: i16,
}

/// Eighty by twenty-five, which is not what the screen is - it is
/// whatever the framebuffer divided by the font comes to - but is the
/// size every program is written to cope with, and reporting the real
/// one would mean the console and this agreeing about a number neither
/// currently tracks.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetConsoleScreenBufferInfo(
    _handle: Handle,
    into: *mut ConsoleScreenBufferInfo,
) -> i32 {
    unsafe {
        if into.is_null() {
            return 0;
        }
        (*into).size_x = 80;
        (*into).size_y = 25;
        (*into).cursor_x = 0;
        (*into).cursor_y = 0;
        (*into).attributes = 7;
        (*into).left = 0;
        (*into).top = 0;
        (*into).right = 79;
        (*into).bottom = 24;
        (*into).max_x = 80;
        (*into).max_y = 25;
    }
    1
}

/// Colour, cursor movement and block fills - the things a program does
/// to draw a box. Accepted and ignored: the console writes forward and
/// has no way to go back over what it wrote. A program that colours its
/// output gets it uncoloured, which is worse than it wanted and better
/// than stopping.
#[unsafe(no_mangle)]
pub extern "win64" fn SetConsoleTextAttribute(_handle: Handle, _attributes: u16) -> i32 { 1 }
#[unsafe(no_mangle)]
pub extern "win64" fn SetConsoleCursorPosition(_handle: Handle, _at: u32) -> i32 { 1 }
#[unsafe(no_mangle)]
pub extern "win64" fn SetConsoleScreenBufferSize(_handle: Handle, _size: u32) -> i32 { 1 }
#[unsafe(no_mangle)]
pub extern "win64" fn SetConsoleActiveScreenBuffer(_handle: Handle) -> i32 { 1 }
#[unsafe(no_mangle)]
pub extern "win64" fn CreateConsoleScreenBuffer(
    _access: u32, _share: u32, _security: *mut c_void, _flags: u32, _reserved: *mut c_void,
) -> Handle {
    set_error(ERROR_NOT_SUPPORTED);
    HANDLE_INVALID as Handle
}
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn FillConsoleOutputCharacterA(
    _handle: Handle, _ch: u8, length: u32, _at: u32, written: *mut u32,
) -> i32 {
    unsafe { if !written.is_null() { *written = length } };
    1
}
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn FillConsoleOutputAttribute(
    _handle: Handle, _attributes: u16, length: u32, _at: u32, written: *mut u32,
) -> i32 {
    unsafe { if !written.is_null() { *written = length } };
    1
}
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetConsoleTitleA(into: *mut u8, size: u32) -> u32 {
    unsafe {
        let title = b"muninn\0";
        if into.is_null() || (size as usize) < title.len() {
            return 0;
        }
        for (i, b) in title.iter().enumerate() {
            into.add(i).write(*b);
        }
    }
    6
}
#[unsafe(no_mangle)]
pub extern "win64" fn SetConsoleTitleA(_title: *const u8) -> i32 { 1 }

/// Console input as records rather than as text. There is no key queue
/// to read from - input arrives a line at a time through `ReadConsoleA` -
/// so there is never an event waiting.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn PeekConsoleInputW(
    _handle: Handle, _into: *mut c_void, _count: u32, read: *mut u32,
) -> i32 {
    unsafe { if !read.is_null() { *read = 0 } };
    1
}
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn ReadConsoleInputA(
    _handle: Handle, _into: *mut c_void, _count: u32, read: *mut u32,
) -> i32 {
    unsafe { if !read.is_null() { *read = 0 } };
    0
}
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn ReadConsoleInputW(
    handle: Handle, into: *mut c_void, count: u32, read: *mut u32,
) -> i32 {
    unsafe { ReadConsoleInputA(handle, into, count, read) }
}

// ---- the rest of what busybox asked for ------------------------------

/// Windows 10, build 19045. A number, because a program compares against
/// one to decide which interface to use, and the honest answer - "not
/// Windows at all" - is not in the range of this function. Claiming a
/// recent version means a program takes its modern path, which is the
/// one more likely to use calls that exist here.
#[repr(C)]
pub struct OsVersionInfoA {
    pub size: u32,
    pub major: u32,
    pub minor: u32,
    pub build: u32,
    pub platform: u32,
    pub csd: [u8; 128],
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetVersionExA(into: *mut OsVersionInfoA) -> i32 {
    unsafe {
        if into.is_null() {
            return 0;
        }
        (*into).major = 10;
        (*into).minor = 0;
        (*into).build = 19045;
        (*into).platform = 2;
        (*into).csd[0] = 0;
    }
    1
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetSystemDirectoryA(into: *mut u8, size: u32) -> u32 {
    // The root of C:, where the system libraries are (wanted_by_putty.rs).
    let path = wanted_by_putty::SYSTEM_ROOT;
    unsafe {
        if into.is_null() || (size as usize) <= path.len() {
            return path.len() as u32 + 1;
        }
        core::ptr::copy_nonoverlapping(path.as_ptr(), into, path.len());
        into.add(path.len()).write(0);
    }
    path.len() as u32
}

/// One drive, fixed, and it is the one everything is on.
#[unsafe(no_mangle)]
pub extern "win64" fn GetLogicalDrives() -> u32 { 1 << 2 }

#[unsafe(no_mangle)]
pub extern "win64" fn GetDriveTypeA(_root: *const u8) -> u32 { 3 }

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetDiskFreeSpaceExA(
    _root: *const u8, available: *mut u64, total: *mut u64, free: *mut u64,
) -> i32 {
    unsafe {
        // Not known, and a plausible number is better than a refusal: a
        // program that cannot read the free space often declines to
        // write anything at all.
        for p in [available, total, free] {
            if !p.is_null() {
                *p = 64 * 1024 * 1024;
            }
        }
    }
    1
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetDiskFreeSpaceExW(
    _root: *const u16, available: *mut u64, total: *mut u64, free: *mut u64,
) -> i32 {
    unsafe { GetDiskFreeSpaceExA(core::ptr::null(), available, total, free) }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetVolumeInformationA(
    _root: *const u8, name: *mut u8, name_size: u32, serial: *mut u32,
    max_component: *mut u32, flags: *mut u32, fs: *mut u8, fs_size: u32,
) -> i32 {
    unsafe {
        if !name.is_null() && name_size > 7 {
            for (i, b) in b"MUNINN\0".iter().enumerate() {
                name.add(i).write(*b);
            }
        }
        if !fs.is_null() && fs_size > 6 {
            for (i, b) in b"FAT32\0".iter().enumerate() {
                fs.add(i).write(*b);
            }
        }
        if !serial.is_null() { *serial = 0x4D554E49 };
        if !max_component.is_null() { *max_component = 255 };
        if !flags.is_null() { *flags = 0 };
    }
    1
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetVolumeInformationW(
    _root: *const u16, _name: *mut u16, _name_size: u32, serial: *mut u32,
    max_component: *mut u32, flags: *mut u32, _fs: *mut u16, _fs_size: u32,
) -> i32 {
    unsafe {
        if !serial.is_null() { *serial = 0x4D554E49 };
        if !max_component.is_null() { *max_component = 255 };
        if !flags.is_null() { *flags = 0 };
    }
    1
}

/// Volume enumeration, which is a different thing from drive letters and
/// which nothing here models. Refused at the first step so a program's
/// loop never starts rather than ending strangely.
#[unsafe(no_mangle)]
pub extern "win64" fn FindFirstVolumeA(_into: *mut u8, _size: u32) -> Handle {
    set_error(ERROR_NOT_SUPPORTED);
    HANDLE_INVALID as Handle
}
#[unsafe(no_mangle)]
pub extern "win64" fn FindFirstVolumeW(_into: *mut u16, _size: u32) -> Handle {
    set_error(ERROR_NOT_SUPPORTED);
    HANDLE_INVALID as Handle
}
#[unsafe(no_mangle)]
pub extern "win64" fn FindNextVolumeA(_handle: Handle, _into: *mut u8, _size: u32) -> i32 { 0 }
#[unsafe(no_mangle)]
pub extern "win64" fn FindNextVolumeW(_handle: Handle, _into: *mut u16, _size: u32) -> i32 { 0 }
#[unsafe(no_mangle)]
pub extern "win64" fn FindVolumeClose(_handle: Handle) -> i32 { 1 }
#[unsafe(no_mangle)]
pub extern "win64" fn GetVolumeNameForVolumeMountPointA(
    _point: *const u8, _into: *mut u8, _size: u32,
) -> i32 {
    set_error(ERROR_NOT_SUPPORTED);
    0
}
#[unsafe(no_mangle)]
pub extern "win64" fn GetVolumePathNamesForVolumeNameA(
    _volume: *const u8, _into: *mut u8, _size: u32, _returned: *mut u32,
) -> i32 {
    set_error(ERROR_NOT_SUPPORTED);
    0
}

/// The file ends at the handle's position: shorter, with what was past
/// it gone, or longer, with zeroes. The handle must have been opened for
/// writing.
#[unsafe(no_mangle)]
pub extern "win64" fn SetEndOfFile(handle: Handle) -> i32 {
    let at = unsafe { call(SYS_SEEK, handle as u64, 0, 1) };
    let answer = match refusal(at) {
        Some(code) => u64::MAX - code as u64,
        None => unsafe { call(SYS_SET_LEN, handle as u64, at, 0) },
    };
    match refusal(answer) {
        None => 1,
        Some(code) => {
            let code = if code == 0 { ERROR_INVALID_HANDLE } else { code };
            report(false, |l| {
                use core::fmt::Write;
                let _ = l.write_str("SetEndOfFile ");
                l.handle(handle);
                let _ = write!(l, " at {}", at);
                l.error(code);
            });
            set_error(code);
            0
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SetFilePointer(
    handle: Handle, distance: i32, high: *mut i32, from: u32,
) -> u32 {
    unsafe {
        let mut offset = distance as i64;
        if !high.is_null() {
            offset |= (*high as i64) << 32;
        }
        let mut now = 0i64;
        if SetFilePointerEx(handle, offset, &mut now, from) == 0 {
            return u32::MAX;
        }
        if !high.is_null() {
            *high = (now >> 32) as i32;
        }
        now as u32
    }
}

/// What `SetFileAttributesW` does - see there: the attributes a file
/// already has can be "set", a change to them cannot yet be made.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SetFileAttributesA(name: *const u8, attributes: u32) -> i32 {
    wanted_by_unity::set_attributes(unsafe { GetFileAttributesA(name) }, attributes)
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetCompressedFileSizeA(name: *const u8, high: *mut u32) -> u32 {
    unsafe {
        // Nothing is compressed, so this is the ordinary size.
        let _ = name;
        if !high.is_null() {
            *high = 0;
        }
        u32::MAX
    }
}

/// Converting a file time to fields needs a calendar, which this does
/// not have - the months and leap years are a real piece of work and
/// nothing here has needed a date yet. Zeroed rather than guessed.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn FileTimeToSystemTime(ft: *const u64, into: *mut c_void) -> i32 {
    unsafe {
        if ft.is_null() || into.is_null() {
            set_error(ERROR_INVALID_PARAMETER);
            return 0;
        }
        (into as *mut wanted_by_putty::Civil)
            .write_unaligned(wanted_by_putty::civil_of(ft.read_unaligned()));
    }
    1
}

#[unsafe(no_mangle)]
/// How long a program's threads have run, ended ones too, as
/// `GetThreadTimes` gives one thread's.
pub unsafe extern "win64" fn GetProcessTimes(
    handle: Handle, creation: *mut u64, exit: *mut u64, kernel: *mut u64, user: *mut u64,
) -> i32 {
    let Some(cycles) = wanted_by_chromium::process_cycles(handle) else { return 0 };
    unsafe {
        for (p, v) in [(creation, 0), (exit, 0), (kernel, 0), (user, wanted_by_chromium::filetime_units(cycles))] {
            if !p.is_null() {
                p.write_unaligned(v);
            }
        }
    }
    1
}

/// A finished thread's exit code, which `std::thread::join` wants.
///
/// The same question as for a process and answered the same way, through
/// the kernel's record of what a thread exited with.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetExitCodeThread(handle: Handle, code: *mut u32) -> i32 {
    unsafe {
        if code.is_null() {
            return 0;
        }
        let Some(slot) = thread_of(handle) else {
            if handle as isize == -2 {
                *code = 259; // STILL_ACTIVE: the thread asking is running.
                return 1;
            }
            set_error(ERROR_INVALID_HANDLE);
            return 0;
        };
        if call(SYS_JOINED, slot as u64, 0, 0) == 0 {
            *code = 259;
            return 1;
        }
        *code = call(SYS_STATUS, slot as u64, 0, 0) as u32;
        1
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetExitCodeProcess(handle: Handle, code: *mut u32) -> i32 {
    unsafe {
        if code.is_null() {
            return 0;
        }
        let Some(slot) = thread_of(handle) else {
            if handle as isize == -1 {
                *code = 259; // STILL_ACTIVE: the process asking is running.
                return 1;
            }
            set_error(ERROR_INVALID_HANDLE);
            return 0;
        };
        if call(SYS_JOINED, slot as u64, 0, 0) == 0 {
            *code = 259;
            return 1;
        }
        // The real answer, now that a finished program's exit status is
        // kept rather than discarded. This used to always say
        // STILL_ACTIVE, which a shell reads as "the command has not
        // finished" forever.
        *code = call(SYS_STATUS, slot as u64, 0, 0) as u32;
    }
    1
}

/// Ending this process is `ExitProcess`, which now ends every thread of
/// it. Ending another one is not offered to programs yet.
#[unsafe(no_mangle)]
pub extern "win64" fn TerminateProcess(handle: Handle, code: u32) -> i32 {
    if handle as isize == -1 {
        unsafe { call(SYS_EXIT, code as u64, 0, 0) };
    }
    set_error(ERROR_NOT_SUPPORTED);
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn FormatMessageA(
    _flags: u32, _source: *const c_void, _id: u32, _language: u32,
    buffer: *mut u8, size: u32, _args: *mut c_void,
) -> u32 {
    unsafe {
        // An empty string rather than a description. A program printing
        // it gets nothing useful, and a program measuring it gets zero,
        // which is better than a message claiming to explain an error
        // this system does not have a description for.
        if !buffer.is_null() && size > 0 {
            buffer.write(0);
        }
    }
    0
}

/// Loading a library on demand. The loader can do this at startup, from
/// an import table, and not yet on request - that needs the frames and
/// the relocation work done from a system call rather than during layout.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn LoadLibraryExA(name: *const u8, _file: Handle, _flags: u32) -> Handle {
    unsafe { LoadLibraryA(name) }
}


#[unsafe(no_mangle)]
pub extern "win64" fn UnlockFile(
    _handle: Handle, _low: u32, _high: u32, _length_low: u32, _length_high: u32,
) -> i32 { 1 }

#[unsafe(no_mangle)]
pub extern "win64" fn SetSystemTime(_time: *const c_void) -> i32 {
    set_error(ERROR_NOT_SUPPORTED);
    0
}

#[unsafe(no_mangle)]
pub extern "win64" fn SetEnvironmentVariableA(_name: *const u8, _value: *const u8) -> i32 {
    set_error(ERROR_NOT_SUPPORTED);
    0
}

#[unsafe(no_mangle)]
pub extern "win64" fn ReadDirectoryChangesW(
    _handle: Handle, _buffer: *mut c_void, _size: u32, _subtree: i32, _filter: u32,
    _returned: *mut u32, _overlapped: *mut c_void, _routine: *mut c_void,
) -> i32 {
    set_error(ERROR_NOT_SUPPORTED);
    0
}

#[unsafe(no_mangle)]
pub extern "win64" fn Process32First(_snapshot: Handle, _entry: *mut c_void) -> i32 { 0 }
#[unsafe(no_mangle)]
pub extern "win64" fn Process32Next(_snapshot: Handle, _entry: *mut c_void) -> i32 { 0 }
/// The process's own descriptor table, for the C runtime.
///
/// Not a Windows function - there is no Windows function for this,
/// because on Windows the C runtime keeps the table itself and passes it
/// to a child through a reserved field of the startup record. That
/// mechanism needs the runtime to be the one calling `CreateProcess`,
/// and a program that calls it directly - as `busybox`'s shell does -
/// gets nothing.
///
/// So the table lives on the process, where the kernel can hand it to a
/// child whoever did the spawning. This is how the runtime reaches it.
/// Named like the other two functions here that Windows does not have,
/// so it is clear at a glance which calls a real program could expect.
///
/// `what`: 0 reads a descriptor, 1 sets one, 2 takes the first free one.
#[unsafe(no_mangle)]
pub extern "win64" fn muninn_descriptor(what: u64, which: u64, handle: u64) -> u64 {
    unsafe { call(SYS_DESCRIPTOR, what, which, handle) }
}

/// A window, for `user32.dll`.
///
/// Not a Windows function, like `muninn_descriptor` and for the same
/// reason: `user32` is a library of this system's and needs to reach the
/// kernel, and every path to the kernel goes through here. The
/// operations are the kernel's - make, locate, show, present - and
/// `user32` is what turns them into the dozen calls a Windows program
/// actually makes.
#[unsafe(no_mangle)]
pub extern "win64" fn muninn_window(what: u64, a: u64, b: u64, c: u64) -> u64 {
    unsafe { call_four(SYS_WINDOW, what, a, b, c) }
}

/// The graphics card: a channel, memory both sides see, submissions and
/// their fences. Not a Windows function; the operations are the
/// kernel's (kernel/src/gpu.rs), and a driver is what turns them into
/// an API.
#[unsafe(no_mangle)]
pub extern "win64" fn muninn_gpu(what: u64, a: u64, b: u64) -> u64 {
    unsafe { call(SYS_GPU, what, a, b) }
}

/// A character that has been typed, or zero. Does not wait.
#[unsafe(no_mangle)]
pub extern "win64" fn muninn_key() -> u64 {
    unsafe { call(SYS_KEY, 0, 0, 0) }
}

/// Where the pointer is over this program's window: x and y in the
/// window's own coordinates, the buttons, and a bit saying whether it
/// is there at all. A state, not an event - see the kernel's side.
#[unsafe(no_mangle)]
pub extern "win64" fn muninn_mouse() -> u64 {
    unsafe { call(SYS_MOUSE, 0, 0, 0) }
}

/// One character's shape, for `gdi32`.
///
/// The font is the kernel's, because the console needs glyphs before
/// there is a userland at all. A library that draws text asks for them
/// rather than carrying a second copy of the same font - which would be
/// both larger and, the first time one was updated and the other was
/// not, visibly different.
///
/// One intensity byte a pixel. With a null buffer it reports the size of
/// a character cell and writes nothing, which is what a caller laying
/// text out needs before it draws any.
#[unsafe(no_mangle)]
pub extern "win64" fn muninn_glyph(ch: u32, into: *mut u8, max: u64) -> u64 {
    unsafe { call(SYS_GLYPH, ch as u64, into as u64, max) }
}

// ---- exceptions ------------------------------------------------------
//
// Everything above this point happens because a program asked for it.
// This happens because the processor did, and the whole arrangement
// exists so that a program can say "if that goes wrong, come here" and
// have it mean something.
//
// How it fits together. The processor faults; the kernel builds the two
// structures Windows defines on the program's own stack and resumes it
// at `muninn_dispatch` instead of ending it. From there everything is
// ring 3, because it has to be: finding a handler means walking the
// program's stack, and running one means jumping into the program's
// code with the program's registers.
//
// The table parsing stays in the kernel - it was already there for
// fault reports - and is reached through one call that does exactly what
// `RtlVirtualUnwind` does. The deciding is here.
//
// What works: `__try`/`__except` with a filter, `__try`/`__finally`,
// `RaiseException`, an unhandled-exception filter, the Microsoft
// compiler's C++ `throw` (`__CxxFrameHandler3` and `4`, further down),
// and GCC's, whose runtime brings its own handler and drives this
// library through `RaiseException` and `RtlUnwindEx` alone - which is
// why those two have to behave exactly as documented, including when
// they are called from inside a handler.

/// How big a `CONTEXT` is, and where the registers are in it. Not this
/// library's layout to choose: a program allocates one and passes a
/// pointer.
const CONTEXT_SIZE: usize = 1232;
const CTX_RAX: usize = 0x78;
const CTX_RSP: usize = 0x98;
const CTX_RIP: usize = 0xF8;

/// What a handler may answer.
const CONTINUE_EXECUTION: i32 = 0;
const CONTINUE_SEARCH: i32 = 1;
/// `ExceptionNestedException`, which on Windows only the dispatcher's own
/// handler-calling frame returns. A program's handler that says it is
/// treated as declining: the nesting it describes is what `InFlight`
/// tracks here.
const NESTED_EXCEPTION: i32 = 2;

/// `EXCEPTION_RECORD` fields this code reads.
const REC_CODE: usize = 0;
const REC_FLAGS: usize = 4;
const REC_ADDRESS: usize = 16;

/// Bit 1 of the flags: this pass is an unwind, not a search. A
/// `__finally` block runs on the unwind and a `__except` filter runs on
/// the search, and telling them apart is this bit.
const EXCEPTION_UNWINDING: u32 = 0x2;
const EXCEPTION_TARGET_UNWIND: u32 = 0x20;
/// An unwind with no target frame: everything goes.
const EXCEPTION_EXIT_UNWIND: u32 = 0x4;
/// This frame's handler was already running for another unwind when
/// this one reached it, and is being asked again - see `unwind_to`.
const EXCEPTION_COLLIDED_UNWIND: u32 = 0x40;
/// Bit 0: the exception cannot be continued. A handler that answers
/// "continue execution" to one gets STATUS_NONCONTINUABLE_EXCEPTION.
const EXCEPTION_NONCONTINUABLE: u32 = 0x1;
/// Bit 4: raised while a handler further out was running, and being
/// offered to frames below that handler's frame.
const EXCEPTION_NESTED_CALL: u32 = 0x10;

/// The record an unwind is told to finish with a call: parameter 0 is a
/// function, called with the record once the target frame's registers
/// are in hand and before they are loaded, and what it returns is where
/// the target frame resumes. The Microsoft C++ runtime runs every catch
/// block this way (`__CxxCallCatchBlock`).
const STATUS_UNWIND_CONSOLIDATE: u32 = 0x8000_0029;
/// The record `longjmp` unwinds with: parameter 0 is the `_JUMP_BUFFER`
/// `setjmp` filled, and the registers it holds are the ones the target
/// resumes with.
const STATUS_LONGJUMP: u32 = 0x8000_0026;
const STATUS_NONCONTINUABLE_EXCEPTION: u32 = 0xC000_0025;
const STATUS_INVALID_DISPOSITION: u32 = 0xC000_0026;
/// Where the parameters start in an `EXCEPTION_RECORD`, and how many
/// there are.
const REC_COUNT: usize = 24;
const REC_PARAMS: usize = 32;
const REC_NESTED: usize = 8;

/// The code an unwind's record carries when its caller gave none.
const STATUS_UNWIND: u32 = 0xC000_0027;
/// An unwind that walked off the end of the stack without meeting the
/// frame it was sent to.
const STATUS_INVALID_UNWIND_TARGET: u32 = 0xC000_0029;

/// How many frames one walk will look at, counting the jumps over this
/// library's own frames. A real stack is tens of frames deep; the bound
/// is for one that loops.
const WALK_LIMIT: usize = 512;

/// What the kernel writes back about the frame just left.
#[repr(C)]
#[derive(Clone, Copy)]
struct Unwound {
    establisher_frame: u64,
    handler: u64,
    handler_data: u64,
    image_base: u64,
    /// This function's own `.pdata` entry. The compressed C++ tables
    /// write addresses relative to the start of the function and this is
    /// what says where that is.
    function_entry: u64,
    /// Which passes the handler is for: `UNW_FLAG_EHANDLER` for the
    /// search, `UNW_FLAG_UHANDLER` for the unwind. Zero in a prologue or
    /// an epilogue, where no handler applies.
    handler_kind: u64,
    /// In: where the kernel is to write `KNONVOLATILE_CONTEXT_POINTERS`.
    pointers: u64,
}

const UNW_FLAG_EHANDLER: u64 = 0x1;
const UNW_FLAG_UHANDLER: u64 = 0x2;

impl Unwound {
    const fn empty() -> Unwound {
        Unwound {
            establisher_frame: 0,
            handler: 0,
            handler_data: 0,
            image_base: 0,
            function_entry: 0,
            handler_kind: 0,
            pointers: 0,
        }
    }
}

/// `DISPATCHER_CONTEXT`, which a language handler reads to find out
/// where it is and what data is its own.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DispatcherContext {
    pub control_pc: u64,
    pub image_base: u64,
    pub function_entry: u64,
    pub establisher_frame: u64,
    pub target_ip: u64,
    pub context: *mut u8,
    pub language_handler: u64,
    pub handler_data: u64,
    pub history_table: u64,
    pub scope_index: u32,
    pub fill: u32,
}

/// `EXCEPTION_POINTERS`, which is what a filter is handed.
#[repr(C)]
pub struct ExceptionPointers {
    pub record: *mut u8,
    pub context: *mut u8,
}

type Handler = extern "win64" fn(*mut u8, u64, *mut u8, *mut DispatcherContext) -> i32;
type Filter = extern "win64" fn(*mut ExceptionPointers, u64) -> i32;
type Finally = extern "win64" fn(u8, u64);

/// Fills a `CONTEXT` from the registers as they are right now.
///
/// `Rip` is this function's return address and `Rsp` is what the stack
/// pointer will be once it has returned, because that is what the caller
/// means by "where I am" - a context describing the inside of this
/// function would unwind to itself.
///
/// Every part, as Windows' does: the general registers, the flags, the
/// selectors (Windows' numbers - see the kernel's `context.rs`), MXCSR,
/// and the x87 and SSE state in `FltSave`. That last is an `fxsave`,
/// which needs the sixteen-byte alignment a CONTEXT is declared with;
/// a buffer without it (this library's own are byte arrays) gets the
/// sixteen XMM registers and the two control words stored one by one,
/// which is everything a program reads back out of them.
#[unsafe(no_mangle)]
#[unsafe(naked)]
pub unsafe extern "win64" fn RtlCaptureContext(_context: *mut u8) {
    core::arch::naked_asm!(
        "mov [rcx + 0x78], rax",
        "mov [rcx + 0x80], rcx",
        "mov [rcx + 0x88], rdx",
        "mov [rcx + 0x90], rbx",
        "mov [rcx + 0xa0], rbp",
        "mov [rcx + 0xa8], rsi",
        "mov [rcx + 0xb0], rdi",
        "mov [rcx + 0xb8], r8",
        "mov [rcx + 0xc0], r9",
        "mov [rcx + 0xc8], r10",
        "mov [rcx + 0xd0], r11",
        "mov [rcx + 0xd8], r12",
        "mov [rcx + 0xe0], r13",
        "mov [rcx + 0xe8], r14",
        "mov [rcx + 0xf0], r15",
        "pushfq",
        "pop rax",
        "mov [rcx + 0x44], eax",
        // The caller's instruction pointer and stack pointer, which are
        // the return address and whatever is above it.
        "mov rax, [rsp]",
        "mov [rcx + 0xf8], rax",
        "lea rax, [rsp + 8]",
        "mov [rcx + 0x98], rax",
        "mov word ptr [rcx + 0x38], 0x33",
        "mov word ptr [rcx + 0x3a], 0x2b",
        "mov word ptr [rcx + 0x3c], 0x2b",
        "mov word ptr [rcx + 0x3e], 0x53",
        "mov word ptr [rcx + 0x40], 0x2b",
        "mov word ptr [rcx + 0x42], 0x2b",
        "stmxcsr [rcx + 0x34]",
        "test cl, 15",
        "jnz 2f",
        "fxsave [rcx + 0x100]",
        "jmp 3f",
        "2:",
        "fnstcw [rcx + 0x100]",
        "fnstsw [rcx + 0x102]",
        "mov byte ptr [rcx + 0x104], 0",
        "mov eax, [rcx + 0x34]",
        "mov [rcx + 0x118], eax",
        "mov dword ptr [rcx + 0x11c], 0xffbf",
        "movdqu [rcx + 0x1a0], xmm0",
        "movdqu [rcx + 0x1b0], xmm1",
        "movdqu [rcx + 0x1c0], xmm2",
        "movdqu [rcx + 0x1d0], xmm3",
        "movdqu [rcx + 0x1e0], xmm4",
        "movdqu [rcx + 0x1f0], xmm5",
        "movdqu [rcx + 0x200], xmm6",
        "movdqu [rcx + 0x210], xmm7",
        "movdqu [rcx + 0x220], xmm8",
        "movdqu [rcx + 0x230], xmm9",
        "movdqu [rcx + 0x240], xmm10",
        "movdqu [rcx + 0x250], xmm11",
        "movdqu [rcx + 0x260], xmm12",
        "movdqu [rcx + 0x270], xmm13",
        "movdqu [rcx + 0x280], xmm14",
        "movdqu [rcx + 0x290], xmm15",
        "3:",
        // CONTEXT_FULL | CONTEXT_SEGMENTS, which is what Windows' says.
        "mov dword ptr [rcx + 0x30], 0x10000f",
        "ret",
    )
}

/// Loads a `CONTEXT` and goes there. Never returns.
///
/// The last step of catching something: the registers of the frame that
/// is going to handle it, and a jump to the handler's code. Everything
/// this library had in flight below that frame is abandoned by the jump,
/// so it is struck off first - see `InFlight`.
///
/// The record, when there is one, can change what is loaded, as the
/// documented call does for two codes:
///
/// - STATUS_UNWIND_CONSOLIDATE: parameter 0 is a function to call first,
///   with the record, and its answer is where the context resumes. It is
///   called here, on this stack, below every frame the unwind took down
///   - which is the point: a C++ catch block runs this way, and the
///   object it caught by reference is still in the frame that threw it.
///   A walk from inside that call goes on from the target frame
///   (`Trip::Consolidate`), as it does through the frame Windows makes
///   for it.
/// - STATUS_LONGJUMP: parameter 0 is the `_JUMP_BUFFER` `setjmp` filled,
///   and the callee-saved registers, the stack pointer, the instruction
///   pointer and the two floating-point control words come from it.
///
/// Every other record changes nothing.
///
/// A CONTEXT with XSTATE in its flags and the extension laid out after
/// it (`context.rs`) has its extended features loaded too - the upper
/// halves of the YMM registers - so resuming from an exception's
/// context puts back every bit the fault interrupted. A CONTEXT that
/// says XSTATE without a well-formed extension behind it - a copy of
/// one, taken without it - gets the legacy state only.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn RtlRestoreContext(context: *mut u8, record: *mut u8) -> ! {
    unsafe {
        if !record.is_null() {
            let code = (record.add(REC_CODE) as *const u32).read_unaligned();
            let count = (record.add(REC_COUNT) as *const u32).read_unaligned();
            let first = (record.add(REC_PARAMS) as *const u64).read_unaligned();
            if code == STATUS_UNWIND_CONSOLIDATE && count >= 1 && first != 0 {
                let mut note = InFlight::new(Trip::Consolidate, context);
                in_flight_push(&mut note);
                let callback: extern "win64" fn(*mut u8) -> u64 = core::mem::transmute(first);
                let resume = callback(record);
                in_flight_pop(&mut note);
                (context.add(CTX_RIP) as *mut u64).write_unaligned(resume);
            } else if code == STATUS_LONGJUMP && count >= 1 && first != 0 {
                from_jump_buffer(context, first as *const u8);
            }
        }
        in_flight_leave((context.add(CTX_RSP) as *const u64).read_unaligned());
        // The YMM upper halves, for a CONTEXT that carries them - an
        // exception's does on a processor with AVX. Last before the
        // jump, which reloads only the low halves; nothing in between is
        // wider than a general register.
        context::restore_ext(context);
        restore_registers(context, record, mxcsr_writable())
    }
}

/// Copies what `setjmp` saved into a `CONTEXT`. `_JUMP_BUFFER`, as the
/// Microsoft headers lay it out for x64: Frame, Rbx, Rsp, Rbp, Rsi, Rdi,
/// R12 to R15, Rip (eight bytes each), MxCsr (four), FpCsr (two), two
/// spare, then Xmm6 to Xmm15 (sixteen each).
unsafe fn from_jump_buffer(context: *mut u8, buffer: *const u8) {
    unsafe {
        let word = |i: usize| (buffer.add(i * 8) as *const u64).read_unaligned();
        let put = |at: usize, v: u64| (context.add(at) as *mut u64).write_unaligned(v);
        put(0x90, word(1)); // rbx
        put(CTX_RSP, word(2));
        put(0xA0, word(3)); // rbp
        put(0xA8, word(4)); // rsi
        put(0xB0, word(5)); // rdi
        put(0xD8, word(6)); // r12
        put(0xE0, word(7)); // r13
        put(0xE8, word(8)); // r14
        put(0xF0, word(9)); // r15
        put(CTX_RIP, word(10));
        let mxcsr = (buffer.add(88) as *const u32).read_unaligned();
        let fpcsr = (buffer.add(92) as *const u16).read_unaligned();
        (context.add(0x34) as *mut u32).write_unaligned(mxcsr);
        // FltSave's control word and MXCSR, which is what is loaded.
        (context.add(0x100) as *mut u16).write_unaligned(fpcsr);
        (context.add(0x118) as *mut u32).write_unaligned(mxcsr);
        core::ptr::copy_nonoverlapping(buffer.add(96), context.add(0x200), 160);
    }
}

/// The MXCSR bits this processor lets a program set, from an `fxsave`
/// image's MXCSR_MASK - 0xFFBF only if the processor reports none, as
/// the architecture says to assume. Not 0xFFBF always: that leaves out
/// DAZ (bit 6), and masking with it turned denormals-are-zero off in
/// every engine that runs with it, at every exception it caught.
fn mxcsr_writable() -> u32 {
    static MASK: AtomicU32 = AtomicU32::new(0);
    let known = MASK.load(Ordering::Relaxed);
    if known != 0 {
        return known;
    }
    #[repr(C, align(16))]
    struct Image([u8; 512]);
    let mut image = Image([0u8; 512]);
    unsafe {
        core::arch::asm!("fxsave [{at}]", at = in(reg) image.0.as_mut_ptr(),
                         options(nostack, preserves_flags));
    }
    let mask = match u32::from_le_bytes([image.0[28], image.0[29], image.0[30], image.0[31]]) {
        0 => 0xFFBF,
        mask => mask,
    };
    MASK.store(mask, Ordering::Relaxed);
    mask
}

/// The jump itself. Written as a `ret` into a pushed address because
/// that is the only way to set the stack pointer and the instruction
/// pointer in the same breath.
///
/// The x87 and SSE state first, when the CONTEXT carries it
/// (CONTEXT_FLOATING_POINT): `FltSave` is copied to an aligned buffer on
/// this stack, its MXCSR replaced by the CONTEXT's `MxCsr` masked to the
/// bits this processor lets software set (`mask`, the third argument),
/// and that copy `fxrstor`ed. The copy is what makes a CONTEXT written
/// by hand, or one at no particular alignment, safe to restore: a
/// reserved MXCSR bit in an image `fxrstor` reads is a fault, and an
/// unaligned image is one too. Then the flags, from `EFlags`, last of
/// all, through `popfq` on the target stack: only the arithmetic flags
/// and the direction flag, never the trap flag.
#[unsafe(naked)]
unsafe extern "win64" fn restore_registers(_context: *mut u8, _record: *mut u8, _mask: u32) -> ! {
    core::arch::naked_asm!(
        "mov r11, rcx",
        "mov eax, [r11 + 0x30]",
        "and eax, 0x100008",
        "cmp eax, 0x100008",
        "jne 5f",
        // 512 bytes on this stack, aligned; this stack is abandoned below.
        "sub rsp, 528",
        "and rsp, -16",
        "lea rdi, [rsp]",
        "lea rsi, [r11 + 0x100]",
        "mov ecx, 512",
        "rep movsb",
        "mov eax, [r11 + 0x34]",
        "and eax, r8d",
        "mov [rsp + 24], eax",
        "fxrstor [rsp]",
        "5:",
        // The target stack, with the target instruction pointer pushed
        // on it so a `ret` goes there, and the flags below it for the
        // `popfq` just before.
        "mov rax, [r11 + 0xf8]",
        "mov rsp, [r11 + 0x98]",
        "sub rsp, 8",
        "mov [rsp], rax",
        "mov eax, [r11 + 0x44]",
        "and eax, 0xcd5",
        "or eax, 0x202",
        "push rax",
        "mov rax, [r11 + 0x78]",
        "mov rbx, [r11 + 0x90]",
        "mov rbp, [r11 + 0xa0]",
        "mov rsi, [r11 + 0xa8]",
        "mov rdi, [r11 + 0xb0]",
        "mov r8,  [r11 + 0xb8]",
        "mov r9,  [r11 + 0xc0]",
        "mov r10, [r11 + 0xc8]",
        "mov r12, [r11 + 0xd8]",
        "mov r13, [r11 + 0xe0]",
        "mov r14, [r11 + 0xe8]",
        "mov r15, [r11 + 0xf0]",
        "mov rcx, [r11 + 0x80]",
        "mov rdx, [r11 + 0x88]",
        // Last, because it is where everything else came from.
        "mov r11, [r11 + 0xd0]",
        "popfq",
        "ret",
    )
}

/// Takes one frame off a context, and says what handler the frame it
/// left had.
///
/// This is `RtlVirtualUnwind` reduced to what a dispatcher needs. The
/// real one takes nine arguments and can be asked not to update the
/// context; nothing here wants either.
unsafe fn unwind_step(context: *mut u8, out: *mut Unwound) -> bool {
    unsafe { call(SYS_UNWIND, context as u64, out as u64, 0) != REFUSED }
}

/// Where a program's own last word goes, if it set one.
static UNHANDLED: AtomicUsize = AtomicUsize::new(0);

#[unsafe(no_mangle)]
pub extern "win64" fn SetUnhandledExceptionFilter(filter: usize) -> usize {
    UNHANDLED.swap(filter, Ordering::Relaxed)
}

// ---- what is in flight ------------------------------------------------
//
// The dispatcher and the unwinder are this library's code, and this
// library has no function table. On Windows they do: a walk that
// arrives at `RtlDispatchException` or `RtlUnwindEx` steps through them
// like any other frame, and the two little frames that call handlers
// carry handlers of their own, which is how a walk that meets them knows
// what to do next. Here a walk that steps into this library simply
// stops - which was fine for as long as nothing ever walked into it.
//
// Things do. A handler can raise an exception, and it can start an
// unwind, and both of those walk from where they were called - which is
// inside a handler, which is inside the dispatcher. GCC's runtime does
// both on every throw that passes a destructor: its handler, asked to
// clean up a frame during the unwind, raises a second exception
// (`STATUS_GCC_UNWIND`) to cancel the unwind in flight, and the frame
// it wants to stop in catches that one by starting an unwind of its own
// (libgcc's unwind-seh.c). The second exception's walk stepped out of
// the handler, into the unwinder, and stopped; nothing had caught it,
// and DXVK ended with 0x21474343 where its own `catch` was waiting.
//
// So each trip into the dispatcher or the unwinder leaves a note on the
// stack saying where the program was when it came in, and - for an
// unwind - which frame's handler it is calling right now. A walk that
// stops inside this library looks up the note for the frames it has run
// into and carries on the way Windows would:
//
// - Through a dispatch, from where the exception was raised. Those are
//   the frames physically next, and an exception raised in a handler is
//   offered to them like any other.
// - Through an unwind, when it is a dispatch walking: from where the
//   unwind was called, for the same reason.
// - Through an unwind, when it is another unwind walking: the two have
//   collided, and the newer one takes over where the older one is -
//   the frame whose handler is running - and asks that handler again.
//   The frames the older one already took down are not taken down
//   twice, and a frame both are heading for is where both stop.
//
// The notes are chained per thread from the thread block's first word,
// `NT_TIB.ExceptionList` - the head of the exception chain on 32-bit
// Windows, and unused on 64-bit, which makes it the natural place.

/// One frame of a walk: where the program is in the frame about to be
/// left, and - once stepped - where it is in the frame that called it.
#[repr(C)]
struct Walk {
    here: [u8; CONTEXT_SIZE],
    next: [u8; CONTEXT_SIZE],
    /// What the last step said about the frame it left.
    found: Unwound,
    /// Where the program was in that frame, read before the step.
    control: u64,
}

/// A trip into the dispatcher or the unwinder that is still on the
/// stack. Lives in the frame of the function that calls the handlers, so
/// its address is above the stack pointer of every handler it calls -
/// which is how a walk that has stopped in this library finds it.
#[repr(C)]
struct InFlight {
    older: *mut InFlight,
    /// Its own address, scrambled. A note whose frame was abandoned
    /// without being struck off - a `longjmp` out of a handler - stops
    /// matching as soon as anything overwrites it, and a walk that finds
    /// one stops trusting the chain there.
    seal: u64,
    kind: Trip,
    /// Where the program was when it called in: for a dispatch, the
    /// exception's own context; for an unwind, the caller's; for a
    /// consolidation, the target frame's.
    entry: *const u8,
    walk: Walk,
    /// For an unwind, the handler call it is making now, which is what a
    /// collided unwind repeats.
    dispatch: DispatcherContext,
}

/// Which of the three ways into this library a note is for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Trip {
    /// The dispatcher, searching for a handler.
    Dispatch,
    /// `RtlUnwindEx`, calling handlers on the way to a frame.
    Unwind,
    /// The call a consolidating unwind ends with - a C++ catch block,
    /// run on top of the stack it was thrown on. On Windows the frame
    /// that makes that call unwinds straight to the target frame, so a
    /// throw out of a catch block goes from the catch to the function
    /// that holds it and on; this note says where that frame is.
    Consolidate,
}

const SEAL: u64 = 0x4D75_6E69_6E6E_5345;

impl InFlight {
    fn new(kind: Trip, entry: *const u8) -> InFlight {
        InFlight {
            older: core::ptr::null_mut(),
            seal: 0,
            kind,
            entry,
            walk: Walk {
                here: [0; CONTEXT_SIZE],
                next: [0; CONTEXT_SIZE],
                found: Unwound::empty(),
                control: 0,
            },
            dispatch: DispatcherContext {
                control_pc: 0,
                image_base: 0,
                function_entry: 0,
                establisher_frame: 0,
                target_ip: 0,
                context: core::ptr::null_mut(),
                language_handler: 0,
                handler_data: 0,
                history_table: 0,
                scope_index: 0,
                fill: 0,
            },
        }
    }
}

/// The head of this thread's chain: `NT_TIB.ExceptionList`.
fn in_flight_head() -> *mut *mut InFlight {
    loader::teb() as *mut *mut InFlight
}

unsafe fn sealed(at: *mut InFlight) -> bool {
    unsafe { (*at).seal == SEAL ^ at as u64 }
}

/// Puts a note on the chain. Anything already on it at a lower address
/// than this one is finished - its frames are below a live one, so
/// control left them without coming back - and is dropped.
unsafe fn in_flight_push(me: *mut InFlight) {
    unsafe {
        let head = in_flight_head();
        let mut older = *head;
        while !older.is_null() && (!sealed(older) || (older as u64) < me as u64) {
            older = if sealed(older) { (*older).older } else { core::ptr::null_mut() };
        }
        (*me).older = older;
        (*me).seal = SEAL ^ me as u64;
        *head = me;
    }
}

/// Takes a note off as its function returns. Anything newer is gone
/// with it.
unsafe fn in_flight_pop(me: *mut InFlight) {
    unsafe {
        *in_flight_head() = (*me).older;
        (*me).seal = 0;
    }
}

/// Control is about to move to a frame whose stack pointer is `rsp`:
/// every note below that is abandoned by the move.
unsafe fn in_flight_leave(rsp: u64) {
    unsafe {
        let head = in_flight_head();
        let mut at = *head;
        while !at.is_null() && (!sealed(at) || (at as u64) < rsp) {
            if !sealed(at) {
                at = core::ptr::null_mut();
                break;
            }
            let older = (*at).older;
            (*at).seal = 0;
            at = older;
        }
        *head = at;
    }
}

/// The note for the frames of this library a walk has stopped in: the
/// innermost one at or above the walk's stack pointer.
unsafe fn in_flight_at(rsp: u64) -> *mut InFlight {
    unsafe {
        let mut at = *in_flight_head();
        while !at.is_null() && sealed(at) {
            if at as u64 >= rsp {
                return at;
            }
            at = (*at).older;
        }
        core::ptr::null_mut()
    }
}

// Where this library starts and ends, from the linker script - it is
// not a module the kernel keeps a record of, so it cannot be asked.
unsafe extern "C" {
    static __shim_table: u8;
    static __shim_end: u8;
}

/// Whether an address is in this library, which is the one place a walk
/// is expected to stop without having reached the end of the stack.
fn in_this_library(pc: u64) -> bool {
    let start = &raw const __shim_table as u64;
    let end = &raw const __shim_end as u64;
    (start..end).contains(&pc)
}

/// What one step of a walk found.
enum Stepped {
    /// An ordinary frame, described by the walk's `found`.
    Frame,
    /// This library's own frames, belonging to that trip in.
    Crossing(*mut InFlight),
    /// The end of the stack, or a frame nothing describes.
    End,
}

/// Steps a walk one frame: `next` becomes the caller of `here`.
unsafe fn walk_step(walk: *mut Walk) -> Stepped {
    unsafe {
        let here = (*walk).here.as_mut_ptr();
        let next = (*walk).next.as_mut_ptr();
        // Where the program was *in the frame about to be left*, read
        // before the step because the step replaces it with the
        // caller's. A handler matches its guarded regions against this,
        // so the caller's address matches nothing and every `__try`
        // declines - which is exactly what happened once.
        (*walk).control = (here.add(CTX_RIP) as *const u64).read_unaligned();
        core::ptr::copy_nonoverlapping(here as *const u8, next, CONTEXT_SIZE);
        if unwind_step(next, &raw mut (*walk).found) {
            return Stepped::Frame;
        }
        if in_this_library((*walk).control) {
            let trip = in_flight_at((here.add(CTX_RSP) as *const u64).read_unaligned());
            if !trip.is_null() {
                return Stepped::Crossing(trip);
            }
        }
        Stepped::End
    }
}

/// Walks an unwind outward from `(*me).walk.here` to the frame
/// `target`, calling every handler on the way with the record marked as
/// an unwind, so `__finally` blocks and destructors run.
///
/// Stops with `here` describing the target frame itself - the frame's
/// own registers at the point it is at, which is what control goes back
/// to. With `call_target` the target frame's handler is asked too, with
/// `EXCEPTION_TARGET_UNWIND`: that is how the real call works, and GCC's
/// handler uses that call to put the catch's selector in `rdx`. The C++
/// handler below does its own target frame's work and asks for it not
/// to be.
///
/// False if the walk ran out without meeting the target.
unsafe fn unwind_to(
    me: *mut InFlight,
    target: u64,
    target_ip: u64,
    record: *mut u8,
    flags: u32,
    call_target: bool,
) -> bool {
    unsafe {
        let walk = &raw mut (*me).walk;
        for _ in 0..WALK_LIMIT {
            let mut collided = false;
            match walk_step(walk) {
                Stepped::End => return false,
                Stepped::Frame => {
                    let found = &(*walk).found;
                    (*me).dispatch = DispatcherContext {
                        control_pc: (*walk).control,
                        image_base: found.image_base,
                        function_entry: found.function_entry,
                        establisher_frame: found.establisher_frame,
                        target_ip,
                        context: (*walk).here.as_mut_ptr(),
                        language_handler: found.handler,
                        handler_data: found.handler_data,
                        history_table: 0,
                        scope_index: 0,
                        fill: 0,
                    };
                }
                Stepped::Crossing(trip) if (*trip).kind != Trip::Unwind => {
                    // Through a dispatch: on from where its exception
                    // was raised, the frames physically next. Through a
                    // consolidation: on from the frame it was finishing
                    // an unwind to.
                    core::ptr::copy_nonoverlapping((*trip).entry, (*walk).here.as_mut_ptr(), CONTEXT_SIZE);
                    continue;
                }
                Stepped::Crossing(trip) => {
                    // Into another unwind, which is partway through
                    // calling a frame's handler. Take over from there:
                    // that frame, that handler, and the frame after it.
                    core::ptr::copy_nonoverlapping(&raw const (*trip).walk, walk, 1);
                    (*me).dispatch = (*trip).dispatch;
                    (*me).dispatch.context = (*walk).here.as_mut_ptr();
                    (*me).dispatch.target_ip = target_ip;
                    collided = true;
                }
            }

            let frame = (*me).dispatch.establisher_frame;
            let at_target = frame == target;
            if at_target && !call_target {
                return true;
            }
            let handler = (*me).dispatch.language_handler;
            // Only a handler its function said is for the unwind. A
            // collided unwind repeats a call that was being made, which
            // was one.
            if handler != 0 && (collided || (*walk).found.handler_kind & UNW_FLAG_UHANDLER != 0) {
                let mut now = flags;
                if at_target {
                    now |= EXCEPTION_TARGET_UNWIND;
                }
                if collided {
                    now |= EXCEPTION_COLLIDED_UNWIND;
                }
                (record.add(REC_FLAGS) as *mut u32).write_unaligned(now);
                let handler: Handler = core::mem::transmute(handler);
                // The frame's own context, as it stands before the step:
                // the frame being unwound, which is what the real call
                // hands an unwind handler and what it restores at the
                // target - with whatever that handler changed in it.
                handler(record, frame, (*walk).here.as_mut_ptr(), &raw mut (*me).dispatch);
                (record.add(REC_FLAGS) as *mut u32).write_unaligned(flags);
            }
            if at_target {
                return true;
            }
            core::ptr::copy_nonoverlapping((*walk).next.as_ptr(), (*walk).here.as_mut_ptr(), CONTEXT_SIZE);
        }
        false
    }
}

/// Runs every frame's cleanup from where `here` is down to a target,
/// leaving `here` describing the target frame.
///
/// What the C++ handler uses before it runs a catch block: the frames
/// below have to be taken down - destructors and `__finally` blocks run
/// - before anything of the handler's own happens. Afterwards `here`
/// holds the callee-saved registers as the target frame had them, which
/// is the whole reason to walk rather than jump.
unsafe fn run_cleanups_to(here: *mut u8, target_frame: u64, target_ip: u64, record: *mut u8) {
    unsafe {
        let mut me = InFlight::new(Trip::Unwind, here);
        core::ptr::copy_nonoverlapping(here as *const u8, me.walk.here.as_mut_ptr(), CONTEXT_SIZE);
        in_flight_push(&mut me);
        let flags = (record.add(REC_FLAGS) as *const u32).read_unaligned() | EXCEPTION_UNWINDING;
        unwind_to(&mut me, target_frame, target_ip, record, flags, false);
        core::ptr::copy_nonoverlapping(me.walk.here.as_ptr(), here, CONTEXT_SIZE);
        in_flight_pop(&mut me);
    }
}

/// A `CONTEXT` from what one of the naked entry points saved: the
/// registers as its caller had them, at the point of the call.
unsafe fn context_from(saved: *const Saved, at: *mut u8) {
    unsafe {
        for i in 0..16 {
            (at.add(CTX_RAX + i * 8) as *mut u64).write_unaligned((*saved).reg[i]);
        }
        (at.add(CTX_RIP) as *mut u64).write_unaligned((*saved).rip);
        (at.add(CTX_RSP) as *mut u64).write_unaligned((*saved).reg[4]);
        // The x87 and SSE state as the caller had it, which the entry
        // point saved before anything of its own could move a register.
        // A walk carries it frame by frame - each frame that saved XMM6
        // to XMM15 gives its caller's back - and the jump at the end
        // loads it. Without it the jump loaded none, and a catching
        // function got the thrower's callee-saved XMM registers.
        let fx = (*saved).fx;
        if !fx.is_null() {
            core::ptr::copy_nonoverlapping(fx, at.add(0x100), 512);
            let mxcsr = (fx.add(24) as *const u32).read_unaligned();
            (at.add(0x34) as *mut u32).write_unaligned(mxcsr);
        }
        // CONTROL | INTEGER | SEGMENTS, and FLOATING_POINT when it is
        // there, so a handler knows which parts are meaningful.
        let flags = if fx.is_null() { 0x0010_0007 } else { 0x0010_000F };
        (at.add(0x30) as *mut u32).write_unaligned(flags);
    }
}

/// Unwinds to a frame and transfers control to it.
///
/// Called by a language handler that has decided to catch something.
/// Walks from its caller out to the target frame, giving every handler
/// on the way a chance to run its cleanup - which is what `__finally`
/// and a destructor are - then gives the target frame's handler the last
/// word and goes to `target_ip` in that frame, with `return_value` in
/// `rax`.
///
/// From its *caller*, which is what the real call does and what GCC's
/// runtime depends on. `_Unwind_Resume` calls this from a landing pad
/// that has just run a destructor, and the frames to unwind are the ones
/// above that pad, not the ones above wherever the exception started.
/// And a handler calls it from inside the dispatcher, where the walk
/// meets this library's frames and goes on past them (`InFlight`).
///
/// It used to start from the context argument instead, which is only
/// scratch space in the real call and which every caller fills with
/// something different. The argument is not read now, and nor is the
/// history table.
///
/// Naked for the same reason `RaiseException` is: what matters is the
/// caller's position and registers, and a Rust function cannot name
/// either.
#[unsafe(no_mangle)]
#[unsafe(naked)]
pub unsafe extern "win64" fn RtlUnwindEx(
    _target_frame: u64,
    _target_ip: u64,
    _record: *mut u8,
    _return_value: u64,
    _context: *mut u8,
    _history: u64,
) -> ! {
    core::arch::naked_asm!(
        "push rbp",
        "mov rbp, rsp",
        // Shadow space, the three arguments past the fourth, the saved
        // registers above them, and an `fxsave` image above those.
        "sub rsp, 0x2d0",
        "and rsp, -16",
        "fxsave [rsp + 0xd0]",
        "lea r10, [rsp + 0x40]",
        "mov [r10 + 0x00], rax",
        "mov [r10 + 0x08], rcx",
        "mov [r10 + 0x10], rdx",
        "mov [r10 + 0x18], rbx",
        "lea rax, [rbp + 16]",
        "mov [r10 + 0x20], rax",
        "mov rax, [rbp]",
        "mov [r10 + 0x28], rax",
        "mov [r10 + 0x30], rsi",
        "mov [r10 + 0x38], rdi",
        "mov [r10 + 0x40], r8",
        "mov [r10 + 0x48], r9",
        "mov [r10 + 0x50], r10",
        "mov [r10 + 0x58], r11",
        "mov [r10 + 0x60], r12",
        "mov [r10 + 0x68], r13",
        "mov [r10 + 0x70], r14",
        "mov [r10 + 0x78], r15",
        "mov rax, [rbp + 8]",
        "mov [r10 + 0x80], rax",
        "lea rax, [rsp + 0xd0]",
        "mov [r10 + 0x88], rax",
        // The caller's fifth and sixth arguments, passed on, and the
        // saved registers as a seventh.
        "mov rax, [rbp + 0x30]",
        "mov [rsp + 0x20], rax",
        "mov rax, [rbp + 0x38]",
        "mov [rsp + 0x28], rax",
        "mov [rsp + 0x30], r10",
        "call {body}",
        "ud2",
        body = sym unwind_body,
    )
}

/// The part of `RtlUnwindEx` that can be written in Rust.
unsafe extern "win64" fn unwind_body(
    target_frame: u64,
    target_ip: u64,
    record: *mut u8,
    return_value: u64,
    _context: *mut u8,
    _history: u64,
    saved: *const Saved,
) -> ! {
    unsafe {
        let mut entry = [0u8; CONTEXT_SIZE];
        context_from(saved, entry.as_mut_ptr());

        // A record of its own when the caller gave none, as the real
        // call makes one.
        let mut own = [0u8; 152];
        let record = if record.is_null() {
            (own.as_mut_ptr() as *mut u32).write_unaligned(STATUS_UNWIND);
            (own.as_mut_ptr().add(REC_ADDRESS) as *mut u64).write_unaligned((*saved).rip);
            own.as_mut_ptr()
        } else {
            record
        };

        let mut me = InFlight::new(Trip::Unwind, entry.as_ptr());
        core::ptr::copy_nonoverlapping(entry.as_ptr(), me.walk.here.as_mut_ptr(), CONTEXT_SIZE);
        in_flight_push(&mut me);

        // Marked as an unwind, so a handler runs its cleanup rather than
        // its filter. Without this every `__finally` on the way out is
        // skipped and a program leaks whatever it was holding.
        let mut flags = (record.add(REC_FLAGS) as *const u32).read_unaligned() | EXCEPTION_UNWINDING;
        if target_frame == 0 {
            flags |= EXCEPTION_EXIT_UNWIND;
        }
        (record.add(REC_FLAGS) as *mut u32).write_unaligned(flags);

        if !unwind_to(&mut me, target_frame, target_ip, record, flags, true) {
            // Sent to a frame that is not on this stack. Windows raises
            // a status for it; nothing could sensibly catch that, and
            // the honest end is the one that names it.
            in_flight_pop(&mut me);
            call(SYS_HANDLER, 1, 0, 0);
            ExitProcess(STATUS_INVALID_UNWIND_TARGET)
        }

        // Control goes back with the *walked* context, not the one the
        // exception arrived in.
        //
        // This is the part that is easy to get wrong and hard to see. The
        // exception's context holds the callee-saved registers as they
        // were deep inside the call that faulted; the walk restores them
        // frame by frame, which is most of what the unwind codes are for.
        // Jumping with the exception's copy puts the handling function
        // back with somebody else's registers - and a variable the
        // compiler had kept in one of them quietly reverts.
        //
        // It cost a confusing run: all four tests reported success and
        // the total came out at two, because the counter they added to
        // lived in `rbx`.
        //
        // The target frame's own context, then, as its handler left it:
        // GCC's puts the selector of the catch it chose in `rdx`.
        //
        // Except for a consolidating unwind, which resumes wherever the
        // function its record names says (`RtlRestoreContext`): the
        // target address is not where it goes, and the context keeps the
        // target frame's own instruction pointer - which is what a walk
        // from inside that function finds as the frame it unwinds to.
        let here = me.walk.here.as_mut_ptr();
        let code = (record.add(REC_CODE) as *const u32).read_unaligned();
        if code != STATUS_UNWIND_CONSOLIDATE {
            (here.add(CTX_RIP) as *mut u64).write_unaligned(target_ip);
        }
        (here.add(CTX_RAX) as *mut u64).write_unaligned(return_value);
        in_flight_pop(&mut me);
        call(SYS_HANDLER, 1, 0, 0);
        RtlRestoreContext(here, record)
    }
}

/// The handler the Microsoft compiler emits for `__try`.
///
/// It is handed a table the compiler built: for each guarded region, the
/// addresses it covers, a filter to ask, and where to go if the filter
/// says yes. A `__finally` is the same shape with no target, and runs on
/// the unwind rather than the search.
///
/// This is the one piece of the arrangement that is not an operating
/// system's to define - it is the compiler's - and implementing it is
/// what makes `__try` in a C program work rather than merely compile.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn __C_specific_handler(
    record: *mut u8,
    frame: u64,
    context: *mut u8,
    dispatch: *mut DispatcherContext,
) -> i32 {
    unsafe {
        if record.is_null() || dispatch.is_null() {
            return CONTINUE_SEARCH;
        }
        let flags = (record.add(REC_FLAGS) as *const u32).read_unaligned();
        let unwinding = flags & EXCEPTION_UNWINDING != 0;
        let base = (*dispatch).image_base;
        let table = (*dispatch).handler_data as *const u32;
        if table.is_null() {
            return CONTINUE_SEARCH;
        }
        let count = table.read_unaligned() as usize;
        // A table that claims thousands of regions is a table that is not
        // one. The compiler emits a handful per function.
        if count > 256 {
            return CONTINUE_SEARCH;
        }
        let control = (*dispatch).control_pc.wrapping_sub(base) as u32;

        for i in 0..count {
            let entry = table.add(1 + i * 4);
            let begin = entry.read_unaligned();
            let end = entry.add(1).read_unaligned();
            let filter = entry.add(2).read_unaligned();
            let target = entry.add(3).read_unaligned();
            if control < begin || control >= end {
                continue;
            }

            if unwinding {
                // The frame the unwind is going to, and the `__except`
                // it is going to. The regions before this one in the
                // table are nested inside it and have been left; the
                // ones after enclose it and have not, so their
                // `__finally` blocks must not run yet. The table lists
                // the innermost first, which is what makes stopping
                // here right.
                if flags & EXCEPTION_TARGET_UNWIND != 0
                    && target != 0
                    && base + target as u64 == (*dispatch).target_ip
                {
                    return CONTINUE_SEARCH;
                }
                // A `__finally`: no target, and a body to run on the way
                // out. A `__except` has a target and is not this pass's
                // business.
                if target == 0 && filter != 0 {
                    let body: Finally = core::mem::transmute(base + filter as u64);
                    // `TRUE` means "this is an abnormal termination",
                    // which is what an unwind is.
                    body(1, frame);
                }
                continue;
            }

            if target == 0 {
                // A `__finally` on the search pass has nothing to say.
                continue;
            }

            // A filter of 1 is `__except(1)` written out: take it
            // without asking. Anything else is a function to call.
            let verdict = if filter == 1 {
                1
            } else if filter == 0 {
                0
            } else {
                let mut pointers = ExceptionPointers { record, context };
                let f: Filter = core::mem::transmute(base + filter as u64);
                f(&mut pointers, frame)
            };

            match verdict {
                // EXCEPTION_EXECUTE_HANDLER. Unwind to this frame and
                // go to the `__except` body, which never comes back
                // here.
                1 => RtlUnwindEx(frame, base + target as u64, record, 0, context, 0),
                // EXCEPTION_CONTINUE_EXECUTION: put the program back
                // where it faulted and let it try again.
                -1 => return CONTINUE_EXECUTION,
                _ => continue,
            }
        }
        CONTINUE_SEARCH
    }
}

// ---- first chances ----------------------------------------------------------

/// How many exceptions this process has raised. The first
/// `FIRST_CHANCES_LOGGED` are each logged with a short stack; after
/// that, only the count, at each power of two.
static FIRST_CHANCES: AtomicU32 = AtomicU32::new(0);
const FIRST_CHANCES_LOGGED: u32 = 32;

/// A line being written, cut short rather than overrun.
struct Text {
    buf: [u8; 300],
    n: usize,
}

impl core::fmt::Write for Text {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        for &b in s.as_bytes() {
            if self.n + 1 < self.buf.len() {
                self.buf[self.n] = b;
                self.n += 1;
            }
        }
        Ok(())
    }
}

/// Whether `len` bytes at `at` can be read without faulting: both ends
/// committed and neither no-access nor a guard page. The dispatcher must
/// not fault while describing a fault.
fn can_read(at: u64, len: u64) -> bool {
    if at < 0x1_0000 || len == 0 {
        return false;
    }
    let Some(last) = at.checked_add(len - 1) else { return false };
    for probe in [at, last] {
        let mut info = [0u64; 6];
        if unsafe { mem::VirtualQuery(probe as *const c_void, info.as_mut_ptr() as *mut c_void, 48) } == 0 {
            return false;
        }
        // State at 32, Protect at 36.
        let (state, protect) = (info[4] as u32, (info[4] >> 32) as u32);
        const MEM_COMMIT: u32 = 0x1000;
        const PAGE_NOACCESS: u32 = 0x01;
        const PAGE_GUARD: u32 = 0x100;
        if state != MEM_COMMIT || protect == 0 || protect & (PAGE_NOACCESS | PAGE_GUARD) != 0 {
            return false;
        }
    }
    true
}

fn peek_u64(at: u64) -> Option<u64> {
    can_read(at, 8).then(|| unsafe { (at as *const u64).read_unaligned() })
}

fn peek_i32(at: u64) -> Option<i32> {
    can_read(at, 4).then(|| unsafe { (at as *const i32).read_unaligned() })
}

/// A NUL-terminated name in memory, if every byte up to the NUL is
/// printable and readable; at most `most` bytes of it.
fn peek_name(at: u64, out: &mut Text, most: usize) -> bool {
    use core::fmt::Write;
    for i in 0..most as u64 {
        if !can_read(at + i, 1) {
            return false;
        }
        let b = unsafe { ((at + i) as *const u8).read() };
        if b == 0 {
            return i > 0;
        }
        if !(0x20..0x7F).contains(&b) {
            return false;
        }
        let _ = out.write_char(b as char);
    }
    true
}

/// The thrown C++ type's decorated name, `.?AVname@scope@@`, as
/// `scope::name`; anything else as it is.
fn undecorated(name: &[u8], out: &mut Text) {
    use core::fmt::Write;
    let plain = (name.starts_with(b".?AV") || name.starts_with(b".?AU")) && name.ends_with(b"@@");
    if !plain {
        let _ = out.write_str(core::str::from_utf8(name).unwrap_or("?"));
        return;
    }
    let inner = &name[4..name.len() - 2];
    let mut first = true;
    for part in inner.rsplit(|&b| b == b'@') {
        if !first {
            let _ = out.write_str("::");
        }
        let _ = out.write_str(core::str::from_utf8(part).unwrap_or("?"));
        first = false;
    }
}

/// What a C++ exception (0xE06D7363) threw: the first entry of its
/// ThrowInfo's catchable-type array, which is the type as thrown. On
/// x64 the record's four parameters are the magic number, the thrown
/// object, the ThrowInfo and the image base its offsets are from. For
/// IL2CPP's wrapper the managed exception inside it is named too, with
/// its message - which is what the C++ type alone hides.
fn describe_cxx(record: *const u8, out: &mut Text) {
    use core::fmt::Write;
    let param = |i: usize| unsafe { (record.add(REC_PARAMS + 8 * i) as *const u64).read_unaligned() };
    let count = unsafe { (record.add(REC_COUNT) as *const u32).read_unaligned() };
    if count < 4 {
        return;
    }
    let (object, throw_info, mut base) = (param(1), param(2), param(3));
    if base == 0 {
        base = unsafe { call(SYS_MODULE, throw_info, 0, 0) };
    }
    if base == 0 || throw_info == 0 {
        return;
    }
    let at = |rva: i32| base.wrapping_add(rva as i64 as u64);
    let Some(types) = peek_i32(throw_info + 12).map(at) else { return };
    if peek_i32(types).unwrap_or(0) < 1 {
        return;
    }
    let Some(first) = peek_i32(types + 4).map(at) else { return };
    let Some(descriptor) = peek_i32(first + 4).map(at) else { return };
    let mut raw = Text { buf: [0; 300], n: 0 };
    if !peek_name(descriptor + 16, &mut raw, 120) {
        return;
    }
    let name = &raw.buf[..raw.n];
    let _ = out.write_str(", thrown as ");
    undecorated(name, out);
    if name != b".?AUIl2CppExceptionWrapper@@" && name != b".?AVIl2CppExceptionWrapper@@" {
        return;
    }
    // Il2CppExceptionWrapper { Il2CppException* ex }; the exception's
    // class at its start, the class's name and namespace at 16 and 24;
    // the message, a string, at 24 into the exception.
    let Some(exception) = peek_u64(object) else { return };
    let Some(class) = peek_u64(exception) else { return };
    let (Some(name), Some(space)) = (peek_u64(class + 16), peek_u64(class + 24)) else { return };
    let _ = out.write_str(": ");
    let mut managed = Text { buf: [0; 300], n: 0 };
    if peek_name(space, &mut managed, 100) {
        let _ = managed.write_char('.');
    }
    if !peek_name(name, &mut managed, 100) {
        return;
    }
    let _ = out.write_str(core::str::from_utf8(&managed.buf[..managed.n]).unwrap_or("?"));
    if put_managed_string(peek_u64(exception + 24).unwrap_or(0), " \"", out) {
        return;
    }
    // No message of its own. Some exceptions make theirs from a field
    // only when asked - FileNotFoundException from the file's name - and
    // keep that field after Exception's own, which end at 0x90
    // (`Il2CppException`, IL2CPP's object-internals.h). The first
    // System.String among the next six words is that field:
    // IOException's path, then FileNotFoundException's file name. Only
    // something that really is a System.String - its class's name and
    // namespace say so - is printed, so a word past a smaller exception's
    // end is not taken for one.
    let file = managed.buf[..managed.n].ends_with(b"FileNotFoundException");
    for offset in (0x90..0xC0).step_by(8) {
        let field = peek_u64(exception + offset).unwrap_or(0);
        let label = if file { " file \"" } else { " (a string in its fields) \"" };
        if put_managed_string(field, label, out) {
            return;
        }
    }
}

/// Whether `object` is a System.String: its class's name and namespace,
/// at 16 and 24 into the class, say so.
fn is_managed_string(object: u64) -> bool {
    if object == 0 {
        return false;
    }
    let Some(class) = peek_u64(object) else { return false };
    let (Some(name), Some(space)) = (peek_u64(class + 16), peek_u64(class + 24)) else { return false };
    let mut a = Text { buf: [0; 300], n: 0 };
    let mut b = Text { buf: [0; 300], n: 0 };
    peek_name(name, &mut a, 16) && peek_name(space, &mut b, 16)
        && &a.buf[..a.n] == b"String" && &b.buf[..b.n] == b"System"
}

/// Writes `opening`, the first hundred characters of a managed string and
/// a closing quote, if `string` is one with something in it.
/// System.String: its length at 16, its UTF-16 at 20.
fn put_managed_string(string: u64, opening: &str, out: &mut Text) -> bool {
    use core::fmt::Write;
    if !is_managed_string(string) {
        return false;
    }
    let Some(length) = peek_i32(string + 16) else { return false };
    if length <= 0 || !can_read(string + 20, length as u64 * 2) {
        return false;
    }
    let _ = out.write_str(opening);
    for i in 0..(length as u64).min(100) {
        let u = unsafe { ((string + 20 + 2 * i) as *const u16).read_unaligned() };
        let _ = out.write_char(char::from_u32(u as u32).filter(|c| !c.is_control()).unwrap_or('?'));
    }
    if length > 100 {
        let _ = out.write_str("...");
    }
    let _ = out.write_char('"');
    true
}

/// Logs an exception on its way to the program's handlers, as a debugger
/// on Windows would show it: the first `FIRST_CHANCES_LOGGED` of a
/// process with a short call stack, then a running count. Most are
/// caught - many on purpose - and that is the point: an exception that
/// is caught and turned into a failure somewhere else (a type
/// initializer, say) otherwise leaves no trace of where it began.
///
/// Leaves the last error as it found it: the program's handlers may
/// read it.
unsafe fn first_chance(record: *const u8, context: *const u8) {
    use core::fmt::Write;
    let k = FIRST_CHANCES.fetch_add(1, Ordering::Relaxed) + 1;
    let mut line = Text { buf: [0; 300], n: 0 };
    if k > FIRST_CHANCES_LOGGED {
        if k.is_power_of_two() {
            let _ = write!(line, "{} first-chance exceptions so far", k);
            unsafe { call(SYS_HANDLER, 3, line.buf.as_ptr() as u64, 0) };
        }
        return;
    }
    let error = GetLastError();
    let (code, address) = unsafe {
        (
            (record.add(REC_CODE) as *const u32).read_unaligned(),
            (record.add(REC_ADDRESS) as *const u64).read_unaligned(),
        )
    };
    let _ = write!(line, "first-chance exception {} of {}: {:#010x} at {:#x}", k, FIRST_CHANCES_LOGGED, code, address);
    const CXX: u32 = 0xE06D_7363;
    const ACCESS_VIOLATION: u32 = 0xC000_0005;
    if code == CXX {
        describe_cxx(record, &mut line);
    } else if code == ACCESS_VIOLATION {
        let count = unsafe { (record.add(REC_COUNT) as *const u32).read_unaligned() };
        if count >= 2 {
            let p = |i: usize| unsafe { (record.add(REC_PARAMS + 8 * i) as *const u64).read_unaligned() };
            let how = match p(0) { 0 => "reading", 1 => "writing", 8 => "executing", _ => "touching" };
            let _ = write!(line, ", {} {:#x}", how, p(1));
        }
    }
    if k == FIRST_CHANCES_LOGGED {
        let _ = line.write_str(" - later ones are counted, not logged");
    }
    unsafe { call(SYS_HANDLER, 3, line.buf.as_ptr() as u64, context as u64) };
    set_error(error);
}

/// Where the kernel sends a program that has faulted.
///
/// Walks the program's own frames looking for something that wants the
/// exception. This is the first chance and the only one: a handler that
/// says "continue searching" all the way out means nobody wanted it, and
/// then the program's own last-word filter gets a look before it ends.
///
/// Called with the two structures the kernel built on the program's
/// stack, in the registers this convention puts the first two arguments
/// in. Never returns: either a handler takes it, or the program ends.
///
/// An exception raised inside a handler arrives here too, and its walk
/// runs into this library's frames on the way out; it carries on past
/// them from where the exception that handler was handling was raised
/// (see `InFlight`).
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn muninn_dispatch(record: *mut u8, context: *mut u8) -> ! {
    unsafe {
        // Said in the log first, as a debugger would be told before any
        // handler runs.
        first_chance(record, context);
        // The vectored handlers first, as on Windows: before any frame.
        if vectored(record, context) {
            call(SYS_HANDLER, 1, 0, 0);
            RtlRestoreContext(context, core::ptr::null_mut())
        }
        // A copy to walk with, so the original still describes where the
        // fault happened - a handler that decides to continue execution
        // needs that, and the walk destroys it.
        let mut me = InFlight::new(Trip::Dispatch, context);
        core::ptr::copy_nonoverlapping(context as *const u8, me.walk.here.as_mut_ptr(), CONTEXT_SIZE);
        in_flight_push(&mut me);
        let walk = &raw mut me.walk;
        // The frame of the outermost handler this exception was raised
        // inside, while the walk is still below it: every handler below
        // there is told so with EXCEPTION_NESTED_CALL, as Windows does.
        let mut nested = 0u64;

        for _ in 0..WALK_LIMIT {
            match walk_step(walk) {
                Stepped::End => break,
                Stepped::Crossing(trip) => {
                    // A handler raised this, or started an unwind that
                    // did, or a catch block did. Either way the frames
                    // physically next are the ones its caller came in
                    // from.
                    if (*trip).kind == Trip::Dispatch {
                        nested = nested.max((*trip).dispatch.establisher_frame);
                    }
                    core::ptr::copy_nonoverlapping((*trip).entry, (*walk).here.as_mut_ptr(), CONTEXT_SIZE);
                    continue;
                }
                Stepped::Frame => {}
            }
            let found = &(*walk).found;
            // Only a handler its function said is for the search.
            if found.handler != 0 && found.handler_kind & UNW_FLAG_EHANDLER != 0 {
                me.dispatch = DispatcherContext {
                    control_pc: (*walk).control,
                    image_base: found.image_base,
                    function_entry: found.function_entry,
                    establisher_frame: found.establisher_frame,
                    target_ip: 0,
                    // The caller's context, as the real dispatcher has
                    // it: GCC's handler reads its stack pointer as the
                    // frame's canonical frame address.
                    context: (*walk).next.as_mut_ptr(),
                    language_handler: found.handler,
                    handler_data: found.handler_data,
                    history_table: 0,
                    scope_index: 0,
                    fill: 0,
                };
                let flags = (record.add(REC_FLAGS) as *const u32).read_unaligned();
                if nested != 0 {
                    (record.add(REC_FLAGS) as *mut u32).write_unaligned(flags | EXCEPTION_NESTED_CALL);
                }
                let handler: Handler = core::mem::transmute(found.handler);
                let answer = handler(record, found.establisher_frame, context, &mut me.dispatch);
                (record.add(REC_FLAGS) as *mut u32).write_unaligned(flags & !EXCEPTION_NESTED_CALL);
                if nested != 0 && nested == me.dispatch.establisher_frame {
                    nested = 0;
                }
                match answer {
                    CONTINUE_EXECUTION => {
                        in_flight_pop(&mut me);
                        if flags & EXCEPTION_NONCONTINUABLE != 0 {
                            // There is no instruction to go back to. The
                            // documented answer is a new exception that
                            // carries the old one.
                            raise_about(STATUS_NONCONTINUABLE_EXCEPTION, record, context)
                        }
                        // Back to exactly where it faulted. The
                        // instruction runs again, which is only
                        // sensible if the filter changed something - and
                        // it is the filter's business whether it did.
                        call(SYS_HANDLER, 1, 0, 0);
                        RtlRestoreContext(context, core::ptr::null_mut())
                    }
                    CONTINUE_SEARCH | NESTED_EXCEPTION => {}
                    _ => {
                        in_flight_pop(&mut me);
                        raise_about(STATUS_INVALID_DISPOSITION, record, context)
                    }
                }
            }
            core::ptr::copy_nonoverlapping((*walk).next.as_ptr(), (*walk).here.as_mut_ptr(), CONTEXT_SIZE);
        }
        in_flight_pop(&mut me);

        let filter = UNHANDLED.load(Ordering::Relaxed);
        if filter != 0 {
            let mut pointers = ExceptionPointers { record, context };
            let f: Filter = core::mem::transmute(filter);
            f(&mut pointers, 0);
        }
        // The second chance: the kernel reports what nobody wanted,
        // with the call stack of where it happened. Before this the
        // program simply ended with the exception code and the most
        // useful line of the report was never printed.
        let code = (record.add(REC_CODE) as *const u32).read_unaligned();
        call(SYS_HANDLER, 2, record as u64, context as u64);
        call(SYS_HANDLER, 1, 0, 0);
        ExitProcess(code)
    }
}

/// A new exception about an old one, raised by the dispatcher from where
/// the old one was: what Windows does when a handler gives an answer that
/// cannot be honoured. The old record is the new one's `ExceptionRecord`.
unsafe fn raise_about(code: u32, old: *mut u8, context: *mut u8) -> ! {
    unsafe {
        let mut record = [0u8; 152];
        let r = record.as_mut_ptr();
        (r.add(REC_CODE) as *mut u32).write_unaligned(code);
        (r.add(REC_FLAGS) as *mut u32).write_unaligned(EXCEPTION_NONCONTINUABLE);
        (r.add(REC_NESTED) as *mut u64).write_unaligned(old as u64);
        let address = (old.add(REC_ADDRESS) as *const u64).read_unaligned();
        (r.add(REC_ADDRESS) as *mut u64).write_unaligned(address);
        muninn_dispatch(r, context)
    }
}

/// What the naked half of `RaiseException` hands the Rust half.
///
/// The registers as the caller had them, which matter more than they
/// look: an unwind restores callee-saved registers frame by frame, and
/// anything a frame did not save keeps the value it started with. Start
/// with zeroes and a variable the compiler kept in `rbx` quietly reverts
/// when the exception is caught - which it did, and the only sign was a
/// total that came out at two when all four parts reported success.
#[repr(C)]
struct Saved {
    /// rax, rcx, rdx, rbx, rsp, rbp, rsi, rdi, r8..r15 - the
    /// processor's own numbering, which the unwind codes also use.
    reg: [u64; 16],
    rip: u64,
    /// An `fxsave` image of the caller's x87 and SSE state, sixteen-byte
    /// aligned, or null.
    fx: *const u8,
}

/// Raises one deliberately, which is what a program does to signal
/// something its own code decided was wrong.
///
/// Naked, because what matters is the *caller's* position and registers,
/// and a Rust function cannot name either. `RtlCaptureContext` describes
/// whoever calls it, so calling it from inside here would describe a
/// point in the shim - and the shim has no function table, so the walk
/// would find nothing and the exception would be reported as unhandled
/// however many `__try` blocks were waiting for it.
#[unsafe(no_mangle)]
#[unsafe(naked)]
pub unsafe extern "win64" fn RaiseException(
    _code: u32, _flags: u32, _count: u32, _arguments: *const u64,
) {
    core::arch::naked_asm!(
        "push rbp",
        "mov rbp, rsp",
        // Shadow space, the fifth argument, room for the saved registers
        // above both, and an `fxsave` image above those.
        "sub rsp, 0x2c0",
        "and rsp, -16",
        "fxsave [rsp + 0xc0]",
        "lea r10, [rsp + 0x30]",
        "mov [r10 + 0x00], rax",
        "mov [r10 + 0x08], rcx",
        "mov [r10 + 0x10], rdx",
        "mov [r10 + 0x18], rbx",
        // The caller's stack pointer: what it will be once this returns.
        "lea rax, [rbp + 16]",
        "mov [r10 + 0x20], rax",
        // And the caller's frame pointer, which this function's own
        // prologue pushed.
        "mov rax, [rbp]",
        "mov [r10 + 0x28], rax",
        "mov [r10 + 0x30], rsi",
        "mov [r10 + 0x38], rdi",
        "mov [r10 + 0x40], r8",
        "mov [r10 + 0x48], r9",
        "mov [r10 + 0x50], r10",
        "mov [r10 + 0x58], r11",
        "mov [r10 + 0x60], r12",
        "mov [r10 + 0x68], r13",
        "mov [r10 + 0x70], r14",
        "mov [r10 + 0x78], r15",
        // Where the caller was: the return address this function will
        // not be using.
        "mov rax, [rbp + 8]",
        "mov [r10 + 0x80], rax",
        "lea rax, [rsp + 0xc0]",
        "mov [r10 + 0x88], rax",
        "mov [rsp + 0x20], r10",
        "call {body}",
        "mov rsp, rbp",
        "pop rbp",
        "ret",
        body = sym raise_body,
    )
}

/// The part of `RaiseException` that can be written in Rust, given where
/// the caller was and what it held.
unsafe extern "win64" fn raise_body(
    code: u32,
    flags: u32,
    count: u32,
    arguments: *const u64,
    saved: *const Saved,
) {
    unsafe {
        let mut context = [0u8; CONTEXT_SIZE];
        let at = context.as_mut_ptr();
        context_from(saved, at);

        let mut record = [0u8; 152];
        (record.as_mut_ptr() as *mut u32).write_unaligned(code);
        (record.as_mut_ptr().add(REC_FLAGS) as *mut u32).write_unaligned(flags);
        (record.as_mut_ptr().add(REC_ADDRESS) as *mut u64).write_unaligned((*saved).rip);
        let n = (count as usize).min(15);
        (record.as_mut_ptr().add(24) as *mut u32).write_unaligned(n as u32);
        if !arguments.is_null() {
            for i in 0..n {
                (record.as_mut_ptr().add(32 + i * 8) as *mut u64)
                    .write_unaligned(arguments.add(i).read_unaligned());
            }
        }
        // The same path a fault takes, which is the point: a raised
        // exception and a faulting instruction are the same thing to
        // everything above here.
        muninn_dispatch(record.as_mut_ptr(), at)
    }
}

/// Which function-table entry covers an address.
///
/// Hands back a pointer into the image, which is what the call promises
/// and what a program that walks its own stack goes on to read. Null
/// when there is none, which for an address in an image means a leaf.
///
/// An address in this library is answered too, as Windows answers for
/// its own system libraries: with one entry that covers the whole of it
/// and a placeholder unwind description, and `RtlVirtualUnwind` knows
/// what to do with it (`step_through_shim`). Before, a walk that met
/// this library - Unity's crash handler, walking from inside the filter
/// the dispatcher called - was told there was no entry and gave up there.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn RtlLookupFunctionEntry(
    pc: u64, base: *mut u64, _history: *mut c_void,
) -> *mut c_void {
    unsafe {
        if in_this_library(pc) {
            let (start, entry) = shim_entry();
            if !base.is_null() {
                *base = start;
            }
            return entry as *mut c_void;
        }
        let mut out = Unwound::empty();
        if call(SYS_UNWIND, 0, &mut out as *mut Unwound as u64, pc) == REFUSED {
            if !base.is_null() {
                *base = 0;
            }
            return core::ptr::null_mut();
        }
        if !base.is_null() {
            *base = out.image_base;
        }
        out.establisher_frame as *mut c_void
    }
}

/// The function entry that stands for the whole of this library, and the
/// library's start, which its offsets are from: a RUNTIME_FUNCTION and a
/// version-1 UNWIND_INFO with no codes, filled in the first time.
fn shim_entry() -> (u64, u64) {
    static ENTRY: [AtomicU32; 4] = [AtomicU32::new(0), AtomicU32::new(0), AtomicU32::new(0), AtomicU32::new(0)];
    let start = &raw const __shim_table as u64;
    let end = &raw const __shim_end as u64;
    let entry = ENTRY.as_ptr() as u64;
    if ENTRY[1].load(Ordering::Relaxed) == 0 {
        // The unwind information: version 1, no flags, no prologue, no
        // codes, no frame register.
        ENTRY[3].store(1, Ordering::Relaxed);
        ENTRY[0].store(0, Ordering::Relaxed);
        ENTRY[2].store((entry + 12 - start) as u32, Ordering::Relaxed);
        ENTRY[1].store((end - start) as u32, Ordering::Release);
    }
    (start, entry)
}

/// Takes one of this library's frames off a context, for a walk from
/// outside - `RtlVirtualUnwind` and `RtlCaptureStackBackTrace` - which
/// the kernel cannot do: the library has no function table.
///
/// Three ways, the first that applies:
///
/// - The frames belong to a trip in that is still on this thread's stack
///   (`InFlight`): the walk goes on from where the program was when it
///   came in - the exception's context for a dispatch, the caller's for
///   an unwind, the target frame for a catch block. That is where a walk
///   through the same frames on Windows arrives.
/// - Otherwise the first word up the stack that returns into a function
///   of an image, just after a call: very likely the caller, though the
///   callee-saved registers the skipped frames held are not recovered.
/// - Otherwise nothing above returns anywhere, which is the bottom of a
///   thread - `muninn_start` - and the walk is ended the way Windows'
///   outermost frame ends it, with an instruction pointer of zero.
///
/// False only if the context could not be read.
pub(crate) unsafe fn step_through_shim(context: *mut u8) -> bool {
    unsafe {
        let rsp = (context.add(CTX_RSP) as *const u64).read_unaligned();
        let teb = loader::teb();
        let stack_base = (teb.add(8) as *const u64).read_unaligned();
        let stack_limit = (teb.add(16) as *const u64).read_unaligned();
        // The notes are this thread's; a context from another thread's
        // stack must not be matched against them.
        if rsp >= stack_limit && rsp < stack_base {
            let trip = in_flight_at(rsp);
            if !trip.is_null() {
                core::ptr::copy_nonoverlapping((*trip).entry, context, CONTEXT_SIZE);
                return true;
            }
        }
        const SCAN_WORDS: u64 = 512;
        for i in 0..SCAN_WORDS {
            let at = rsp + i * 8;
            if stack_base != 0 && at + 8 > stack_base {
                break;
            }
            let word = (at as *const u64).read_unaligned();
            if word < 0x1_0000 || in_this_library(word) {
                continue;
            }
            let mut out = Unwound::empty();
            if call(SYS_UNWIND, 0, &mut out as *mut Unwound as u64, word) == REFUSED {
                continue;
            }
            if !follows_a_call(word) {
                continue;
            }
            (context.add(CTX_RIP) as *mut u64).write_unaligned(word);
            (context.add(CTX_RSP) as *mut u64).write_unaligned(at + 8);
            return true;
        }
        (context.add(CTX_RIP) as *mut u64).write_unaligned(0);
        (context.add(CTX_RSP) as *mut u64).write_unaligned(rsp + 8);
        true
    }
}

/// Whether the bytes just before a return address decode as a call that
/// would return there: `E8` and a displacement, or `FF /2` decoded far
/// enough to know its length. The address is in an image the kernel
/// found a function for, so the bytes before it are that image's code.
unsafe fn follows_a_call(at: u64) -> bool {
    unsafe {
        let byte = |back: u64| ((at - back) as *const u8).read();
        if byte(5) == 0xE8 {
            return true;
        }
        for back in 2..=8u64 {
            if byte(back) != 0xFF {
                continue;
            }
            let modrm = byte(back - 1);
            if (modrm >> 3) & 7 != 2 {
                continue;
            }
            let (mode, rm) = (modrm >> 6, modrm & 7);
            let sib = mode != 3 && rm == 4;
            let mut length = 2 + sib as u64;
            length += match mode {
                0 if rm == 5 => 4,
                0 if sib => {
                    if byte(back - 2) & 7 == 5 { 4 } else { 0 }
                }
                1 => 1,
                2 => 4,
                _ => 0,
            };
            if length == back {
                return true;
            }
        }
        false
    }
}

/// Takes one frame off a context, the way the documented call does.
///
/// The frame is the one at `pc`, which is written into the context
/// first: the call works from the address it is given, not from what the
/// context held. The handler comes back only if the function has one of
/// the kind asked for - `UNW_FLAG_EHANDLER` or `UNW_FLAG_UHANDLER`, never
/// for `UNW_FLAG_NHANDLER` - and the address is in its body, as the
/// dispatcher asks for one in its search and the unwinder in its unwind.
/// The context pointers, when asked for, are filled for the registers
/// this frame restored. The context is always updated: the one flag that
/// would ask otherwise is not one the documented call has.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn RtlVirtualUnwind(
    kind: u32,
    _base: u64,
    pc: u64,
    _entry: *mut c_void,
    context: *mut u8,
    handler_data: *mut *mut c_void,
    establisher: *mut u64,
    context_pointers: *mut c_void,
) -> *mut c_void {
    unsafe {
        if context.is_null() {
            return core::ptr::null_mut();
        }
        if pc != 0 {
            (context.add(CTX_RIP) as *mut u64).write_unaligned(pc);
        }
        let rsp = (context.add(CTX_RSP) as *const u64).read_unaligned();
        if in_this_library(pc) {
            step_through_shim(context);
            if !establisher.is_null() {
                *establisher = rsp;
            }
            if !handler_data.is_null() {
                *handler_data = core::ptr::null_mut();
            }
            return core::ptr::null_mut();
        }
        let mut out = Unwound::empty();
        out.pointers = context_pointers as u64;
        if call(SYS_UNWIND, context as u64, &mut out as *mut Unwound as u64, 0) == REFUSED {
            return core::ptr::null_mut();
        }
        if !establisher.is_null() {
            *establisher = out.establisher_frame;
        }
        if out.handler_kind & kind as u64 == 0 {
            if !handler_data.is_null() {
                *handler_data = core::ptr::null_mut();
            }
            return core::ptr::null_mut();
        }
        if !handler_data.is_null() {
            *handler_data = out.handler_data as *mut c_void;
        }
        out.handler as *mut c_void
    }
}

// ---- C++ exceptions --------------------------------------------------
//
// A `throw` is not a different mechanism from a fault: it goes through
// the same dispatcher, the same frame walk and the same unwind. What is
// different is the handler the compiler names - `__CxxFrameHandler3`
// instead of `__C_specific_handler` - and the tables it reads, which are
// the compiler's own and describe `try` blocks, catch types, and the
// destructors of everything constructed between the two.
//
// The layouts below are not from a specification. They were read out of
// what this machine's compiler actually emitted for a `throw` and a
// `catch`, because that is the only description that is certainly right.
//
// Two things settled the hard part, both from the generated code:
//
//     dtor$0:   lea rcx, [rdx + 0x50]   ; rdx is the parent's frame
//               jmp WithDtor::~WithDtor
//
//     catch$3:  mov rbp, rdx            ; rdx is the parent's frame
//               mov rcx, [rbp + 0x38]   ; the object, at dispCatchObj
//               ...
//               lea rax, $LN11          ; rax is where to continue
//               ret
//
// So a funclet takes the parent's frame pointer in rdx, and a catch
// funclet hands back the address to carry on at. Nothing else is passed
// and nothing else is expected.
//
// What is not here: `__CxxFrameHandler4`, the compressed format a recent
// compiler emits by default. It holds the same information in a
// variable-length encoding and is a separate piece of work; until it is
// done, a C++ binary has to be built with `/d2FH4-` to be catchable
// here. Also absent: rethrow, exception specifications, and virtual base
// adjustment in a catch by value.

const CXX_EXCEPTION: u32 = 0xE06D_7363;
const EH_MAGIC: u64 = 0x1993_0520;

/// `catch (...)`, which takes anything.
const HT_IS_STD_DOT_DOT: u32 = 0x40;
/// `catch (T&)`: the slot holds a pointer rather than a copy.
const HT_IS_REFERENCE: u32 = 0x08;

/// Reads a 32-bit field out of a structure in the image.
unsafe fn field(at: u64, index: usize) -> u32 {
    unsafe { ((at + index as u64 * 4) as *const u32).read_unaligned() }
}

/// Which state the program was in at an address.
///
/// The map is sorted, and the state is the one belonging to the last
/// entry at or before the address. Before the first entry a function is
/// in no state at all, which is what -1 means and is not the same as
/// state zero.
unsafe fn state_at(base: u64, func_info: u64, control: u64) -> i32 {
    unsafe {
        let count = field(func_info, 5) as usize;
        let map = field(func_info, 6);
        if count == 0 || map == 0 {
            return -1;
        }
        let map = base + map as u64;
        let rva = control.wrapping_sub(base) as u32;
        let mut state = -1i32;
        for i in 0..count {
            let entry = map + i as u64 * 8;
            let ip = unsafe { (entry as *const u32).read_unaligned() };
            if ip > rva {
                break;
            }
            state = unsafe { ((entry + 4) as *const i32).read_unaligned() };
        }
        state
    }
}

/// Runs the destructors a frame owes, from one state down to another.
///
/// The unwind map is a chain: each state names the one to go to next and
/// the funclet to run on the way. Walking it is how the objects
/// constructed inside a `try` are destroyed when something is thrown
/// past them.
unsafe fn local_unwind(base: u64, func_info: u64, frame: u64, from: i32, to: i32) {
    unsafe {
        let map = field(func_info, 2);
        let max = field(func_info, 1) as i32;
        if map == 0 {
            return;
        }
        let map = base + map as u64;
        let mut state = from;
        // Bounded, because a map that loops would otherwise run
        // destructors forever - and a corrupt table is exactly the case
        // where that matters.
        for _ in 0..256 {
            if state <= to || state < 0 || state >= max {
                break;
            }
            let entry = map + state as u64 * 8;
            let next = (entry as *const i32).read_unaligned();
            let action = ((entry + 4) as *const u32).read_unaligned();
            if action != 0 {
                // The parent's frame in rdx, which is the whole calling
                // convention of a funclet.
                let f: extern "win64" fn(u64, u64) = core::mem::transmute(base + action as u64);
                f(0, frame);
            }
            state = next;
        }
    }
}

/// Whether a thrown object can be caught as a given type.
///
/// By the mangled name, compared as written. Two types are the same type
/// to the compiler exactly when it emitted the same name for them, and
/// nothing here can do better - there is no type graph to consult, only
/// the strings the compiler left behind.
///
/// Returns which catchable type matched, because the catch needs its
/// size and its copy constructor.
///
/// Two image bases, and they are not always the same one. The name the
/// `catch` asks for is an offset into the image the *catch* is in; the
/// list of what the exception can be caught as is an offset into the
/// image it was *thrown* from. Those differ as soon as a library throws
/// something a program catches - which is not an exotic case, it is what
/// `std::out_of_range` is: thrown by the C++ runtime, caught by the
/// program. This took both from the thrower until something was about to
/// be thrown from somewhere else, at which point the program's offset
/// would have been read against the wrong image and compared a mangled
/// name against whatever happened to be there.
unsafe fn catchable_for(
    catch_base: u64,
    throw_base: u64,
    throw_info: u64,
    want_type: u32,
) -> Option<u64> {
    let base = throw_base;
    unsafe {
        if want_type == 0 {
            return None;
        }
        let array = field(throw_info, 3);
        if array == 0 {
            return None;
        }
        let array = base + array as u64;
        let count = (array as *const u32).read_unaligned() as usize;
        if count > 64 {
            return None;
        }
        let wanted = catch_base + want_type as u64 + 16;
        for i in 0..count {
            let catchable = base
                + ((array + 4 + i as u64 * 4) as *const u32).read_unaligned() as u64;
            let descriptor = field(catchable, 1);
            if descriptor == 0 {
                continue;
            }
            let name = base + descriptor as u64 + 16;
            let mut k = 0usize;
            loop {
                let a = (wanted + k as u64) as *const u8;
                let b = (name + k as u64) as *const u8;
                let (a, b) = (a.read_volatile(), b.read_volatile());
                if a != b {
                    break;
                }
                if a == 0 {
                    return Some(catchable);
                }
                k += 1;
                if k > 512 {
                    break;
                }
            }
        }
        None
    }
}

/// Puts the thrown object where the catch block will look for it.
///
/// A reference catch gets a pointer to the object as thrown - which is
/// on the stack of the frame that threw it, and stays readable because
/// nothing has overwritten it yet. That is what the Microsoft runtime
/// does too, and it is the reason a reference to a caught exception must
/// not outlive the catch block.
///
/// A catch by value gets a copy: through the copy constructor the
/// compiler named, if there is one, and byte for byte if there is not.
unsafe fn build_catch_object(
    base: u64,
    record: *mut u8,
    frame: u64,
    adjectives: u32,
    slot_offset: u32,
    catchable: Option<u64>,
) {
    unsafe {
        if slot_offset == 0 {
            // `catch (...)` with nothing named, or a catch that does not
            // look at what it caught.
            return;
        }
        let slot = frame + slot_offset as u64;
        let object = (record.add(32 + 8) as *const u64).read_unaligned();

        if adjectives & HT_IS_REFERENCE != 0 || catchable.is_none() {
            (slot as *mut u64).write_unaligned(object);
            return;
        }
        let catchable = catchable.unwrap();
        let copy = field(catchable, 6);
        let size = field(catchable, 5) as usize;
        if copy != 0 {
            // A copy constructor, called as it would be: the destination
            // first, the source second.
            let f: extern "win64" fn(u64, u64) = core::mem::transmute(base + copy as u64);
            f(slot, object);
            return;
        }
        // Trivially copyable, so the bytes are the whole of it.
        let mut i = 0usize;
        while i < size && i < 4096 {
            ((slot + i as u64) as *mut u8)
                .write_volatile(((object + i as u64) as *const u8).read_volatile());
            i += 1;
        }
    }
}

/// Which image an address is in, for a library that has to describe its
/// own tables.
///
/// The C++ runtime's share of this project lives in the `msvcrt` stand-in
/// and throws `std::out_of_range` and its relatives. The tables that say
/// what those can be caught as are offsets into the image holding them,
/// which is that library - so it has to know where it was loaded, and
/// a library cannot be sure its `DllMain` ran. Asking about the address
/// of one of its own functions always works.
#[unsafe(no_mangle)]
pub extern "win64" fn muninn_module(at: u64) -> u64 {
    unsafe { call(SYS_MODULE, at, 0, 0) }
}

/// What a frame is handling, so that `throw;` knows what to throw again.
///
/// Pushed before a catch block runs and popped when it returns, which is
/// exactly the lifetime C++ gives to "the exception currently being
/// handled". Keyed by thread, because two threads can be inside catch
/// blocks at the same moment and each must rethrow its own - which is
/// why `GetCurrentThreadId` had to stop answering 1 for everybody.
#[derive(Clone, Copy)]
struct Handling {
    used: bool,
    thread: u32,
    /// The frame whose catch is running.
    frame: u64,
    /// The state to resume the search at in that frame: just outside the
    /// `try` whose `catch` this is.
    resume: i32,
    record: [u8; 152],
    context: [u8; CONTEXT_SIZE],
}

impl Handling {
    const EMPTY: Handling = Handling {
        used: false,
        thread: 0,
        frame: 0,
        resume: -1,
        record: [0; 152],
        context: [0; CONTEXT_SIZE],
    };
}

/// Eight across all threads, which is deeper than any plausible nest of
/// catch blocks. Full means a rethrow says so rather than guessing.
const HANDLING_MAX: usize = 8;
static mut HANDLING: [Handling; HANDLING_MAX] = [Handling::EMPTY; HANDLING_MAX];
static HANDLING_BUSY: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);

fn handling_lock() {
    while HANDLING_BUSY
        .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
        .is_err()
    {
        core::hint::spin_loop();
    }
}

fn handling_unlock() {
    HANDLING_BUSY.store(false, Ordering::Release);
}

unsafe fn handling_slot(i: usize) -> *mut Handling {
    unsafe { (&raw mut HANDLING).cast::<Handling>().add(i) }
}

/// Remembers what this catch block is handling. Returns which slot, to
/// give back when the block returns.
unsafe fn handling_push(record: *mut u8, context: *mut u8, frame: u64, resume: i32) -> usize {
    unsafe {
        let me = GetCurrentThreadId();
        handling_lock();
        let mut free = HANDLING_MAX;
        for i in 0..HANDLING_MAX {
            let e = handling_slot(i);
            // A catch block in a frame deeper than this one cannot
            // return any more: this handler is further out, so that
            // frame has been unwound and nothing will ever pop its
            // entry. It is popped here instead. Equal frames are left
            // alone - that is a nested `try` in the same function, and
            // its exception is genuinely still being handled.
            if (*e).used && (*e).thread == me && (*e).frame < frame {
                (*e).used = false;
            }
            if !(*e).used && free == HANDLING_MAX {
                free = i;
            }
        }
        if free == HANDLING_MAX {
            handling_unlock();
            return HANDLING_MAX;
        }
        let e = handling_slot(free);
        (*e).used = true;
        (*e).thread = me;
        (*e).frame = frame;
        (*e).resume = resume;
        core::ptr::copy_nonoverlapping(record as *const u8, (*e).record.as_mut_ptr(), 152);
        core::ptr::copy_nonoverlapping(context as *const u8, (*e).context.as_mut_ptr(), CONTEXT_SIZE);
        handling_unlock();
        free
    }
}

unsafe fn handling_pop(which: usize) {
    if which >= HANDLING_MAX {
        return;
    }
    unsafe {
        handling_lock();
        (*handling_slot(which)).used = false;
        handling_unlock();
    }
}

/// Takes the innermost thing this thread is handling, for a `throw;`.
///
/// Innermost is the deepest frame, and among catch blocks in one frame
/// the one whose `try` starts latest - a nested `try` has the higher
/// state, so the larger resume state is the inner one.
unsafe fn handling_take(into: *mut Handling) -> bool {
    unsafe {
        let me = GetCurrentThreadId();
        handling_lock();
        let mut best = HANDLING_MAX;
        for i in 0..HANDLING_MAX {
            let e = handling_slot(i);
            if !(*e).used || (*e).thread != me {
                continue;
            }
            if best == HANDLING_MAX {
                best = i;
                continue;
            }
            let b = handling_slot(best);
            if (*e).frame < (*b).frame
                || ((*e).frame == (*b).frame && (*e).resume > (*b).resume)
            {
                best = i;
            }
        }
        if best == HANDLING_MAX {
            handling_unlock();
            return false;
        }
        core::ptr::copy_nonoverlapping(handling_slot(best) as *const Handling, into, 1);
        (*handling_slot(best)).used = false;
        handling_unlock();
        true
    }
}

/// Where a rethrow says to resume searching.
///
/// A `throw;` is the same exception again and must not be offered back
/// to the `try` whose `catch` is running - that one has already taken it
/// once, and offering it again is an infinite loop, not a bug that
/// announces itself. The record carries the frame it was caught in and
/// the state just outside that `try`; a handler for that frame uses it
/// instead of asking where the program was. Microsoft's runtime passes
/// the same thing around under the name `HandlerSearchState`.
unsafe fn resume_state(record: *mut u8, frame: u64) -> Option<i32> {
    unsafe {
        if (record.add(24) as *const u32).read_unaligned() < 6 {
            return None;
        }
        if (record.add(32 + 32) as *const u64).read_unaligned() != frame {
            return None;
        }
        let stored = (record.add(32 + 40) as *const u64).read_unaligned();
        Some(stored as i64 as i32 - 1)
    }
}

/// `throw;` - the same exception again, from where it was caught.
///
/// Not a new throw and cannot be one: the object belongs to a frame that
/// has already been unwound, and the search has to carry on from where
/// it stopped rather than start again from here. So the saved record and
/// the saved position of the catching frame are handed back to the
/// dispatcher, marked with the state to resume at.
unsafe fn rethrow() -> ! {
    unsafe {
        let mut held = Handling::EMPTY;
        if !handling_take(&raw mut held) {
            // `throw;` with nothing being handled. The language says
            // terminate, and there is nothing better available - making
            // up something to throw would be worse than stopping.
            call(SYS_HANDLER, 1, 0, 0);
            ExitProcess(CXX_EXCEPTION);
            loop {
                core::hint::spin_loop();
            }
        }
        let r = held.record.as_mut_ptr();
        (r.add(24) as *mut u32).write_unaligned(6);
        (r.add(32 + 32) as *mut u64).write_unaligned(held.frame);
        (r.add(32 + 40) as *mut u64).write_unaligned((held.resume + 1) as i64 as u64);
        muninn_dispatch(r, held.context.as_mut_ptr())
    }
}

/// The handler the Microsoft compiler names for a function with a `try`
/// block in it.
///
/// Two passes, and which one this is comes from a flag in the record. On
/// the unwind pass it runs the destructors this frame owes and says
/// nothing. On the search pass it looks for a `catch` that will take
/// what was thrown, and if it finds one it does not come back: the
/// frames below are taken down, the catch block runs, and control goes
/// wherever the catch block says.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn __CxxFrameHandler3(
    record: *mut u8,
    frame: u64,
    context: *mut u8,
    dispatch: *mut DispatcherContext,
) -> i32 {
    unsafe {
        if record.is_null() || dispatch.is_null() {
            return CONTINUE_SEARCH;
        }
        let base = (*dispatch).image_base;
        // The handler data is one word: where the compiler's own
        // description of this function lives.
        let func_info_rva = ((*dispatch).handler_data as *const u32).read_unaligned();
        if func_info_rva == 0 {
            return CONTINUE_SEARCH;
        }
        let func_info = base + func_info_rva as u64;
        let magic = field(func_info, 0) as u64;
        if !(0x1993_0520..=0x1993_0522).contains(&magic) {
            // A format this does not read. `__CxxFrameHandler4`'s
            // compressed tables land here, and declining is the only
            // honest answer - guessing at the layout would run a
            // destructor list that is not one.
            return CONTINUE_SEARCH;
        }

        let flags = (record.add(REC_FLAGS) as *const u32).read_unaligned();
        let state = match resume_state(record, frame) {
            Some(resumed) => resumed,
            None => state_at(base, func_info, (*dispatch).control_pc),
        };

        if flags & EXCEPTION_UNWINDING != 0 {
            // Everything this frame owes, on the way past.
            local_unwind(base, func_info, frame, state, -1);
            return CONTINUE_SEARCH;
        }

        let code = (record.add(REC_CODE) as *const u32).read_unaligned();
        if code != CXX_EXCEPTION {
            // A fault, not a throw. A `catch (...)` in a function
            // compiled the usual way does not take one of those - that
            // needs `/EHa`, and a handler that caught it anyway would be
            // catching things the program believes cannot happen.
            return CONTINUE_SEARCH;
        }
        let parameters = (record.add(24) as *const u32).read_unaligned();
        if parameters < 3 || (record.add(32) as *const u64).read_unaligned() != EH_MAGIC {
            return CONTINUE_SEARCH;
        }
        let throw_info = (record.add(32 + 16) as *const u64).read_unaligned();
        // On x64 the tables a throw points at are image-relative, and
        // the image they are relative to travels in the record - a
        // library may throw something a program catches.
        let throw_base = if parameters >= 4 {
            (record.add(32 + 24) as *const u64).read_unaligned()
        } else {
            base
        };
        if throw_info == 0 {
            return CONTINUE_SEARCH;
        }

        let try_count = field(func_info, 3) as usize;
        let try_map = field(func_info, 4);
        if try_count == 0 || try_map == 0 || try_count > 256 {
            return CONTINUE_SEARCH;
        }
        let try_map = base + try_map as u64;

        for i in 0..try_count {
            let entry = try_map + i as u64 * 20;
            let low = (entry as *const i32).read_unaligned();
            let high = ((entry + 4) as *const i32).read_unaligned();
            if state < low || state > high {
                continue;
            }
            let catches = field(entry, 3) as usize;
            let handlers = field(entry, 4);
            if handlers == 0 || catches > 64 {
                continue;
            }
            let handlers = base + handlers as u64;
            for k in 0..catches {
                let handler = handlers + k as u64 * 20;
                let adjectives = field(handler, 0);
                let want_type = field(handler, 1);
                let catchable = if adjectives & HT_IS_STD_DOT_DOT != 0 || want_type == 0 {
                    None
                } else {
                    match catchable_for(base, throw_base, throw_info, want_type) {
                        Some(c) => Some(c),
                        None => continue,
                    }
                };

                // Found one. From here nothing comes back.
                //
                // The object is copied first, because the frames below -
                // including the one that threw, where the object lives -
                // are about to be taken down.
                build_catch_object(throw_base, record, frame,
                                   field(handler, 0), field(handler, 2), catchable);

                let mut here = [0u8; CONTEXT_SIZE];
                let walked = here.as_mut_ptr();
                core::ptr::copy_nonoverlapping(context as *const u8, walked, CONTEXT_SIZE);
                let mut unwinding = [0u8; 152];
                core::ptr::copy_nonoverlapping(record as *const u8, unwinding.as_mut_ptr(), 152);
                let at = unwinding.as_mut_ptr();
                (at.add(REC_FLAGS) as *mut u32).write_unaligned(flags | EXCEPTION_UNWINDING);
                run_cleanups_to(walked, frame, 0, at);

                // Then what this frame owes down to the start of the
                // `try`, which is every object constructed inside it.
                local_unwind(base, func_info, frame, state, low - 1);

                // And the catch block, which runs here rather than after
                // the transfer - it has to, because it is the thing that
                // says where to carry on.
                // What this catch is handling, for a `throw;` inside
                // it. Popped when the block returns; a block that does
                // not return has its entry reclaimed by whoever handles
                // further out.
                let held = handling_push(record, walked, frame, low - 1);
                let body: extern "win64" fn(u64, u64) -> u64 =
                    core::mem::transmute(base + field(handler, 3) as u64);
                let carry_on = body(0, frame);
                handling_pop(held);

                call(SYS_HANDLER, 1, 0, 0);
                (walked.add(CTX_RIP) as *mut u64).write_unaligned(carry_on);
                (walked.add(CTX_RSP) as *mut u64).write_unaligned(frame);
                RtlRestoreContext(walked, core::ptr::null_mut())
            }
        }
        CONTINUE_SEARCH
    }
}

// ---------------------------------------------------------------------
// The compressed tables: `__CxxFrameHandler4`
//
// The same information as FH3 and almost none of the same bytes. A
// recent compiler emits this by default, so a C++ binary built by anyone
// else arrives in this format and the fixed-layout reader above cannot
// touch it.
//
// Three things make it compressed. Integers are the .NET variable-length
// encoding, one to five bytes depending on magnitude. Fields that are
// usually absent - a catch with no object, a state with no destructor -
// are described by a header bit and then simply left out. And a state no
// longer names the state to unwind to by number: it carries the distance
// *backwards in bytes* to that state's own entry, so the chain is walked
// rather than indexed.
//
// None of this was guessed. The compiler ships `ehdata4_export.h`, which
// is Microsoft's own description of the layout, and the decoding below
// was checked field by field against what `cl` emitted for a function
// written to have one of everything: the destructor entry's object
// offset came out as 72 and the listing says `between$3 = 72`, the
// catch object's as 32 against `s$1 = 32`, `const Small &` as adjectives
// 9 - const and reference - and the continuation address as the exact
// offset of the instruction after the inner catch.
// ---------------------------------------------------------------------

/// One integer out of a compressed table, advancing past it.
///
/// The low bits of the first byte say how many bytes the whole thing is,
/// and the value is what is left once those marker bits are shifted off.
/// Read forwards and byte at a time: Microsoft's own reader works
/// backwards from a four-byte load, which is faster and can read off the
/// end of the section - their comment says as much.
unsafe fn comp(at: &mut u64) -> u32 {
    unsafe {
        let b = |n: u64| (((*at) + n) as *const u8).read_unaligned() as u32;
        let first = b(0);
        if first & 0x01 == 0 {
            *at += 1;
            return first >> 1;
        }
        if first & 0x03 == 1 {
            let v = first | (b(1) << 8);
            *at += 2;
            return v >> 2;
        }
        if first & 0x07 == 3 {
            let v = first | (b(1) << 8) | (b(2) << 16);
            *at += 3;
            return v >> 3;
        }
        if first & 0x0F == 7 {
            let v = first | (b(1) << 8) | (b(2) << 16) | (b(3) << 24);
            *at += 4;
            return v >> 4;
        }
        let v = b(1) | (b(2) << 8) | (b(3) << 16) | (b(4) << 24);
        *at += 5;
        v
    }
}

/// A plain four-byte image-relative offset, which these tables still use
/// where the value is an address rather than a count.
unsafe fn raw32(at: &mut u64) -> u32 {
    unsafe {
        let v = (*at as *const u32).read_unaligned();
        *at += 4;
        v
    }
}

/// What the compiler left about a function with a `try` in it.
struct FuncInfo4 {
    is_catch: bool,
    is_separated: bool,
    unwind_map: u32,
    try_map: u32,
    ip2state: u32,
}

/// Reads the header, which decides which of the rest is even there.
unsafe fn func_info4(at: u64) -> FuncInfo4 {
    unsafe {
        let mut p = at;
        let header = (p as *const u8).read_unaligned();
        p += 1;
        // Flags left by basic-block transformations. Nothing here needs
        // them, but they are in the way of everything after them.
        if header & 0x04 != 0 {
            comp(&mut p);
        }
        let unwind_map = if header & 0x08 != 0 { raw32(&mut p) } else { 0 };
        let try_map = if header & 0x10 != 0 { raw32(&mut p) } else { 0 };
        let ip2state = raw32(&mut p);
        FuncInfo4 {
            is_catch: header & 0x01 != 0,
            is_separated: header & 0x02 != 0,
            unwind_map,
            try_map,
            ip2state,
        }
    }
}

/// One state's entry in the unwind map.
struct Unwind4 {
    /// How far back in the table the state to go to next is, in bytes.
    back: u32,
    /// 0 nothing, 1 destructor on an object in the frame, 2 destructor
    /// on what a slot in the frame points at, 3 a funclet that knows
    /// where its object is.
    kind: u32,
    action: u32,
    object: u32,
    /// How long this entry is, for walking forwards.
    size: u64,
}

unsafe fn unwind4_at(at: u64) -> Unwind4 {
    unsafe {
        let mut p = at;
        let packed = comp(&mut p);
        let kind = packed & 0b11;
        let back = packed >> 2;
        let (mut action, mut object) = (0u32, 0u32);
        if kind == 1 || kind == 2 {
            action = raw32(&mut p);
            object = comp(&mut p);
        } else if kind == 3 {
            action = raw32(&mut p);
        }
        Unwind4 { back, kind, action, object, size: p - at }
    }
}

/// Where a state's entry begins, counted in bytes from the first one.
///
/// States are still numbered - the try map names them by number - but
/// the table they live in is variable-length, so the number has to be
/// turned into a position by walking. -1 is not a state and sits one
/// byte before the first, which is where the chain ends.
unsafe fn unwind4_offset(start: u64, count: u32, state: i32) -> Option<i64> {
    unsafe {
        if state < 0 {
            return Some(-1);
        }
        if state as u32 >= count {
            return None;
        }
        let mut off = 0i64;
        for _ in 0..state {
            off += unwind4_at(start + off as u64).size as i64;
        }
        Some(off)
    }
}

/// Runs what a frame owes between two states.
///
/// Walks the chain backwards by the byte distance each entry carries,
/// which is how this format says "and then that one". The three kinds of
/// action are three different calls: a destructor on an object at a
/// known place in the frame, a destructor on whatever a slot in the
/// frame points at, and a funclet that takes the frame and works the
/// rest out itself.
unsafe fn unwind4_run(base: u64, start: u64, count: u32, frame: u64, from: i32, to: i32) {
    unsafe {
        let (Some(mut off), Some(stop)) = (
            unwind4_offset(start, count, from),
            unwind4_offset(start, count, to),
        ) else {
            return;
        };
        // Bounded: a table that pointed at itself would otherwise run
        // destructors forever, and a bad table is exactly when that
        // matters.
        for _ in 0..512 {
            if off <= stop || off < 0 {
                break;
            }
            let e = unwind4_at(start + off as u64);
            if e.action != 0 {
                let target = base + e.action as u64;
                match e.kind {
                    1 => {
                        let f: extern "win64" fn(u64) = core::mem::transmute(target);
                        f(frame + e.object as u64);
                    }
                    2 => {
                        let object =
                            ((frame + e.object as u64) as *const u64).read_unaligned();
                        if object != 0 {
                            let f: extern "win64" fn(u64) = core::mem::transmute(target);
                            f(object);
                        }
                    }
                    _ => {
                        // The parent's frame in rdx, which is the whole
                        // calling convention of a funclet.
                        let f: extern "win64" fn(u64, u64) = core::mem::transmute(target);
                        f(0, frame);
                    }
                }
            }
            if e.back == 0 {
                break;
            }
            off -= e.back as i64;
        }
    }
}

/// Which state a function was in at an address.
///
/// Addresses in this map are function-relative and each is written as
/// the distance from the one before, so reading it means adding them up.
/// The state is stored one higher than it is, so that -1 - which means
/// no state at all and is not state zero - does not need a sign.
unsafe fn state4_at(base: u64, map_rva: u32, func_start_rva: u32, control: u64) -> i32 {
    unsafe {
        if map_rva == 0 {
            return -1;
        }
        let mut p = base + map_rva as u64;
        let count = comp(&mut p);
        if count > 0x1_0000 {
            return -1;
        }
        let want = control.wrapping_sub(base) as u32;
        let (mut ip, mut state) = (0u32, -1i32);
        for _ in 0..count {
            ip = ip.wrapping_add(comp(&mut p));
            let here = comp(&mut p) as i32 - 1;
            if func_start_rva.wrapping_add(ip) > want {
                break;
            }
            state = here;
        }
        state
    }
}

/// Finds the piece of a split function that an address belongs to.
///
/// Optimisation can scatter one function across the image, in which case
/// the map is a map of maps: each piece says where it starts and where
/// its own address-to-state table is. Supported rather than refused,
/// because the alternative is reading a table of pieces as though it
/// were a table of addresses - which decodes to something, and that
/// something would be wrong.
unsafe fn separated4(base: u64, map_rva: u32, control: u64) -> (u32, u32) {
    unsafe {
        let mut p = base + map_rva as u64;
        let count = comp(&mut p);
        let want = control.wrapping_sub(base) as u32;
        let (mut best_start, mut best_map) = (0u32, 0u32);
        for _ in 0..count.min(0x1_0000) {
            let start = raw32(&mut p);
            let map = raw32(&mut p);
            if start <= want && start >= best_start {
                best_start = start;
                best_map = map;
            }
        }
        (best_start, best_map)
    }
}

/// The handler a recent Microsoft compiler names, reading the compressed
/// tables instead of the fixed ones.
///
/// The shape of what it does is the same as FH3 - two passes, destructors
/// on the way past, a catch that does not come back - and every
/// difference is in getting at the description. One difference is not
/// only in the reading: a catch funclet here may return a small number
/// rather than an address, and that number is an index into continuation
/// addresses the compiler put in the table. Values below two are indices
/// and anything else is an address, which is how the same funclet can
/// serve both formats.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn __CxxFrameHandler4(
    record: *mut u8,
    frame: u64,
    context: *mut u8,
    dispatch: *mut DispatcherContext,
) -> i32 {
    unsafe {
        if record.is_null() || dispatch.is_null() {
            return CONTINUE_SEARCH;
        }
        let base = (*dispatch).image_base;
        let func_info_rva = ((*dispatch).handler_data as *const u32).read_unaligned();
        if func_info_rva == 0 {
            return CONTINUE_SEARCH;
        }
        let info = func_info4(base + func_info_rva as u64);
        if info.is_catch {
            // A funclet's own tables, reached only if one throws. Its
            // states belong to its parent and running them from here
            // would unwind the wrong frame.
            return CONTINUE_SEARCH;
        }

        // Where this function starts, which is what its map's addresses
        // and its continuation addresses are relative to.
        let mut func_start = if (*dispatch).function_entry != 0 {
            ((*dispatch).function_entry as *const u32).read_unaligned()
        } else {
            0
        };
        let mut ip2state = info.ip2state;
        if info.is_separated {
            let (start, map) = separated4(base, info.ip2state, (*dispatch).control_pc);
            if map == 0 {
                return CONTINUE_SEARCH;
            }
            func_start = start;
            ip2state = map;
        }

        let state = match resume_state(record, frame) {
            Some(resumed) => resumed,
            None => state4_at(base, ip2state, func_start, (*dispatch).control_pc),
        };
        let uw_start_rva = info.unwind_map;
        let (uw_start, uw_count) = if uw_start_rva != 0 {
            let mut p = base + uw_start_rva as u64;
            let n = comp(&mut p);
            (p, n)
        } else {
            (0, 0)
        };

        let flags = (record.add(REC_FLAGS) as *const u32).read_unaligned();
        if flags & EXCEPTION_UNWINDING != 0 {
            if uw_start != 0 {
                unwind4_run(base, uw_start, uw_count, frame, state, -1);
            }
            return CONTINUE_SEARCH;
        }

        let code = (record.add(REC_CODE) as *const u32).read_unaligned();
        if code != CXX_EXCEPTION {
            return CONTINUE_SEARCH;
        }
        let parameters = (record.add(24) as *const u32).read_unaligned();
        if parameters < 3 || (record.add(32) as *const u64).read_unaligned() != EH_MAGIC {
            return CONTINUE_SEARCH;
        }
        let throw_info = (record.add(32 + 16) as *const u64).read_unaligned();
        let throw_base = if parameters >= 4 {
            (record.add(32 + 24) as *const u64).read_unaligned()
        } else {
            base
        };
        if throw_info == 0 || info.try_map == 0 {
            return CONTINUE_SEARCH;
        }

        let mut tries = base + info.try_map as u64;
        let try_count = comp(&mut tries);
        if try_count > 4096 {
            return CONTINUE_SEARCH;
        }
        for _ in 0..try_count {
            let low = comp(&mut tries) as i32;
            let high = comp(&mut tries) as i32;
            let _catch_high = comp(&mut tries);
            let handlers_rva = raw32(&mut tries);
            if state < low || state > high || handlers_rva == 0 {
                continue;
            }

            let mut handlers = base + handlers_rva as u64;
            let catches = comp(&mut handlers);
            for _ in 0..catches.min(4096) {
                let header = (handlers as *const u8).read_unaligned();
                handlers += 1;
                let adjectives = if header & 0x01 != 0 { comp(&mut handlers) } else { 0 };
                let disp_type = if header & 0x02 != 0 { raw32(&mut handlers) } else { 0 };
                let slot = if header & 0x04 != 0 { comp(&mut handlers) } else { 0 };
                let body_rva = raw32(&mut handlers);
                let cont_is_rva = header & 0x08 != 0;
                let cont_count = ((header >> 4) & 0x03) as u32;
                let mut cont = [0u32; 2];
                for c in cont.iter_mut().take(cont_count.min(2) as usize) {
                    *c = if cont_is_rva {
                        raw32(&mut handlers)
                    } else {
                        comp(&mut handlers)
                    };
                }

                let catchable = if adjectives & HT_IS_STD_DOT_DOT != 0 || disp_type == 0 {
                    None
                } else {
                    match catchable_for(base, throw_base, throw_info, disp_type) {
                        Some(c) => Some(c),
                        // Reading the rest of this entry had to happen
                        // before deciding, because there is no way to
                        // skip a variable-length entry without reading
                        // it. Hence the continue here rather than above.
                        None => continue,
                    }
                };

                build_catch_object(throw_base, record, frame, adjectives, slot, catchable);

                let mut here = [0u8; CONTEXT_SIZE];
                let walked = here.as_mut_ptr();
                core::ptr::copy_nonoverlapping(context as *const u8, walked, CONTEXT_SIZE);
                let mut unwinding = [0u8; 152];
                core::ptr::copy_nonoverlapping(record as *const u8, unwinding.as_mut_ptr(), 152);
                let at = unwinding.as_mut_ptr();
                (at.add(REC_FLAGS) as *mut u32).write_unaligned(flags | EXCEPTION_UNWINDING);
                run_cleanups_to(walked, frame, 0, at);

                if uw_start != 0 {
                    unwind4_run(base, uw_start, uw_count, frame, state, low - 1);
                }

                let held = handling_push(record, walked, frame, low - 1);
                let body: extern "win64" fn(u64, u64) -> u64 =
                    core::mem::transmute(base + body_rva as u64);
                let returned = body(0, frame);
                handling_pop(held);

                // Below two it is an index into what the table carries;
                // anything else is the address itself, which is what a
                // funclet with nothing in the table returns.
                let carry_on = if returned < 2 && (returned as u32) < cont_count {
                    let c = cont[returned as usize];
                    if cont_is_rva {
                        base + c as u64
                    } else {
                        base + func_start as u64 + c as u64
                    }
                } else {
                    returned
                };

                call(SYS_HANDLER, 1, 0, 0);
                (walked.add(CTX_RIP) as *mut u64).write_unaligned(carry_on);
                (walked.add(CTX_RSP) as *mut u64).write_unaligned(frame);
                RtlRestoreContext(walked, core::ptr::null_mut())
            }
        }
        CONTINUE_SEARCH
    }
}

/// What `throw` compiles to.
///
/// Builds the record the handler above reads and sends it the same way a
/// fault goes. The four parameters are a convention the compiler and the
/// runtime share: a magic number so a handler knows the shape, the
/// object, its type tables, and the image those tables are relative to.
/// Naked for the same reason `RaiseException` is, and it is not enough
/// to call that one: it would describe *this* function as the thrower,
/// which is in the shim, where there is no function table - so the walk
/// would stop at the first frame and report that nothing caught it. The
/// first attempt did exactly that, and said the throw came from
/// `the program + 0x40a41a`, which is not in the program at all.
#[unsafe(no_mangle)]
#[unsafe(naked)]
pub unsafe extern "win64" fn _CxxThrowException(_object: u64, _throw_info: u64) -> ! {
    core::arch::naked_asm!(
        "push rbp",
        "mov rbp, rsp",
        "sub rsp, 0x2c0",
        "and rsp, -16",
        "fxsave [rsp + 0xc0]",
        "lea r10, [rsp + 0x30]",
        "mov [r10 + 0x00], rax",
        "mov [r10 + 0x08], rcx",
        "mov [r10 + 0x10], rdx",
        "mov [r10 + 0x18], rbx",
        "lea rax, [rbp + 16]",
        "mov [r10 + 0x20], rax",
        "mov rax, [rbp]",
        "mov [r10 + 0x28], rax",
        "mov [r10 + 0x30], rsi",
        "mov [r10 + 0x38], rdi",
        "mov [r10 + 0x40], r8",
        "mov [r10 + 0x48], r9",
        "mov [r10 + 0x50], r10",
        "mov [r10 + 0x58], r11",
        "mov [r10 + 0x60], r12",
        "mov [r10 + 0x68], r13",
        "mov [r10 + 0x70], r14",
        "mov [r10 + 0x78], r15",
        "mov rax, [rbp + 8]",
        "mov [r10 + 0x80], rax",
        "lea rax, [rsp + 0xc0]",
        "mov [r10 + 0x88], rax",
        "mov r8, r10",
        "call {body}",
        "ud2",
        body = sym throw_body,
    )
}

/// The part of a throw that can be written in Rust.
///
/// The four parameters are a convention the compiler and the runtime
/// share: a magic number so a handler knows the shape, the object, its
/// type tables, and the image those tables are relative to.
unsafe extern "win64" fn throw_body(object: u64, throw_info: u64, saved: *const Saved) -> ! {
    unsafe {
        // `throw;` compiles to this call with nothing to throw, which
        // means the one already in flight.
        if throw_info == 0 {
            rethrow()
        }
        let mut context = [0u8; CONTEXT_SIZE];
        let at = context.as_mut_ptr();
        context_from(saved, at);

        let mut record = [0u8; 152];
        let r = record.as_mut_ptr();
        (r as *mut u32).write_unaligned(CXX_EXCEPTION);
        // Non-continuable: there is no instruction to go back to.
        (r.add(REC_FLAGS) as *mut u32).write_unaligned(1);
        (r.add(REC_ADDRESS) as *mut u64).write_unaligned((*saved).rip);
        (r.add(24) as *mut u32).write_unaligned(4);
        (r.add(32) as *mut u64).write_unaligned(EH_MAGIC);
        (r.add(40) as *mut u64).write_unaligned(object);
        (r.add(48) as *mut u64).write_unaligned(throw_info);
        // The image the type tables are offsets into, asked rather than
        // assumed. It is the program's whenever the program throws, and
        // it is not when a library does - which is what
        // `std::out_of_range` is, thrown by the C++ runtime and caught
        // in the program.
        let tables_in = match call(SYS_MODULE, throw_info, 0, 0) {
            0 => IMAGE_BASE.load(Ordering::Relaxed) as u64,
            found => found,
        };
        (r.add(56) as *mut u64).write_unaligned(tables_in);

        muninn_dispatch(r, at)
    }
}
