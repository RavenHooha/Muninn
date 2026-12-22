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
use sync::*;

const SYS_EXIT: u64 = 0;
const SYS_WRITE: u64 = 1;
const SYS_ALLOC: u64 = 3;
const SYS_UPTIME: u64 = 4;
const SYS_CLOCK_HZ: u64 = 55;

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
const SYS_JOINED: u64 = 11;
const SYS_LEAVE: u64 = 12;
const SYS_RUN: u64 = 13;
const SYS_STAT: u64 = 14;
const SYS_REMOVE: u64 = 15;
const SYS_MKDIR: u64 = 16;
const SYS_RENAME: u64 = 17;
const SYS_APPEND: u64 = 18;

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

/// A pipe: two handles, one to read and one to write.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CreatePipe(
    read_end: *mut Handle, write_end: *mut Handle,
    _security: *mut c_void, _size: u32,
) -> i32 {
    unsafe {
        if read_end.is_null() || write_end.is_null() {
            set_error(ERROR_INVALID_PARAMETER);
            return 0;
        }
        let both = call(SYS_PIPE, 0, 0, 0);
        if both == REFUSED {
            set_error(ERROR_NOT_ENOUGH_MEMORY);
            return 0;
        }
        *read_end = (both & 0xFFFF_FFFF) as usize as Handle;
        *write_end = (both >> 32) as usize as Handle;
        set_error(ERROR_SUCCESS);
    }
    1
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
        unsafe { call(SYS_WRITE, buffer as u64, to_write as u64, 0) }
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
    _file: Handle,
    _event: Handle,
    _apc: *mut c_void,
    _apc_context: *mut c_void,
    status_block: *mut u64,
    buffer: *const u8,
    length: u32,
    _offset: *mut u64,
    _key: *mut u32,
) -> i32 {
    let n = unsafe { call(SYS_WRITE, buffer as u64, length as u64, 0) };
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
    if status == 0 { ERROR_SUCCESS } else { ERROR_NOT_SUPPORTED }
}

// ---- text conversion -------------------------------------------------

#[unsafe(no_mangle)]
pub extern "win64" fn MultiByteToWideChar(
    _code_page: u32,
    _flags: u32,
    narrow: *const u8,
    narrow_len: i32,
    wide: *mut u16,
    wide_len: i32,
) -> i32 {
    let n = if narrow_len < 0 {
        let mut i = 0usize;
        while unsafe { *narrow.add(i) } != 0 {
            i += 1;
        }
        i + 1
    } else {
        narrow_len as usize
    };
    if wide_len == 0 || wide.is_null() {
        return n as i32;
    }
    let room = (wide_len as usize).min(n);
    for i in 0..room {
        let c = unsafe { *narrow.add(i) };
        unsafe { *wide.add(i) = if c < 0x80 { c as u16 } else { b'?' as u16 } };
    }
    room as i32
}

#[unsafe(no_mangle)]
pub extern "win64" fn WideCharToMultiByte(
    _code_page: u32,
    _flags: u32,
    wide: *const u16,
    wide_len: i32,
    narrow: *mut u8,
    narrow_len: i32,
    _default: *const u8,
    used_default: *mut i32,
) -> i32 {
    let n = if wide_len < 0 {
        let mut i = 0usize;
        while unsafe { *wide.add(i) } != 0 {
            i += 1;
        }
        i + 1
    } else {
        wide_len as usize
    };
    if !used_default.is_null() {
        unsafe { *used_default = 0 };
    }
    if narrow_len == 0 || narrow.is_null() {
        return n as i32;
    }
    let room = (narrow_len as usize).min(n);
    for i in 0..room {
        let c = unsafe { *wide.add(i) };
        unsafe { *narrow.add(i) = if c < 0x80 { c as u8 } else { b'?' } };
    }
    room as i32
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

// ---- the heap --------------------------------------------------------

const HEAP: u64 = 0x48_4541_5000;
const HEAP_ZERO_MEMORY: u32 = 0x08;

#[unsafe(no_mangle)]
pub extern "win64" fn GetProcessHeap() -> Handle {
    HEAP as Handle
}

#[unsafe(no_mangle)]
pub extern "win64" fn HeapAlloc(_heap: Handle, flags: u32, bytes: usize) -> *mut c_void {
    let p = heap_alloc(bytes);
    if p.is_null() {
        set_error(ERROR_NOT_ENOUGH_MEMORY);
        return core::ptr::null_mut();
    }
    if flags & HEAP_ZERO_MEMORY != 0 {
        unsafe { core::ptr::write_bytes(p, 0, bytes) };
    }
    p as *mut c_void
}

/// Allocate, copy, abandon the old block.
///
/// Without a `free` underneath, growing a block costs the old one. A
/// program that grows a buffer repeatedly will run out sooner than it
/// should, which is a real limit and better than returning null and
/// breaking it now.
#[unsafe(no_mangle)]
pub extern "win64" fn HeapReAlloc(
    heap: Handle,
    flags: u32,
    mem: *mut c_void,
    bytes: usize,
) -> *mut c_void {
    if mem.is_null() {
        return HeapAlloc(heap, flags, bytes);
    }
    let fresh = HeapAlloc(heap, flags, bytes);
    if fresh.is_null() {
        return fresh;
    }
    // Bounded by the smaller of the two, which is now knowable: every
    // block carries its size in front of it. Copying the *new* size out
    // of the old block reads past the end of it whenever the block is
    // growing, which is the usual reason to call this at all - it
    // happened to be harmless while the heap never reused anything and
    // would not be now.
    let old = heap_size(mem as *const u8).unwrap_or(bytes);
    unsafe {
        core::ptr::copy_nonoverlapping(mem as *const u8, fresh as *mut u8, old.min(bytes));
    }
    // And the old block goes back, which is the whole point of there
    // being a free.
    heap_free(mem as *mut u8);
    fresh
}

/// Returns a block to the heap.
#[unsafe(no_mangle)]
pub extern "win64" fn HeapFree(_heap: Handle, _flags: u32, mem: *mut c_void) -> i32 {
    // Actually returns it now. This used to do nothing and report
    // success, which is a lie a program cannot detect and which turns
    // any loop that allocates into one that runs out.
    if heap_free(mem as *mut u8) {
        1
    } else {
        set_error(ERROR_INVALID_PARAMETER);
        0
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn free(mem: *mut c_void) {
    heap_free(mem as *mut u8);
}

/// Pages, from the system rather than from the heap.
///
/// This used to be `HeapAlloc`, which worked for a program that only
/// wanted memory and was wrong in three ways for one that meant this
/// call: an address could not be asked for, the size was bounded by the
/// heap, and `VirtualFree` had nothing to free.
///
/// Reserving and committing are both honoured and are different. A
/// reservation takes a range of addresses and no memory; committing is
/// what puts pages there. A program that reserves a large range and
/// commits a little of it - which is how a growable structure is built
/// on Windows - gets what it asked for rather than either the whole
/// thing at once or a fault on first touch.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn VirtualAlloc(
    at: *mut c_void,
    bytes: usize,
    kind: u32,
    _protect: u32,
) -> *mut c_void {
    unsafe {
        const MEM_COMMIT: u32 = 0x1000;
        const MEM_RESERVE: u32 = 0x2000;
        if bytes == 0 || kind & (MEM_COMMIT | MEM_RESERVE) == 0 {
            set_error(ERROR_INVALID_PARAMETER);
            return core::ptr::null_mut();
        }
        let got = call(SYS_MAP, at as u64, bytes as u64,
                       (kind & MEM_COMMIT != 0) as u64);
        if got == REFUSED {
            set_error(ERROR_NOT_ENOUGH_MEMORY);
            return core::ptr::null_mut();
        }
        got as *mut c_void
    }
}

/// `VirtualFree`. The pages stay mapped.
///
/// Releasing them would need the window to track which ranges are in use
/// rather than being a bump, and a program that frees is a program that
/// stops growing - so the cost of not doing it is address space, not
/// correctness. Said here rather than hidden, and reported as success,
/// because a program told the free failed often treats that as fatal.
#[unsafe(no_mangle)]
pub extern "win64" fn VirtualFree(_at: *mut c_void, _bytes: usize, _kind: u32) -> i32 { 1 }

#[unsafe(no_mangle)]
pub extern "win64" fn _set_new_mode(_mode: i32) -> i32 {
    0
}

// ---- files -----------------------------------------------------------

const GENERIC_READ: u32 = 0x8000_0000;

#[unsafe(no_mangle)]
pub extern "win64" fn CreateFileW(
    name: *const u16,
    access: u32,
    _share: u32,
    _security: *mut c_void,
    disposition: u32,
    _flags: u32,
    _template: Handle,
) -> Handle {
    if name.is_null() {
        set_error(ERROR_INVALID_PARAMETER);
        return HANDLE_INVALID as Handle;
    }
    // Write access used to be refused outright, because there was no way
    // to write to a file. There is now, so a handle opened for writing
    // is a handle that can be written to - see `WriteFile` for what that
    // actually does and what it does not.
    let for_writing = access & GENERIC_WRITE != 0;
    let mut narrow = [0u8; 64];
    let mut n = 0usize;
    loop {
        let wide = unsafe { *name.add(n) };
        if wide == 0 || n == narrow.len() {
            break;
        }
        // Separators are allowed now that there are directories to
        // separate. They used to be refused because every name resolved
        // in one flat root and a path could only have been a mistake.
        if wide >= 0x80 {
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
    // A device is opened, not created. The write path below remembers
    // a name and lets the first write make the file, which is right for
    // a file and wrong for a thing that already exists and is not a
    // file - so this comes first.
    if device_name(&narrow, n) {
        let h = unsafe { call(SYS_OPEN, narrow.as_ptr() as u64, n as u64, 0) };
        if h == 0 || h == REFUSED {
            set_error(ERROR_FILE_NOT_FOUND);
            return HANDLE_INVALID as Handle;
        }
        set_error(ERROR_SUCCESS);
        return h as Handle;
    }

    // A handle opened for writing need not exist yet, so there is
    // nothing to open - the name is remembered and the first write
    // creates it. One opened for reading has to be there.
    if for_writing {
        // `CREATE_ALWAYS` and `TRUNCATE_EXISTING` both mean the file
        // starts empty, which is what `"w"` means to a C program and
        // what this could not do: a write handle only ever appended, so
        // writing the same file twice produced it twice. Nothing
        // reported an error - the writes succeeded and the file was
        // wrong.
        const CREATE_ALWAYS: u32 = 2;
        const TRUNCATE_EXISTING: u32 = 5;
        if disposition == CREATE_ALWAYS || disposition == TRUNCATE_EXISTING {
            let emptied = unsafe {
                call(SYS_TRUNCATE, narrow.as_ptr() as u64, n as u64, 0)
            };
            // `TRUNCATE_EXISTING` requires the file to be there and
            // `CREATE_ALWAYS` does not, but `truncate` makes one either
            // way - so the first is treated as the second. A program
            // relying on the difference to detect a missing file will
            // not see it.
            if emptied == REFUSED {
                set_error(ERROR_NOT_ENOUGH_MEMORY);
                return HANDLE_INVALID as Handle;
            }
        }
        return match remember_name(&narrow, n) {
            Some(h) => {
                set_error(ERROR_SUCCESS);
                h
            }
            None => {
                set_error(ERROR_NOT_ENOUGH_MEMORY);
                HANDLE_INVALID as Handle
            }
        };
    }
    let h = unsafe { call(SYS_OPEN, narrow.as_ptr() as u64, n as u64, 0) };
    if h == 0 {
        set_error(ERROR_FILE_NOT_FOUND);
        return HANDLE_INVALID as Handle;
    }
    set_error(ERROR_SUCCESS);
    h as Handle
}

/// Names of files open for writing, and the handles that stand for them.
///
/// A handle for reading is the kernel's own, and the kernel knows what
/// it refers to. A handle for writing is not: the filesystem can append
/// to a *name*, so the name is what has to be kept, and the handle is an
/// index into this table marked so it cannot be mistaken for a kernel
/// one.
const WRITE_HANDLE_MARK: usize = 0x7700_0000;
const MAX_WRITABLE: usize = 8;
static mut WRITABLE: [[u8; 64]; MAX_WRITABLE] = [[0; 64]; MAX_WRITABLE];

fn remember_name(name: &[u8; 64], n: usize) -> Option<Handle> {
    unsafe {
        let table = &raw mut WRITABLE as *mut [u8; 64];
        for i in 0..MAX_WRITABLE {
            let slot = table.add(i);
            // Byte at a time through the pointer, because indexing
            // through a raw pointer takes a reference to the whole array
            // and that is what the compiler objects to here.
            let bytes = slot as *mut u8;
            if bytes.read() == 0 {
                for k in 0..n {
                    bytes.add(k).write(name[k]);
                }
                bytes.add(n).write(0);
                return Some((WRITE_HANDLE_MARK | i) as Handle);
            }
        }
        None
    }
}

/// The name behind a writing handle, or `None` if this is not one.
fn name_of_handle(handle: Handle) -> Option<&'static [u8; 64]> {
    let h = handle as usize;
    if h & 0xFF00_0000 != WRITE_HANDLE_MARK {
        return None;
    }
    let i = h & 0xFF;
    if i >= MAX_WRITABLE {
        return None;
    }
    unsafe { Some(&*(&raw const WRITABLE as *const [u8; 64]).add(i)) }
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

/// A thread, or a process - which here is its first thread: the
/// kernel's handle for it, which fits in twenty-four bits, under a mark
/// of its own.
///
/// They were the kernel's handle plus one, with no mark - the same small
/// numbers the kernel uses for open files. So `CloseHandle` on a thread,
/// which every program that starts one does, fell through to closing a
/// file: whichever file had that number, in whichever program had opened
/// it. Marked, a thread is never mistaken for anything else.
///
/// Ids are not handles and stay the kernel's handle plus one, so that no
/// thread is id zero.
const THREAD_MARK: usize = 0x5400_0000;

/// The handle a program is given for a kernel thread.
fn thread_handle(which: u64) -> Handle {
    (THREAD_MARK | (which as usize & 0x00FF_FFFF)) as Handle
}

/// The kernel thread behind a thread or process handle, or `None` if it
/// is not one. The pseudo-handles for this thread and this process are
/// not: they mean "me", and the callers that accept them say so.
pub fn thread_of(handle: Handle) -> Option<u64> {
    let h = handle as usize;
    (h & 0xFF00_0000 == THREAD_MARK).then_some((h & 0x00FF_FFFF) as u64)
}

#[unsafe(no_mangle)]
pub extern "win64" fn CloseHandle(handle: Handle) -> i32 {
    let h = handle as u64;
    if h == HANDLE_STDOUT || h == HANDLE_STDERR {
        return 1;
    }
    // A thread or a process holds nothing a handle could release - the
    // kernel recycles a finished thread's slot itself - and the
    // pseudo-handles for this thread and this process are not closed on
    // Windows either.
    if thread_of(handle).is_some() || h == u64::MAX || h == u64::MAX - 1 {
        return 1;
    }
    // A handle here is a small number with a mark in its high byte
    // saying what kind of thing it refers to, because there is no handle
    // table to look one up in. A mapping closed as though it were a file
    // would close whichever file has that number.
    if (h as usize) & 0xFF00_0000 == MAPPING_MARK {
        let index = (h as usize & 0xFF) as u64;
        return if unsafe { call(SYS_UNSHARE, index, 0, 0) } == REFUSED { 0 } else { 1 };
    }
    if (h as usize) & 0xFF00_0000 == SEARCH_MARK {
        return unsafe { FindClose(handle) };
    }
    if sync::is_sync_handle(handle) {
        return sync::close(handle);
    }
    if unsafe { call(SYS_CLOSE, h, 0, 0) } == REFUSED { 0 } else { 1 }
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
        let n = call(SYS_READ, file as u64, buffer as u64, length as u64);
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
    if at == REFUSED {
        set_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    if !new_position.is_null() {
        unsafe { *new_position = at as i64 };
    }
    1
}

/// No directories and no current directory, so a path is its own full
/// path. Said plainly rather than by refusing: a program that asks for
/// this is about to open the name it gets back.
#[unsafe(no_mangle)]
pub extern "win64" fn GetFullPathNameW(
    name: *const u16,
    buffer_len: u32,
    buffer: *mut u16,
    file_part: *mut *mut u16,
) -> u32 {
    let n = wcslen(name);
    if buffer.is_null() || (buffer_len as usize) < n + 1 {
        return (n + 1) as u32;
    }
    for i in 0..=n {
        unsafe { *buffer.add(i) = *name.add(i) };
    }
    if !file_part.is_null() {
        unsafe { *file_part = buffer };
    }
    n as u32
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

/// Nothing here is writable, and saying so is the point.
#[unsafe(no_mangle)]
pub extern "win64" fn SetFileInformationByHandle(
    _file: Handle,
    _class: u32,
    _info: *mut u8,
    _length: u32,
) -> i32 {
    set_error(ERROR_NOT_SUPPORTED);
    0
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

#[unsafe(no_mangle)]
pub extern "win64" fn GetCurrentProcessId() -> u32 {
    1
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

#[unsafe(no_mangle)]
pub extern "win64" fn GetModuleHandleExW(
    _flags: u32,
    name: *const u16,
    out: *mut Handle,
) -> i32 {
    let h = unsafe { GetModuleHandleW(name) };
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
    // The root, which is the only current directory there is - see
    // GetCurrentDirectoryA.
    unsafe {
        if buffer.is_null() || size < 2 {
            return 2;
        }
        buffer.write_unaligned(b'\\' as u16);
        buffer.add(1).write_unaligned(0);
        1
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
    // FILETIME counts hundred-nanosecond intervals since 1601. There
    // is no real-time clock here, so this is time since boot offset
    // from that epoch: monotonic, and honestly wrong about the date
    // rather than dishonestly right.
    const EPOCH_1601_TO_1970: u64 = 116_444_736_000_000_000;
    let cycles = unsafe { call(SYS_UPTIME, 0, 0, 0) };
    let hundreds_of_ns = (cycles as u128 * 10_000_000 / clock_hz() as u128) as u64;
    unsafe { *out = EPOCH_1601_TO_1970 + hundreds_of_ns };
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
    _first: u32,
    _handler: *mut c_void,
) -> *mut c_void {
    core::ptr::null_mut()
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
    if start.routine != 0 {
        let f: ThreadProc = unsafe { core::mem::transmute(start.routine) };
        let _ = unsafe { f(start.parameter) };
    }
    unsafe { loader::thread_detach() };
    // The thread is finished; the program is not. `exit` would end the
    // whole process, which is the distinction this call exists for.
    unsafe { call(SYS_LEAVE, 0, 0, 0) };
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

    // The kernel starts it at `muninn_thread` with the slot, not at the
    // program's routine with its parameter, because of the argument
    // register mismatch described above.
    let which = unsafe {
        call_four(SYS_SPAWN, muninn_thread as usize as u64, slot as u64, stack, suspended)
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
pub unsafe extern "win64" fn ExitThread(_code: u32) -> ! {
    // The libraries hear about it the same way as for a thread whose
    // routine returned: ending early is still ending.
    unsafe { loader::thread_detach() };
    unsafe { call(SYS_LEAVE, 0, 0, 0) };
    loop {
        core::hint::spin_loop();
    }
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
    _inherit_handles: i32,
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
    // STARTUPINFOA puts the three handles at 56, 64 and 72, after a size,
    // six pointers-and-numbers and the window fields. The flag at offset
    // 44 says whether they mean anything; without it they are whatever
    // the caller left on its stack.
    let mut standard = [0u64; 3];
    if !startup.is_null() {
        unsafe {
            const STARTF_USESTDHANDLES: u32 = 0x0000_0100;
            let flags = (startup as *const u8).add(44) as *const u32;
            if flags.read_unaligned() & STARTF_USESTDHANDLES != 0 {
                for (i, at) in [56usize, 64, 72].into_iter().enumerate() {
                    let h = ((startup as *const u8).add(at) as *const u64).read_unaligned();
                    // Only a pipe travels. A file handle is this
                    // process's and means nothing in the child, and
                    // passing one would have the child read or write
                    // whichever of its own files had that number.
                    if (h as usize) & 0xFF00_0000 == PIPE_MARK {
                        standard[i] = h;
                    }
                }
            }
        }
    }

    let which = unsafe {
        call_five(SYS_RUN, name as u64, len as u64, line as u64,
                  standard.as_ptr() as u64, startup as u64)
    };
    if which == REFUSED {
        return 0;
    }
    if !info.is_null() {
        unsafe {
            (*info).process = thread_handle(which);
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

// ---- the heap --------------------------------------------------------
//
// A real allocator, in the program's own address space, over memory the
// kernel hands out in pages.
//
// That split is deliberate and it is how every system does it. The
// kernel's job is "give me more address space"; deciding which parts of
// it are in use is the program's, and keeping that decision in the
// program means each one pays for its own bookkeeping out of its own
// memory rather than out of a kernel table that has to be sized for the
// worst program anybody might run.
//
// What was here before was a bump: `HeapAlloc` moved a cursor forward
// and `HeapFree` did nothing at all. Every program so far has worked
// because it allocates a little and exits. Anything that loops, or
// allocates in a thread, or runs for a while, exhausts it and gets a
// null back - which a C runtime reports as an out-of-memory condition on
// a machine with four gigabytes free.

/// Sixteen bytes, carried in front of every block.
///
/// `size` is the usable size. `free` is a whole word rather than a bit
/// so that a block header is never ambiguous when read from a pointer
/// that may not be a block at all - a free call on a bad pointer is then
/// a refusal rather than a corruption.
#[repr(C)]
struct Block {
    size: usize,
    state: usize,
}

const BLOCK: usize = core::mem::size_of::<Block>();
const IN_USE: usize = 0x5553_4544; // "USED"
const FREE: usize = 0x4652_4545; // "FREE"

/// The first block, and the end of what has been asked for so far.
// The heap is a list of chunks the kernel has given, each a run of
// blocks. It was one contiguous run for as long as nothing else asked
// the kernel for pages between two growths - and then a library loaded
// at run time did, the next chunk landed past a gap, and the walk from
// the first block never reached it: every allocation after that failed
// while the heap's end kept advancing by 64 KiB a time. Each chunk is
// walked on its own now. A chunk that happens to begin exactly where
// the last one ends extends it, so the common case is still one run.
const MAX_CHUNKS: usize = 64;

#[derive(Clone, Copy)]
struct Chunk {
    base: usize,
    size: usize,
}

static mut CHUNKS: [Chunk; MAX_CHUNKS] = [Chunk { base: 0, size: 0 }; MAX_CHUNKS];
static CHUNK_COUNT: AtomicUsize = AtomicUsize::new(0);

const GROW_BY: usize = 64 * 1024;

fn align_up(n: usize) -> usize {
    (n + 15) & !15
}

fn chunks() -> &'static [Chunk] {
    let n = CHUNK_COUNT.load(Ordering::Relaxed).min(MAX_CHUNKS);
    unsafe { core::slice::from_raw_parts(&raw const CHUNKS as *const Chunk, n) }
}

/// Whether an address is a block's payload inside some chunk.
fn in_heap(at: usize) -> bool {
    chunks().iter().any(|c| at >= c.base + BLOCK && at < c.base + c.size)
}

fn grow(at_least: usize) -> bool {
    let want = align_up(at_least + BLOCK).max(GROW_BY);
    let got = unsafe { call(SYS_ALLOC, want as u64, 0, 0) };
    if got == 0 || got == REFUSED {
        return false;
    }
    let base = got as usize;
    unsafe {
        let b = base as *mut Block;
        (*b).size = want - BLOCK;
        (*b).state = FREE;
    }
    let n = CHUNK_COUNT.load(Ordering::Relaxed);
    unsafe {
        let table = &raw mut CHUNKS as *mut Chunk;
        if n > 0 {
            let last = table.add(n - 1);
            if (*last).base + (*last).size == base {
                // Contiguous: the previous chunk's last block ends
                // where this one's first begins, so one walk covers
                // both.
                (*last).size += want;
                return true;
            }
        }
        if n >= MAX_CHUNKS {
            // The pages stay mapped and unused; sixty-four separate
            // growths means something else is wrong, and this says so
            // by failing rather than by walking off the table.
            return false;
        }
        table.add(n).write(Chunk { base, size: want });
    }
    CHUNK_COUNT.store(n + 1, Ordering::Relaxed);
    true
}

unsafe fn coalesce() {
    for c in chunks() {
        let end = c.base + c.size;
        let mut at = c.base;
        while at + BLOCK <= end {
            unsafe {
                let b = at as *mut Block;
                if (*b).state != FREE {
                    at += BLOCK + (*b).size;
                    continue;
                }
                let next = at + BLOCK + (*b).size;
                if next + BLOCK > end {
                    break;
                }
                let n = next as *mut Block;
                if (*n).state == FREE {
                    (*b).size += BLOCK + (*n).size;
                    continue;
                }
                at = next;
            }
        }
    }
}

unsafe fn take(bytes: usize) -> *mut u8 {
    let want = align_up(bytes.max(1));
    for c in chunks() {
        let end = c.base + c.size;
        let mut at = c.base;
        while at + BLOCK <= end {
            unsafe {
                let b = at as *mut Block;
                let size = (*b).size;
                if (*b).state == FREE && size >= want {
                    if size >= want + BLOCK + 16 {
                        let rest = (at + BLOCK + want) as *mut Block;
                        (*rest).size = size - want - BLOCK;
                        (*rest).state = FREE;
                        (*b).size = want;
                    }
                    (*b).state = IN_USE;
                    return (at + BLOCK) as *mut u8;
                }
                at += BLOCK + size;
            }
        }
    }
    core::ptr::null_mut()
}

fn heap_alloc(bytes: usize) -> *mut u8 {
    if bytes == 0 {
        return core::ptr::null_mut();
    }
    unsafe {
        let p = take(bytes);
        if !p.is_null() {
            return p;
        }
        coalesce();
        let p = take(bytes);
        if !p.is_null() {
            return p;
        }
        if !grow(bytes) {
            refused(bytes);
            return core::ptr::null_mut();
        }
        coalesce();
        let p = take(bytes);
        if p.is_null() {
            refused(bytes);
        }
        p
    }
}

/// An allocation the heap could not make, said on the log with the
/// size and the heap's shape - because a program's answer to it is
/// usually a fatal error whose own message needs memory, and the log
/// line is then the only account of what happened.
fn refused(bytes: usize) {
    let (used, total) = heap_in_use();
    let mut a = [0u8; 20];
    let mut b = [0u8; 20];
    let mut c = [0u8; 20];
    let mut d = [0u8; 20];
    wanted_by_putty::log_line(&[
        b"heap: could not give ", digits(bytes, &mut a), b" bytes; ",
        digits(used, &mut b), b" of ", digits(total, &mut c), b" in use across ",
        digits(chunks().len(), &mut d), b" chunk(s)",
    ]);
}

/// Decimal digits of a number, in a caller's buffer.
fn digits(mut v: usize, into: &mut [u8; 20]) -> &[u8] {
    let mut k = into.len();
    loop {
        k -= 1;
        into[k] = b'0' + (v % 10) as u8;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    &into[k..]
}

fn heap_free(mem: *mut u8) -> bool {
    if mem.is_null() {
        return true;
    }
    let at = mem as usize;
    if !in_heap(at) {
        return false;
    }
    unsafe {
        let b = (at - BLOCK) as *mut Block;
        if (*b).state != IN_USE {
            return false;
        }
        (*b).state = FREE;
    }
    true
}

fn heap_size(mem: *const u8) -> Option<usize> {
    if mem.is_null() {
        return None;
    }
    let at = mem as usize;
    if !in_heap(at) {
        return None;
    }
    unsafe {
        let b = (at - BLOCK) as *const Block;
        if (*b).state != IN_USE {
            return None;
        }
        Some((*b).size)
    }
}

/// How much is in use and how much has been asked for, for reporting.
pub fn heap_in_use() -> (usize, usize) {
    let mut used = 0usize;
    let mut total = 0usize;
    for c in chunks() {
        total += c.size;
        let end = c.base + c.size;
        let mut at = c.base;
        unsafe {
            while at + BLOCK <= end {
                let b = at as *const Block;
                if (*b).state == IN_USE {
                    used += (*b).size;
                }
                at += BLOCK + (*b).size;
            }
        }
    }
    (used, total)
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

/// Only the one code page exists, and saying another is valid would
/// invite a program to switch to it.
#[unsafe(no_mangle)]
pub extern "win64" fn IsValidCodePage(cp: u32) -> i32 {
    if cp == CP_OEM { 1 } else { 0 }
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
pub unsafe extern "win64" fn GetCPInfo(_cp: u32, into: *mut CpInfo) -> i32 {
    if into.is_null() {
        return 0;
    }
    unsafe {
        (*into).max_char_size = 1;
        (*into).default_char = [b'?', 0];
        (*into).lead_byte = [0; 12];
    }
    1
}

// Critical sections are in sync.rs, with the other locks.

// ---- files, the narrow spellings -------------------------------------

/// `CreateFileA`, which is `CreateFileW` with the name widened. Programs
/// import whichever their source used and the two have to agree.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CreateFileA(
    name: *const u8,
    access: u32,
    share: u32,
    security: *mut c_void,
    disposition: u32,
    flags: u32,
    template: Handle,
) -> Handle {
    unsafe {
        let mut wide = [0u16; 260];
        let n = name_len(name).min(wide.len() - 1);
        for i in 0..n {
            wide[i] = *name.add(i) as u16;
        }
        CreateFileW(wide.as_ptr(), access, share, security, disposition, flags, template)
    }
}

/// Nothing is buffered on the way to a disk - a write goes through the
/// filesystem as it is made - so there is nothing to flush and reporting
/// failure would be wrong.
#[unsafe(no_mangle)]
pub extern "win64" fn FlushFileBuffers(_handle: Handle) -> i32 { 1 }

const FILE_TYPE_CHAR: u32 = 2;
const FILE_TYPE_DISK: u32 = 1;

/// The three standard streams are a character device and everything else
/// is a disk file. A program uses this to decide whether seeking is
/// possible, and both answers here are true.
#[unsafe(no_mangle)]
pub extern "win64" fn GetFileType(handle: Handle) -> u32 {
    let h = handle as isize;
    if (-12..=-10).contains(&h) { FILE_TYPE_CHAR } else { FILE_TYPE_DISK }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetFileSizeEx(handle: Handle, into: *mut i64) -> i32 {
    unsafe {
        if into.is_null() {
            return 0;
        }
        let low = GetFileSize(handle, core::ptr::null_mut());
        if low == u32::MAX {
            return 0;
        }
        *into = low as i64;
        1
    }
}

const INVALID_FILE_ATTRIBUTES: u32 = u32::MAX;
const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;

/// Asks the kernel what something is. A program calls this constantly -
/// to test existence, to tell a file from a directory - and answering
/// "normal file" for everything would make every `if (isdir)` wrong.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetFileAttributesA(name: *const u8) -> u32 {
    unsafe {
        match call(SYS_STAT, name as u64, name_len(name) as u64, 0) {
            REFUSED => {
                set_error(ERROR_FILE_NOT_FOUND);
                INVALID_FILE_ATTRIBUTES
            }
            1 => FILE_ATTRIBUTE_DIRECTORY,
            _ => FILE_ATTRIBUTE_NORMAL,
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn DeleteFileA(name: *const u8) -> i32 {
    unsafe {
        if call(SYS_REMOVE, name as u64, name_len(name) as u64, 0) == 0 {
            1
        } else {
            set_error(ERROR_FILE_NOT_FOUND);
            0
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CreateDirectoryA(name: *const u8, _security: *mut c_void) -> i32 {
    unsafe {
        if call(SYS_MKDIR, name as u64, name_len(name) as u64, 0) == 0 {
            1
        } else {
            set_error(ERROR_NOT_SUPPORTED);
            0
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn RemoveDirectoryA(name: *const u8) -> i32 {
    unsafe { DeleteFileA(name) }
}

// ---- things that cannot be done, said so ------------------------------
//
// Each of these is a real capability this system does not have. They
// return the documented failure, which is a different thing from
// returning zero and leaving a program to guess.

#[unsafe(no_mangle)]
pub extern "win64" fn PeekNamedPipe(
    _handle: Handle, _buffer: *mut c_void, _size: u32,
    _read: *mut u32, _available: *mut u32, _left: *mut u32,
) -> i32 {
    set_error(ERROR_NOT_SUPPORTED);
    0
}

/// Memory two processes can both see, found by name.
///
/// Only the page-file-backed kind: a mapping handle other than
/// `INVALID_HANDLE_VALUE` means "back this with that file", and nothing
/// here does that - a program asking for it is refused rather than
/// handed anonymous memory that silently is not the file.
///
/// A name is required for the same reason: two processes find the same
/// region by asking for the same string, and an unnamed mapping can only
/// be shared by inheriting the handle, which nothing here can do.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CreateFileMappingA(
    file: Handle, _security: *mut c_void, _protect: u32,
    high: u32, low: u32, name: *const u8,
) -> Handle {
    unsafe {
        if high != 0 {
            set_error(ERROR_INVALID_PARAMETER);
            return core::ptr::null_mut();
        }
        if !file.is_null() && file as isize != -1 {
            set_error(ERROR_NOT_SUPPORTED);
            return core::ptr::null_mut();
        }
        if name.is_null() {
            // An unnamed mapping. On Windows these are shared by letting
            // a child inherit the handle, which needs a handle table to
            // inherit from. There is none here - a handle is a number,
            // and a mapping's number is its index in one table the whole
            // system shares - so a handle value already means the same
            // thing in every process. Giving it a name nobody asked for
            // is enough.
            //
            // `busybox`'s shell asks this way for the state it hands a
            // child in place of forking, so refusing it meant the shell
            // could run one command and nothing with a `;` or a `|` in
            // it.
            let serial = ANONYMOUS.fetch_add(1, Ordering::Relaxed);
            let mut made = *b"anon:0000000000\0";
            let mut v = serial;
            let mut at = 14;
            while at >= 5 {
                made[at] = b'0' + (v % 10) as u8;
                v /= 10;
                at -= 1;
            }
            return share(made.as_ptr(), low as u64, 1);
        }
        share(name, low as u64, 1)
    }
}

/// Opens one that exists, and never makes one.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn OpenFileMappingA(
    _access: u32, _inherit: i32, name: *const u8,
) -> Handle {
    unsafe { share(name, 0, 0) }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn OpenFileMappingW(
    _access: u32, _inherit: i32, name: *const u16,
) -> Handle {
    unsafe {
        let mut narrow = [0u8; 64];
        let mut n = 0;
        while n < narrow.len() - 1 && *name.add(n) != 0 {
            narrow[n] = *name.add(n) as u8;
            n += 1;
        }
        share(narrow.as_ptr(), 0, 0)
    }
}

/// A mapping handle is the kernel's index with a mark, so that handing
/// one to `CloseHandle` is distinguishable from a file's.
const MAPPING_MARK: usize = 0x1200_0000;

/// Numbers the names given to mappings a program did not name.
static ANONYMOUS: AtomicUsize = AtomicUsize::new(1);

/// Remembered per handle, because `MapViewOfFile` is told how much to
/// map and may be told zero, which means "all of it" - and only the
/// kernel knows how much that is.
const MAX_MAPPINGS: usize = 8;
static mut MAPPING_SIZE: [u64; MAX_MAPPINGS] = [0; MAX_MAPPINGS];

unsafe fn share(name: *const u8, bytes: u64, create: u64) -> Handle {
    unsafe {
        if name.is_null() {
            set_error(ERROR_INVALID_PARAMETER);
            return core::ptr::null_mut();
        }
        let answer = call_four(SYS_SHARE, name as u64, name_len(name) as u64, bytes, create);
        if answer == REFUSED {
            set_error(if create != 0 { ERROR_NOT_ENOUGH_MEMORY } else { ERROR_FILE_NOT_FOUND });
            return core::ptr::null_mut();
        }
        let handle = (answer & 0xFFFF_FFFF) as usize;
        let size = answer >> 32;
        if handle == 0 || handle >= MAX_MAPPINGS {
            set_error(ERROR_NOT_ENOUGH_MEMORY);
            return core::ptr::null_mut();
        }
        (&raw mut MAPPING_SIZE as *mut u64).add(handle).write(size);
        (MAPPING_MARK | handle) as Handle
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn MapViewOfFile(
    mapping: Handle, _access: u32, high: u32, low: u32, bytes: usize,
) -> *mut c_void {
    unsafe {
        let h = mapping as usize;
        if h & 0xFF00_0000 != MAPPING_MARK {
            set_error(ERROR_INVALID_HANDLE);
            return core::ptr::null_mut();
        }
        // An offset into the region is not supported: a view starts at
        // the beginning. Refused rather than ignored, because a program
        // given the wrong part of a region writes over somebody else's
        // data and finds out much later.
        if high != 0 || low != 0 {
            set_error(ERROR_NOT_SUPPORTED);
            return core::ptr::null_mut();
        }
        let index = h & 0xFF;
        if index == 0 || index >= MAX_MAPPINGS {
            set_error(ERROR_INVALID_HANDLE);
            return core::ptr::null_mut();
        }
        let want = if bytes == 0 {
            (&raw const MAPPING_SIZE as *const u64).add(index).read()
        } else {
            bytes as u64
        };
        let at = call(SYS_VIEW, index as u64, want, 0);
        if at == REFUSED {
            set_error(ERROR_NOT_ENOUGH_MEMORY);
            return core::ptr::null_mut();
        }
        at as *mut c_void
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn UnmapViewOfFile(_at: *mut c_void) -> i32 { 1 }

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
    thread_handle(id as u64 - 1)
}

#[unsafe(no_mangle)]
pub extern "win64" fn CreateToolhelp32Snapshot(_flags: u32, _id: u32) -> Handle {
    set_error(ERROR_NOT_SUPPORTED);
    (-1isize) as Handle
}

#[unsafe(no_mangle)]
pub extern "win64" fn ReadProcessMemory(
    _handle: Handle, _at: *const c_void, _into: *mut c_void, _size: usize, _read: *mut usize,
) -> i32 {
    set_error(ERROR_NOT_SUPPORTED);
    0
}

#[unsafe(no_mangle)]
pub extern "win64" fn CreateRemoteThread(
    _handle: Handle, _security: *mut c_void, _stack: usize, _start: *mut c_void,
    _param: *mut c_void, _flags: u32, _id: *mut u32,
) -> Handle {
    set_error(ERROR_NOT_SUPPORTED);
    core::ptr::null_mut()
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
pub extern "win64" fn GetConsoleMode(_handle: Handle, mode: *mut u32) -> i32 {
    if !mode.is_null() {
        // Line input, echo, and processed output - which is what the
        // console actually does.
        unsafe { *mode = 0x0007 };
    }
    1
}

#[unsafe(no_mangle)]
pub extern "win64" fn SetConsoleMode(_handle: Handle, _mode: u32) -> i32 { 1 }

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
    _overlapped: *mut c_void,
) -> i32 {
    unsafe {
        // The console, by handle. A program writing to standard output
        // through WriteFile rather than WriteConsoleA is doing a normal
        // thing and must not end up creating a file.
        let h = handle as isize;
        if (-12..=-10).contains(&h) || is_pipe(handle) || h == 1 || h == 2 {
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

        let Some(name) = name_of_handle(handle) else {
            set_error(ERROR_INVALID_HANDLE);
            return 0;
        };
        let result = call_four(
            SYS_APPEND,
            name.as_ptr() as u64,
            name_len(name.as_ptr()) as u64,
            buffer as u64,
            to_write as u64,
        );
        if result != 0 {
            set_error(ERROR_NOT_SUPPORTED);
            return 0;
        }
        if !written.is_null() {
            *written = to_write;
        }
        1
    }
}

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
const SYS_TRUNCATE: u64 = 31;
const SYS_GLYPH: u64 = 32;
const SYS_REST: u64 = 33;
const SYS_CLONE: u64 = 34;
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

/// The sound device's mark, matching the kernel's.
const AUDIO_MARK: usize = 0x6000_0000;

fn is_audio(handle: Handle) -> bool {
    (handle as usize) & 0xFF00_0000 == AUDIO_MARK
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

/// `WIN32_FIND_DATAA`, which a program reads field by field. The offsets
/// are what matter: attributes first, three times, then the sizes, then
/// the name at 44.
#[repr(C)]
pub struct FindData {
    pub attributes: u32,
    // A `FILETIME` is two 32-bit words, not a 64-bit one. The
    // difference is four bytes of padding: Rust aligns a `u64` to
    // eight, so writing these as `u64` put the first one at offset 8
    // instead of 4 and moved the name from offset 44 to 48. A program
    // then read four bytes of the preceding field as the start of the
    // filename, found a zero there, and saw every entry as the empty
    // string - which is what `finddir` reported for all twenty files on
    // the volume.
    //
    // Nothing here keeps a timestamp, so the values are zero either
    // way. It is the offsets that matter, and they are the program's to
    // define, not this library's.
    pub created: [u32; 2],
    pub accessed: [u32; 2],
    pub written: [u32; 2],
    pub size_high: u32,
    pub size_low: u32,
    pub reserved0: u32,
    pub reserved1: u32,
    pub name: [u8; 260],
    pub alternate: [u8; 14],
}

/// What the kernel writes for one entry: a name, a size, a flag.
#[repr(C)]
struct Entry {
    name: [u8; 56],
    size: u64,
    directory: u64,
}

/// A search in progress: which directory, and how far through it.
///
/// The position is kept here rather than in the kernel, which is why the
/// kernel's call takes an index. A cursor in the kernel would be state
/// per program that something has to clean up when the program dies.
const MAX_SEARCHES: usize = 8;
const SEARCH_MARK: usize = 0x5300_0000;
static mut SEARCH_DIR: [[u8; 64]; MAX_SEARCHES] = [[0; 64]; MAX_SEARCHES];
static mut SEARCH_AT: [usize; MAX_SEARCHES] = [0; MAX_SEARCHES];

unsafe fn fill_find(into: *mut FindData, e: &Entry) {
    unsafe {
        core::ptr::write_bytes(into as *mut u8, 0, core::mem::size_of::<FindData>());
        (*into).attributes = if e.directory != 0 { 0x10 } else { 0x80 };
        (*into).size_low = e.size as u32;
        (*into).size_high = (e.size >> 32) as u32;
        let n = name_len(e.name.as_ptr()).min(259);
        for i in 0..n {
            (*into).name[i] = e.name[i];
        }
    }
}

/// Takes the directory out of a pattern, ignoring the pattern itself.
///
/// A program asks for `DIR\*` or `DIR\*.TXT` and this returns `DIR` and
/// then hands back everything in it. Not filtering by the pattern is
/// wrong and is stated rather than hidden: a program looking for `*.TXT`
/// gets every file and has to check the names itself, which most do
/// anyway, and the ones that do not will list too much rather than too
/// little.
unsafe fn directory_of(pattern: *const u8, into: &mut [u8; 64]) -> usize {
    unsafe {
        let n = name_len(pattern);
        let mut cut = n;
        let mut i = 0;
        while i < n {
            let c = *pattern.add(i);
            if c == b'\\' || c == b'/' {
                cut = i;
            }
            i += 1;
        }
        if cut == n {
            // No separator: the current directory, which is the root.
            into[0] = b'\\';
            into[1] = 0;
            return 1;
        }
        let take = cut.min(63);
        for i in 0..take {
            into[i] = *pattern.add(i);
        }
        into[take] = 0;
        // `.` and the empty string both mean the current directory,
        // which here is the root - there is only one. A program listing
        // the current directory asks for `.\*` or `./*`, and without
        // this the directory came out as a literal `.`, which nothing
        // on the volume is named. `busybox ls` with no arguments does
        // exactly that: its `opendir` got nothing back, returned null,
        // and its `readdir` faulted on it.
        if take == 0 || (take == 1 && into[0] == b'.') {
            into[0] = b'\\';
            into[1] = 0;
            return 1;
        }
        take
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn FindFirstFileA(pattern: *const u8, into: *mut FindData) -> Handle {
    unsafe {
        if pattern.is_null() || into.is_null() {
            set_error(ERROR_INVALID_PARAMETER);
            return HANDLE_INVALID as Handle;
        }
        let dirs = &raw mut SEARCH_DIR as *mut [u8; 64];
        let positions = &raw mut SEARCH_AT as *mut usize;
        for i in 0..MAX_SEARCHES {
            let slot = (dirs.add(i)) as *mut u8;
            if slot.read() != 0 {
                continue;
            }
            let mut name = [0u8; 64];
            let n = directory_of(pattern, &mut name);
            for k in 0..=n.min(63) {
                slot.add(k).write(if k < n { name[k] } else { 0 });
            }
            let mut e = Entry { name: [0; 56], size: 0, directory: 0 };
            let got = call_four(SYS_ENTRY, slot as u64, n as u64, 0,
                                &mut e as *mut Entry as u64);
            if got != 0 {
                slot.write(0);
                set_error(ERROR_FILE_NOT_FOUND);
                return HANDLE_INVALID as Handle;
            }
            fill_find(into, &e);
            *positions.add(i) = 1;
            return (SEARCH_MARK | i) as Handle;
        }
        set_error(ERROR_NOT_ENOUGH_MEMORY);
        HANDLE_INVALID as Handle
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn FindNextFileA(handle: Handle, into: *mut FindData) -> i32 {
    unsafe {
        let h = handle as usize;
        if h & 0xFF00_0000 != SEARCH_MARK || into.is_null() {
            set_error(ERROR_INVALID_HANDLE);
            return 0;
        }
        let i = h & 0xFF;
        if i >= MAX_SEARCHES {
            set_error(ERROR_INVALID_HANDLE);
            return 0;
        }
        let slot = ((&raw mut SEARCH_DIR as *mut [u8; 64]).add(i)) as *mut u8;
        let positions = &raw mut SEARCH_AT as *mut usize;
        let at = *positions.add(i);
        let mut e = Entry { name: [0; 56], size: 0, directory: 0 };
        let got = call_four(SYS_ENTRY, slot as u64, name_len(slot) as u64, at as u64,
                            &mut e as *mut Entry as u64);
        if got != 0 {
            // ERROR_NO_MORE_FILES, which is how a program knows to stop
            // rather than that something went wrong.
            set_error(18);
            return 0;
        }
        fill_find(into, &e);
        *positions.add(i) = at + 1;
        1
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn FindClose(handle: Handle) -> i32 {
    unsafe {
        let h = handle as usize;
        if h & 0xFF00_0000 != SEARCH_MARK {
            return 0;
        }
        let i = h & 0xFF;
        if i < MAX_SEARCHES {
            ((&raw mut SEARCH_DIR as *mut [u8; 64]).add(i) as *mut u8).write(0);
        }
        1
    }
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

#[repr(C)]
pub struct SystemInfo {
    pub architecture: u16,
    pub reserved: u16,
    pub page_size: u32,
    pub min_address: *mut c_void,
    pub max_address: *mut c_void,
    pub active_mask: usize,
    pub processors: u32,
    pub processor_type: u32,
    pub allocation_granularity: u32,
    pub level: u16,
    pub revision: u16,
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetSystemInfo(into: *mut SystemInfo) {
    unsafe {
        if into.is_null() {
            return;
        }
        (*into).architecture = 9; // x64
        (*into).page_size = 0x1000;
        (*into).min_address = 0x1000 as *mut c_void;
        (*into).max_address = usize::MAX as *mut c_void;
        // One processor runs ring 3. Saying more would have a program
        // start threads that all queue behind each other.
        (*into).active_mask = 1;
        (*into).processors = 1;
        (*into).allocation_granularity = 0x1000;
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetModuleFileNameA(
    _module: Handle, into: *mut u8, size: u32,
) -> u32 {
    unsafe {
        // The command line's first word, which is the closest thing to
        // the program's own path that exists here.
        let line = GetCommandLineA();
        let mut n = 0u32;
        while n < size.saturating_sub(1) {
            let c = *line.add(n as usize);
            if c == 0 || c == b' ' {
                break;
            }
            into.add(n as usize).write(c);
            n += 1;
        }
        if size > 0 {
            into.add(n as usize).write(0);
        }
        n
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetFullPathNameA(
    name: *const u8, size: u32, into: *mut u8, part: *mut *mut u8,
) -> u32 {
    unsafe {
        // One directory, so a name is already a full path.
        let n = name_len(name) as u32;
        if into.is_null() || size <= n {
            return n + 1;
        }
        for i in 0..n as usize {
            into.add(i).write(*name.add(i));
        }
        into.add(n as usize).write(0);
        if !part.is_null() {
            *part = into;
        }
        n
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetSystemDirectoryA(into: *mut u8, size: u32) -> u32 {
    unsafe {
        let path = b"\\\0";
        if into.is_null() || size < 2 {
            return 2;
        }
        into.write(path[0]);
        into.add(1).write(0);
        1
    }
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

/// Renaming, which the filesystem can do within a directory.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn MoveFileExA(from: *const u8, to: *const u8, _flags: u32) -> i32 {
    unsafe {
        if from.is_null() || to.is_null() {
            return 0;
        }
        if call(SYS_RENAME, from as u64, name_len(from) as u64, to as u64) == 0 {
            1
        } else {
            set_error(ERROR_NOT_SUPPORTED);
            0
        }
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn MoveFileA(from: *const u8, to: *const u8) -> i32 {
    unsafe { MoveFileExA(from, to, 0) }
}

/// Truncation, which the filesystem cannot do - a file is written whole
/// or appended to. A program told this failed can write the file out
/// again instead.
#[unsafe(no_mangle)]
pub extern "win64" fn SetEndOfFile(_handle: Handle) -> i32 {
    set_error(ERROR_NOT_SUPPORTED);
    0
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

/// Attributes cannot be changed because there are none to change, and a
/// program setting read-only should know it did not take.
#[unsafe(no_mangle)]
pub extern "win64" fn SetFileAttributesA(_name: *const u8, _attributes: u32) -> i32 {
    set_error(ERROR_NOT_SUPPORTED);
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetFileAttributesExA(
    name: *const u8, _level: u32, into: *mut c_void,
) -> i32 {
    unsafe {
        let attributes = GetFileAttributesA(name);
        if attributes == u32::MAX {
            return 0;
        }
        if !into.is_null() {
            // WIN32_FILE_ATTRIBUTE_DATA: attributes, three times, two
            // halves of a size. Zeroed and then the one field that is
            // known, because inventing a timestamp is worse than a zero
            // a program can recognise.
            core::ptr::write_bytes(into as *mut u8, 0, 36);
            (into as *mut u32).write_unaligned(attributes);
        }
    }
    1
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
pub unsafe extern "win64" fn GetProcessTimes(
    _handle: Handle, creation: *mut u64, exit: *mut u64, kernel: *mut u64, user: *mut u64,
) -> i32 {
    unsafe {
        for p in [creation, exit, kernel, user] {
            if !p.is_null() {
                *p = 0;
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
pub unsafe extern "win64" fn DuplicateHandle(
    _source_process: Handle, source: Handle, _target_process: Handle,
    target: *mut Handle, _access: u32, _inherit: i32, _options: u32,
) -> i32 {
    unsafe {
        if target.is_null() {
            return 0;
        }
        // A real second handle for a pipe end, because that is the one
        // kind of handle here with something to count. Everything else
        // comes back unchanged, which is what this did for everything
        // before - and was wrong for pipes in a way that took two
        // attempts at the arithmetic to see.
        *target = call(SYS_CLONE, source as u64, 0, 0) as usize as Handle;
    }
    1
}

#[unsafe(no_mangle)]
pub extern "win64" fn SetHandleInformation(_handle: Handle, _mask: u32, _flags: u32) -> i32 { 1 }

#[unsafe(no_mangle)]
pub extern "win64" fn SetErrorMode(_mode: u32) -> u32 { 0 }

#[unsafe(no_mangle)]
pub extern "win64" fn SleepEx(millis: u32, _alertable: i32) -> u32 {
    Sleep(millis);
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


/// Every page a program has is already readable and writable, and none
/// of them are executable except the ones that started that way. There
/// is nothing to change, and reporting failure would stop a runtime that
/// was only being careful.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn VirtualProtect(
    _at: *mut c_void, _size: usize, _protect: u32, old: *mut u32,
) -> i32 {
    unsafe {
        if !old.is_null() {
            *old = 0x04; // PAGE_READWRITE
        }
    }
    1
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn VirtualQuery(
    at: *const c_void, into: *mut c_void, size: usize,
) -> usize {
    unsafe {
        if into.is_null() || size < 48 {
            return 0;
        }
        // MEMORY_BASIC_INFORMATION, enough of it to answer "is this
        // mapped": the base, a size, and committed-and-writable.
        core::ptr::write_bytes(into as *mut u8, 0, 48);
        (into as *mut u64).write_unaligned(at as u64 & !0xFFF);
        (into.add(24) as *mut u32).write_unaligned(0x1000); // MEM_COMMIT
        (into.add(32) as *mut u32).write_unaligned(0x04); // PAGE_READWRITE
        48
    }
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
#[unsafe(no_mangle)]
pub extern "win64" fn CreateNamedPipeA(
    _name: *const u8, _open: u32, _mode: u32, _instances: u32,
    _out: u32, _in: u32, _timeout: u32, _security: *mut c_void,
) -> Handle {
    set_error(ERROR_NOT_SUPPORTED);
    HANDLE_INVALID as Handle
}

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
        // The caller's instruction pointer and stack pointer, which are
        // the return address and whatever is above it.
        "mov rax, [rsp]",
        "mov [rcx + 0xf8], rax",
        "lea rax, [rsp + 8]",
        "mov [rcx + 0x98], rax",
        "pushfq",
        "pop rax",
        "mov [rcx + 0x44], eax",
        // CONTEXT_FULL, so a handler knows which half is meaningful.
        "mov dword ptr [rcx + 0x30], 0x100007",
        "ret",
    )
}

/// Loads a `CONTEXT` and goes there. Never returns.
///
/// The last step of catching something: the registers of the frame that
/// is going to handle it, and a jump to the handler's code. Everything
/// this library had in flight below that frame is abandoned by the jump,
/// so it is struck off first - see `InFlight`.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn RtlRestoreContext(context: *mut u8, record: *mut u8) -> ! {
    unsafe {
        in_flight_leave((context.add(CTX_RSP) as *const u64).read_unaligned());
        restore_registers(context, record)
    }
}

/// The jump itself. Written as a `ret` into a pushed address because
/// that is the only way to set the stack pointer and the instruction
/// pointer in the same breath.
#[unsafe(naked)]
unsafe extern "win64" fn restore_registers(_context: *mut u8, _record: *mut u8) -> ! {
    core::arch::naked_asm!(
        "mov r11, rcx",
        // The target stack, with the target instruction pointer pushed
        // on it so a `ret` goes there.
        "mov rax, [r11 + 0xf8]",
        "mov rsp, [r11 + 0x98]",
        "sub rsp, 8",
        "mov [rsp], rax",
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
    unwinding: bool,
    /// Where the program was when it called in: for a dispatch, the
    /// exception's own context; for an unwind, the caller's.
    entry: *const u8,
    walk: Walk,
    /// For an unwind, the handler call it is making now, which is what a
    /// collided unwind repeats.
    dispatch: DispatcherContext,
}

const SEAL: u64 = 0x4D75_6E69_6E6E_5345;

impl InFlight {
    fn new(unwinding: bool, entry: *const u8) -> InFlight {
        InFlight {
            older: core::ptr::null_mut(),
            seal: 0,
            unwinding,
            entry,
            walk: Walk {
                here: [0; CONTEXT_SIZE],
                next: [0; CONTEXT_SIZE],
                found: Unwound {
                    establisher_frame: 0,
                    handler: 0,
                    handler_data: 0,
                    image_base: 0,
                    function_entry: 0,
                },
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
                Stepped::Crossing(trip) if !(*trip).unwinding => {
                    // Through a dispatch: on from where its exception
                    // was raised, the frames physically next.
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
            if handler != 0 {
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
        let mut me = InFlight::new(true, here);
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
        // CONTEXT_FULL, so a handler knows which half is meaningful.
        (at.add(0x30) as *mut u32).write_unaligned(0x0010_0007);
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
        // Shadow space, the three arguments past the fourth, and the
        // saved registers above them.
        "sub rsp, 0xd0",
        "and rsp, -16",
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

        let mut me = InFlight::new(true, entry.as_ptr());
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
        let here = me.walk.here.as_mut_ptr();
        (here.add(CTX_RIP) as *mut u64).write_unaligned(target_ip);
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
        // A copy to walk with, so the original still describes where the
        // fault happened - a handler that decides to continue execution
        // needs that, and the walk destroys it.
        let mut me = InFlight::new(false, context);
        core::ptr::copy_nonoverlapping(context as *const u8, me.walk.here.as_mut_ptr(), CONTEXT_SIZE);
        in_flight_push(&mut me);
        let walk = &raw mut me.walk;

        for _ in 0..WALK_LIMIT {
            match walk_step(walk) {
                Stepped::End => break,
                Stepped::Crossing(trip) => {
                    // A handler raised this, or started an unwind that
                    // did. Either way the frames physically next are
                    // the ones its caller came in from.
                    core::ptr::copy_nonoverlapping((*trip).entry, (*walk).here.as_mut_ptr(), CONTEXT_SIZE);
                    continue;
                }
                Stepped::Frame => {}
            }
            let found = &(*walk).found;
            if found.handler != 0 {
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
                let handler: Handler = core::mem::transmute(found.handler);
                if handler(record, found.establisher_frame, context, &mut me.dispatch)
                    == CONTINUE_EXECUTION
                {
                    // Back to exactly where it faulted. The instruction
                    // runs again, which is only sensible if the filter
                    // changed something - and it is the filter's
                    // business whether it did.
                    in_flight_pop(&mut me);
                    call(SYS_HANDLER, 1, 0, 0);
                    RtlRestoreContext(context, record)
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
        // Shadow space, the fifth argument, and room for the saved
        // registers above both.
        "sub rsp, 0xc0",
        "and rsp, -16",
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
/// when there is none, which is how a walker knows it has reached the
/// bottom.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn RtlLookupFunctionEntry(
    pc: u64, base: *mut u64, _history: *mut c_void,
) -> *mut c_void {
    unsafe {
        let mut out = Unwound {
            establisher_frame: 0,
            handler: 0,
            handler_data: 0,
            image_base: 0,
            function_entry: 0,
        };
        if call(SYS_UNWIND, 0, &mut out as *mut Unwound as u64, pc) == REFUSED {
            if !base.is_null() {
                *base = IMAGE_BASE.load(Ordering::Relaxed) as u64;
            }
            return core::ptr::null_mut();
        }
        if !base.is_null() {
            *base = out.image_base;
        }
        out.establisher_frame as *mut c_void
    }
}

/// Takes one frame off a context, the way the documented call does.
///
/// Nine arguments because that is the shape a program compiles against.
/// The flags are ignored: this always updates the context, which is what
/// every caller here wants, and a caller that asked not to would get its
/// context changed anyway - said plainly rather than silently.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn RtlVirtualUnwind(
    _flags: u32,
    _base: u64,
    _pc: u64,
    _entry: *mut c_void,
    context: *mut u8,
    handler_data: *mut *mut c_void,
    establisher: *mut u64,
    _context_pointers: *mut c_void,
) -> *mut c_void {
    unsafe {
        let mut out = Unwound {
            establisher_frame: 0,
            handler: 0,
            handler_data: 0,
            image_base: 0,
            function_entry: 0,
        };
        if context.is_null()
            || call(SYS_UNWIND, context as u64, &mut out as *mut Unwound as u64, 0) == REFUSED
        {
            return core::ptr::null_mut();
        }
        if !establisher.is_null() {
            *establisher = out.establisher_frame;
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
        "sub rsp, 0xc0",
        "and rsp, -16",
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
