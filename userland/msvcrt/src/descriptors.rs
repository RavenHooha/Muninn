//! Descriptors, and starting a program with them.
//!
//! The POSIX-shaped half of this library: small integers rather than
//! handles. They are a table here, not a cast of the handle, because a
//! program does arithmetic on them - comparing against zero, passing them
//! to `dup2`, printing them - and a handle value is not a small number.
//!
//! The table is this library's own, and a child gets it as it does on
//! Windows. Handles go over because they are marked for it, and in
//! STARTUPINFO's lpReserved2 goes which descriptor each is: how many, a
//! byte of flags each and then a handle each. Microsoft's own runtimes
//! read and write the same record, so a program with one of those inside
//! it, on either side, understands this one.
//!
//! It used to be the kernel's, copied to every child whoever started it,
//! because without the record a pipeline's second half read nothing.

use super::*;
use core::sync::atomic::{AtomicU32, AtomicU8, AtomicUsize, Ordering};

/// What the real one has room for.
const MOST: usize = 2048;

static HANDLES: [AtomicUsize; MOST] = [const { AtomicUsize::new(0) }; MOST];
static FLAGS: [AtomicU8; MOST] = [const { AtomicU8::new(0) }; MOST];

// Microsoft's values, which the record has too.
const OPEN: u8 = 0x01;
const PIPE: u8 = 0x08;
/// Not for a child.
const NO_INHERIT: u8 = 0x10;
const APPEND: u8 = 0x20;
/// A character device: the console.
const DEVICE: u8 = 0x40;
/// Line endings are to be translated. Nothing here does it, but a child
/// with another runtime does.
const TEXT: u8 = 0x80;

/// A standard descriptor with no handle behind it, in a program that was
/// given none. It is open, and nothing can be done with it.
const NO_HANDLE: usize = -2isize as usize;

const O_WRONLY: i32 = 1;
const O_RDWR: i32 = 2;
const O_APPEND: i32 = 0x0008;
const O_NOINHERIT: i32 = 0x0080;
const O_CREAT: i32 = 0x0100;
const O_TRUNC: i32 = 0x0200;
const O_EXCL: i32 = 0x0400;
const O_TEXT: i32 = 0x4000;
const O_BINARY: i32 = 0x8000;

#[repr(C)]
struct SecurityAttributes {
    size: u32,
    descriptor: usize,
    inherit: i32,
}

/// What a file is opened with so that children have it, or do not.
fn inherited(yes: bool) -> SecurityAttributes {
    SecurityAttributes { size: 24, descriptor: 0, inherit: yes as i32 }
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetStartupInfoW(into: *mut u64);
    fn GetFileType(handle: *mut c_void) -> u32;
    fn SetStdHandle(which: u32, handle: *mut c_void) -> i32;
    fn GetFileSizeEx(handle: *mut c_void, size: *mut i64) -> i32;
    fn FlushFileBuffers(handle: *mut c_void) -> i32;
    fn SetEndOfFile(handle: *mut c_void) -> i32;
    fn Sleep(millis: u32);
}

/// The table, filled on first use from what this process was given.
///
/// Lazily, because there is no guarantee this library's `DllMain` runs
/// before something asks.
fn table() {
    static STATE: AtomicU32 = AtomicU32::new(0);
    if STATE.load(Ordering::Acquire) == 2 {
        return;
    }
    if STATE.compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire).is_err() {
        while STATE.load(Ordering::Acquire) != 2 {
            unsafe { Sleep(0) };
        }
        return;
    }
    unsafe { fill() };
    STATE.store(2, Ordering::Release);
}

/// What a handle's descriptor is said to be, or None if it is no file.
unsafe fn kind(handle: usize) -> Option<u8> {
    if handle == 0 || handle == usize::MAX || handle == NO_HANDLE {
        return None;
    }
    match unsafe { GetFileType(handle as *mut c_void) } & 0xFF {
        2 => Some(DEVICE),
        3 => Some(PIPE),
        0 => None,
        _ => Some(0),
    }
}

unsafe fn fill() {
    unsafe {
        let mut info = [0u64; 13];
        GetStartupInfoW(info.as_mut_ptr());
        let bytes = (info[8] >> 16) as u16 as usize;
        let given = info[9] as *const u8;
        if !given.is_null() && bytes >= 4 {
            let count = (given as *const u32).read_unaligned() as usize;
            for i in 0..count.min((bytes - 4) / 9).min(MOST) {
                let flags = given.add(4 + i).read();
                let handle = (given.add(4 + count + 8 * i) as *const usize).read_unaligned();
                // The parent's word. A pipe is not asked about, as
                // Microsoft's does not: asking waits while somebody else
                // is reading it.
                if flags & OPEN != 0 && (flags & PIPE != 0 || kind(handle).is_some())
                    && handle != usize::MAX && handle != NO_HANDLE
                {
                    HANDLES[i].store(handle, Ordering::Relaxed);
                    FLAGS[i].store(flags, Ordering::Relaxed);
                }
            }
        }
        for (i, which) in [STD_INPUT, STD_OUTPUT, STD_ERROR].into_iter().enumerate() {
            if FLAGS[i].load(Ordering::Relaxed) & OPEN != 0 {
                continue;
            }
            let handle = GetStdHandle(which) as usize;
            let (handle, what) = match kind(handle) {
                Some(what) => (handle, what),
                None => (NO_HANDLE, DEVICE),
            };
            HANDLES[i].store(handle, Ordering::Relaxed);
            FLAGS[i].store(OPEN | TEXT | what, Ordering::Relaxed);
        }
    }
}

fn flags_of(descriptor: i32) -> u8 {
    table();
    FLAGS.get(descriptor as usize).map_or(0, |f| f.load(Ordering::Acquire))
}

/// Whether what a descriptor is for is the console.
pub(super) unsafe fn is_console(descriptor: i32) -> bool {
    flags_of(descriptor) & (OPEN | DEVICE) == OPEN | DEVICE
}

/// The lowest descriptor that is free, for a handle. -1 if there is none.
pub(super) unsafe fn descriptor_for(handle: *mut c_void, flags: u8) -> i32 {
    table();
    let flags = flags | OPEN | unsafe { kind(handle as usize) }.unwrap_or(0);
    for i in 0..MOST {
        if FLAGS[i].compare_exchange(0, flags, Ordering::AcqRel, Ordering::Relaxed).is_ok() {
            unsafe { point(i, handle) };
            return i as i32;
        }
    }
    -1
}

/// Points an open descriptor at a handle, and with one of the first three
/// the process's standard handle too, as it is on Windows: what is started
/// next, by whatever means, is to have it.
unsafe fn point(i: usize, handle: *mut c_void) {
    HANDLES[i].store(handle as usize, Ordering::Release);
    if let Some(&which) = [STD_INPUT, STD_OUTPUT, STD_ERROR].get(i) {
        unsafe { SetStdHandle(which, handle) };
    }
}

/// The handle behind a descriptor, or null if it is not open or there is
/// none behind it.
pub(super) unsafe fn handle_for(descriptor: i32) -> *mut c_void {
    if flags_of(descriptor) & OPEN == 0 {
        return core::ptr::null_mut();
    }
    match HANDLES[descriptor as usize].load(Ordering::Acquire) {
        NO_HANDLE => core::ptr::null_mut(),
        h => h as *mut c_void,
    }
}

/// `open`'s flags as a descriptor's.
fn as_flags(open: i32) -> u8 {
    let text = open & O_BINARY == 0;
    (if open & O_APPEND != 0 { APPEND } else { 0 })
        | (if open & O_NOINHERIT != 0 { NO_INHERIT } else { 0 })
        | (if text { TEXT } else { 0 })
}

/// A stream's, by what its mode says.
pub(super) fn stream_flags(own: bool, append: bool, binary: bool) -> u8 {
    as_flags(if own { O_NOINHERIT } else { 0 } | if append { O_APPEND } else { 0 } | if binary { O_BINARY } else { 0 })
}

/// Opens a file, for a child to have as well or not, shared with other
/// opens as `share` says (FILE_SHARE_READ and FILE_SHARE_WRITE).
pub(super) unsafe fn open_for_children(
    name: *const u16, access: u32, share: u32, disposition: u32, yes: bool,
) -> *mut c_void {
    let security = inherited(yes);
    unsafe {
        CreateFileW(name, access, share, &raw const security as *mut c_void, disposition, 0, core::ptr::null_mut())
    }
}

/// Shared for reading and writing, which is what the Microsoft runtime's
/// plain opens ask for (_SH_DENYNO).
pub(super) const SHARE_ALL: u32 = 3;

/// `_sopen`'s sharing flag as `CreateFile`'s, or None for a value that is
/// none of the four.
fn share_for(flag: i32) -> Option<u32> {
    match flag {
        0x10 => Some(0), // _SH_DENYRW
        0x20 => Some(1), // _SH_DENYWR: others may read
        0x30 => Some(2), // _SH_DENYRD: others may write
        0x40 => Some(SHARE_ALL),
        _ => None,
    }
}

/// Every open by name ends here, with the name wide: `_open`, `_wopen`
/// and the two that say how the file is shared.
unsafe fn open_wide(wide: *const u16, flags: i32, share: u32) -> i32 {
    unsafe {
        const GENERIC_READ: u32 = 0x8000_0000;
        const GENERIC_WRITE: u32 = 0x4000_0000;
        const CREATE_NEW: u32 = 1;
        const CREATE_ALWAYS: u32 = 2;
        const OPEN_EXISTING: u32 = 3;
        const OPEN_ALWAYS: u32 = 4;
        const TRUNCATE_EXISTING: u32 = 5;

        // Emptying a file that is opened only to be read is refused, as
        // Windows' runtime refuses it.
        if flags & O_TRUNC != 0 && flags & 3 == 0 {
            return failed(EINVAL, -1);
        }
        // With O_APPEND every write goes to the end: a handle that may
        // only append, which the kernel keeps at the end on each write.
        const FILE_APPEND_DATA: u32 = 0x4;
        let write_access = if flags & O_APPEND != 0 { FILE_APPEND_DATA } else { GENERIC_WRITE };
        let access = match flags & 3 {
            O_WRONLY => write_access,
            O_RDWR => GENERIC_READ | write_access,
            _ => GENERIC_READ,
        };
        let disposition = match (flags & O_CREAT != 0, flags & O_EXCL != 0, flags & O_TRUNC != 0) {
            (true, true, _) => CREATE_NEW,
            (true, false, true) => CREATE_ALWAYS,
            (true, false, false) => OPEN_ALWAYS,
            (false, _, true) => TRUNCATE_EXISTING,
            _ => OPEN_EXISTING,
        };
        let handle = open_for_children(wide, access, share, disposition, flags & O_NOINHERIT == 0);
        if handle.is_null() || handle as isize == -1 {
            let why = GetLastError();
            say_failed(b"_open", b"\0".as_ptr(), why);
            return failed(errno_for(why), -1);
        }
        let d = descriptor_for(handle, as_flags(flags));
        if d < 0 {
            CloseHandle(handle);
            return failed(EMFILE, -1);
        }
        if flags & O_APPEND != 0 {
            // Positioned at the end too, which is what the flag means on
            // open.
            const FILE_END: u32 = 2;
            SetFilePointerEx(handle, 0, core::ptr::null_mut(), FILE_END);
        }
        d
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _open(name: *const u8, flags: i32, rest: ...) -> i32 {
    unsafe {
        let _ = &rest;
        let mut wide = [0u16; 260];
        if !widen_name(name, &mut wide) {
            return failed(ENAMETOOLONG, -1);
        }
        open_wide(wide.as_ptr(), flags, SHARE_ALL)
    }
}

/// `_open` with the name wide already.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _wopen(name: *const u16, flags: i32, rest: ...) -> i32 {
    unsafe {
        let _ = &rest;
        if name.is_null() {
            return failed(EINVAL, -1);
        }
        open_wide(name, flags, SHARE_ALL)
    }
}

/// `_open` saying what other opens of the file may do while this one
/// lasts. A sharing flag that is none of the four is refused with EINVAL,
/// as Windows' runtime refuses it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _sopen(name: *const u8, flags: i32, share: i32, rest: ...) -> i32 {
    unsafe {
        let _ = &rest;
        let Some(share) = share_for(share) else { return failed(EINVAL, -1) };
        let mut wide = [0u16; 260];
        if !widen_name(name, &mut wide) {
            return failed(ENAMETOOLONG, -1);
        }
        open_wide(wide.as_ptr(), flags, share)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _wsopen(name: *const u16, flags: i32, share: i32, rest: ...) -> i32 {
    unsafe {
        let _ = &rest;
        let Some(share) = share_for(share) else { return failed(EINVAL, -1) };
        if name.is_null() {
            return failed(EINVAL, -1);
        }
        open_wide(name, flags, share)
    }
}

/// The same with the descriptor handed back through a pointer and the
/// error as the answer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _wsopen_s(into: *mut i32, name: *const u16, flags: i32, share: i32, _mode: i32) -> i32 {
    unsafe {
        if into.is_null() {
            return failed(EINVAL, EINVAL);
        }
        *into = -1;
        let Some(share) = share_for(share) else { return failed(EINVAL, EINVAL) };
        if name.is_null() {
            return failed(EINVAL, EINVAL);
        }
        let d = open_wide(name, flags, share);
        if d < 0 {
            return *_errno();
        }
        *into = d;
        0
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _creat(name: *const u8, _mode: i32) -> i32 {
    unsafe { _open(name, O_WRONLY | O_CREAT | O_TRUNC) }
}

/// Any of them, the first three included. Output and error are often one
/// handle, which stays while either descriptor is open.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _close(descriptor: i32) -> i32 {
    unsafe {
        if flags_of(descriptor) & OPEN == 0 {
            return failed(EBADF, -1);
        }
        let handle = handle_for(descriptor);
        let shared = matches!(descriptor, 1 | 2) && handle_for(3 - descriptor) == handle;
        let i = descriptor as usize;
        point(i, core::ptr::null_mut());
        FLAGS[i].store(0, Ordering::Release);
        if !handle.is_null() && !shared && CloseHandle(handle) == 0 {
            return failed(EBADF, -1);
        }
        0
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _read(descriptor: i32, into: *mut u8, count: u32) -> i32 {
    unsafe {
        let h = handle_for(descriptor);
        if h.is_null() {
            return failed(EBADF, -1);
        }
        let mut got = 0u32;
        if ReadFile(h, into, count, &mut got, core::ptr::null_mut()) == 0
            && GetLastError() != ERROR_BROKEN_PIPE
        {
            return failed(EBADF, -1);
        }
        got as i32
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _write(descriptor: i32, from: *const u8, count: u32) -> i32 {
    unsafe {
        let h = handle_for(descriptor);
        if h.is_null() {
            return failed(EBADF, -1);
        }
        let mut put = 0u32;
        if WriteFile(h, from, count, &mut put, core::ptr::null_mut()) == 0 {
            const ERROR_NO_DATA: u32 = 232;
            let why = match GetLastError() {
                ERROR_BROKEN_PIPE | ERROR_NO_DATA => EPIPE,
                e => errno_for(e),
            };
            return failed(why, -1);
        }
        put as i32
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _lseeki64(descriptor: i32, offset: i64, from: i32) -> i64 {
    unsafe {
        let h = handle_for(descriptor);
        if h.is_null() {
            return failed(EBADF, -1);
        }
        let mut now = 0i64;
        if SetFilePointerEx(h, offset, &mut now, from as u32) == 0 {
            return -1;
        }
        now
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _telli64(descriptor: i32) -> i64 {
    unsafe { _lseeki64(descriptor, 0, 1) }
}

/// `_lseeki64` with a position that fits a long. A place before the
/// file's start, and a starting point that is none of the three, are
/// EINVAL.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _lseek(descriptor: i32, offset: i32, from: i32) -> i32 {
    unsafe {
        if handle_for(descriptor).is_null() {
            return failed(EBADF, -1);
        }
        if !(0..=2).contains(&from) {
            return failed(EINVAL, -1);
        }
        match _lseeki64(descriptor, offset as i64, from) {
            -1 => failed(EINVAL, -1),
            at => at as i32,
        }
    }
}

/// How long the file behind a descriptor is.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _filelengthi64(descriptor: i32) -> i64 {
    unsafe {
        let h = handle_for(descriptor);
        if h.is_null() {
            return failed(EBADF, -1);
        }
        let mut size = 0i64;
        if GetFileSizeEx(h, &mut size) == 0 { failed(EBADF, -1) } else { size }
    }
}

/// What has been written through a descriptor is on the disk when this
/// comes back.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _commit(descriptor: i32) -> i32 {
    unsafe {
        let h = handle_for(descriptor);
        if h.is_null() {
            return failed(EBADF, -1);
        }
        if FlushFileBuffers(h) == 0 { failed(EBADF, -1) } else { 0 }
    }
}

/// Makes the file behind a descriptor a given length: cut short, or
/// longer with zeros. Where the descriptor was reading or writing stays
/// where it was.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _chsize(descriptor: i32, size: i32) -> i32 {
    unsafe {
        let h = handle_for(descriptor);
        if h.is_null() {
            return failed(EBADF, -1);
        }
        if size < 0 {
            return failed(EINVAL, -1);
        }
        let mut was = 0i64;
        if SetFilePointerEx(h, 0, &mut was, 1) == 0
            || SetFilePointerEx(h, size as i64, core::ptr::null_mut(), 0) == 0
        {
            return failed(EBADF, -1);
        }
        let done = SetEndOfFile(h) != 0;
        let why = GetLastError();
        SetFilePointerEx(h, was, core::ptr::null_mut(), 0);
        if done { 0 } else { failed(errno_for(why), -1) }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _get_osfhandle(descriptor: i32) -> isize {
    unsafe {
        match handle_for(descriptor) {
            h if !h.is_null() => h as isize,
            _ if flags_of(descriptor) & OPEN != 0 => NO_HANDLE as isize,
            _ => failed(EBADF, -1),
        }
    }
}

/// The handle is the descriptor's from now on, and is closed with it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _open_osfhandle(handle: isize, flags: i32) -> i32 {
    unsafe {
        if kind(handle as usize).is_none() {
            return failed(EBADF, -1);
        }
        // Text only where it is asked for, unlike the opens.
        let text = if flags & O_TEXT != 0 { TEXT } else { 0 };
        let d = descriptor_for(handle as *mut c_void, as_flags(flags) & !TEXT | text);
        if d < 0 { failed(EMFILE, -1) } else { d }
    }
}

/// A console, or another device. What was here said it of the first three
/// whatever they were.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _isatty(descriptor: i32) -> i32 {
    unsafe { is_console(descriptor) as i32 * 0x40 }
}

/// Text and binary are the same thing here - nothing translates a line
/// ending on the way through. Which was asked for is kept, for a child,
/// and the answer is what it was before.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _setmode(descriptor: i32, mode: i32) -> i32 {
    if flags_of(descriptor) & OPEN == 0 {
        return unsafe { failed(EBADF, -1) };
    }
    let flags = &FLAGS[descriptor as usize];
    let before = match mode {
        O_BINARY => flags.fetch_and(!TEXT, Ordering::AcqRel),
        O_TEXT => flags.fetch_or(TEXT, Ordering::AcqRel),
        _ => return unsafe { failed(EINVAL, -1) },
    };
    if before & TEXT != 0 { O_TEXT } else { O_BINARY }
}

/// Another handle on what one names, for a child to have as well.
unsafe fn duplicate(handle: *mut c_void) -> Option<*mut c_void> {
    unsafe {
        const SAME_ACCESS: u32 = 2;
        let mut copy = core::ptr::null_mut();
        (DuplicateHandle(GetCurrentProcess(), handle, GetCurrentProcess(), &mut copy, 0, 1, SAME_ACCESS) != 0)
            .then_some(copy)
    }
}

/// A duplicate, so the two descriptors are independent - which is what
/// `dup` means. The second is for a child, whatever the first was.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _dup(descriptor: i32) -> i32 {
    unsafe {
        let h = handle_for(descriptor);
        if h.is_null() {
            return failed(EBADF, -1);
        }
        let Some(copy) = duplicate(h) else { return failed(errno_for(GetLastError()), -1) };
        let d = descriptor_for(copy, flags_of(descriptor) & !NO_INHERIT);
        if d < 0 {
            CloseHandle(copy);
            return failed(EMFILE, -1);
        }
        d
    }
}

/// The same at a number that is chosen, closing what was there. `cmd >
/// file` and `a | b` are both this call.
///
/// A *duplicate*, not the same handle under a second number. A program
/// redirects a pipe onto its standard output and then closes the
/// descriptor it redirected from, expecting the redirection to survive -
/// which it only does if the two descriptors hold different handles.
///
/// Zero, as Microsoft's gives, and not the number.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _dup2(from: i32, to: i32) -> i32 {
    unsafe {
        let h = handle_for(from);
        if h.is_null() || to < 0 || to as usize >= MOST {
            return failed(EBADF, -1);
        }
        if from == to {
            return 0;
        }
        let Some(copy) = duplicate(h) else { return failed(errno_for(GetLastError()), -1) };
        if flags_of(to) & OPEN != 0 {
            _close(to);
        }
        FLAGS[to as usize].store(flags_of(from) & !NO_INHERIT, Ordering::Release);
        point(to as usize, copy);
        // And the stream that reads through that descriptor is a console
        // or stops being one: the write path picks `WriteConsole` or
        // `WriteFile` by that.
        if (0..=2).contains(&to) {
            let f = standard_streams().add(to as usize);
            (*f).flag = (*f).flag & !FLAG_CONSOLE | if is_console(to) { FLAG_CONSOLE } else { 0 };
            (*f).charbuf = -1;
            (*f).cnt = 0;
        }
        0
    }
}

/// Each end gets a descriptor, and a child has both unless O_NOINHERIT
/// says otherwise.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _pipe(fds: *mut i32, size: u32, mode: i32) -> i32 {
    unsafe {
        if fds.is_null() {
            return failed(EINVAL, -1);
        }
        let mut read_end = core::ptr::null_mut();
        let mut write_end = core::ptr::null_mut();
        let security = inherited(mode & O_NOINHERIT == 0);
        if CreatePipe(&mut read_end, &mut write_end, &raw const security as *mut c_void, size) == 0 {
            return failed(errno_for(GetLastError()), -1);
        }
        let r = descriptor_for(read_end, as_flags(mode));
        let w = descriptor_for(write_end, as_flags(mode));
        if r < 0 || w < 0 {
            if r >= 0 { _close(r); } else { CloseHandle(read_end); }
            CloseHandle(write_end);
            return failed(EMFILE, -1);
        }
        *fds = r;
        *fds.add(1) = w;
        0
    }
}

// ---- starting a program ----------------------------------------------------

/// Memory that grows, from this library's heap. False from `put` once
/// there was none to be had.
struct Bytes {
    at: *mut u8,
    len: usize,
    room: usize,
}

impl Bytes {
    const fn new() -> Bytes {
        Bytes { at: core::ptr::null_mut(), len: 0, room: 0 }
    }

    unsafe fn put(&mut self, from: *const u8, n: usize) -> bool {
        unsafe {
            if self.len + n > self.room {
                let room = (self.len + n).next_power_of_two().max(256);
                let to = realloc(self.at as *mut c_void, room) as *mut u8;
                if to.is_null() {
                    return false;
                }
                (self.at, self.room) = (to, room);
            }
            memcpy(self.at.add(self.len), from, n);
            self.len += n;
            true
        }
    }

    unsafe fn slice(&mut self, from: &[u8]) -> bool {
        unsafe { self.put(from.as_ptr(), from.len()) }
    }
}

impl Drop for Bytes {
    fn drop(&mut self) {
        unsafe { free(self.at as *mut c_void) };
    }
}

/// The record of what descriptors there are, for the next runtime: up to
/// the last that is open. `none` leaves out the first three, for a child
/// on no console.
unsafe fn record(out: &mut Bytes, none: bool) -> bool {
    unsafe {
        table();
        // STARTUPINFO says how long it is in sixteen bits.
        const _: () = assert!(4 + 9 * MOST <= 0xFFFF);
        let count = (0..MOST).rev().find(|&i| FLAGS[i].load(Ordering::Acquire) != 0).map_or(0, |i| i + 1);
        let told = |i: usize| {
            let flags = FLAGS[i].load(Ordering::Acquire);
            if flags & (OPEN | NO_INHERIT) == OPEN && !(none && i < 3) {
                (flags, HANDLES[i].load(Ordering::Acquire))
            } else {
                (0, usize::MAX)
            }
        };
        out.slice(&(count as u32).to_le_bytes())
            && (0..count).all(|i| out.slice(&[told(i).0]))
            && (0..count).all(|i| out.slice(&told(i).1.to_le_bytes()))
    }
}

/// `_spawnve`. The words are joined with a space between them and nothing
/// more, as Microsoft's does: a program that has a space in one quotes it
/// itself, and one quoted again would come apart.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _spawnve(
    mode: i32, path: *const u8, argv: *const *const u8, env: *const *const u8,
) -> isize {
    unsafe {
        const P_WAIT: i32 = 0;
        const P_OVERLAY: i32 = 2;
        const P_DETACH: i32 = 4;
        if path.is_null() || argv.is_null() || !(P_WAIT..=P_DETACH).contains(&mode) {
            return failed(EINVAL, -1);
        }
        let (mut line, mut block, mut files) = (Bytes::new(), Bytes::new(), Bytes::new());
        let mut whole = true;
        let mut i = 0;
        while !(*argv.add(i)).is_null() {
            let word = *argv.add(i);
            whole &= (i == 0 || line.slice(b" ")) && line.put(word, len(word));
            i += 1;
        }
        whole &= line.slice(b"\0");
        if !env.is_null() {
            let mut i = 0;
            while !(*env.add(i)).is_null() {
                let entry = *env.add(i);
                whole &= block.put(entry, len(entry) + 1);
                i += 1;
            }
            // One zero ends it, and an empty one is two.
            whole &= block.slice(if i == 0 { b"\0\0" } else { b"\0" });
        }
        whole &= record(&mut files, mode == P_DETACH);
        if !whole {
            return failed(ENOMEM, -1);
        }

        let mut startup = [0u64; 13];
        startup[0] = 104;
        startup[8] = (files.len as u64) << 16;
        startup[9] = files.at as u64;
        let mut info = ProcessInformation {
            process: core::ptr::null_mut(),
            thread: core::ptr::null_mut(),
            process_id: 0,
            thread_id: 0,
        };
        const DETACHED_PROCESS: u32 = 8;
        let mut start = |path: *const u8| {
            CreateProcessA(
                path, line.at, core::ptr::null_mut(), core::ptr::null_mut(),
                1, if mode == P_DETACH { DETACHED_PROCESS } else { 0 },
                if env.is_null() { core::ptr::null_mut() } else { block.at as *mut c_void }, core::ptr::null(),
                startup.as_mut_ptr() as *mut c_void, &mut info,
            ) != 0
        };
        // A name with no extension is tried with those of a program.
        let n = len(path);
        let last = (0..n).rev().take_while(|&i| !matches!(*path.add(i), b'\\' | b'/')).any(|i| *path.add(i) == b'.');
        let mut started = start(path);
        if !started && !last {
            for extension in [b".com\0", b".exe\0"] {
                let mut name = Bytes::new();
                if !name.put(path, n) || !name.slice(extension) {
                    return failed(ENOMEM, -1);
                }
                started = started || start(name.at);
            }
        }
        if !started {
            let why = GetLastError();
            return failed(if why == 193 { ENOEXEC } else { errno_for(why) }, -1);
        }

        CloseHandle(info.thread);
        match mode {
            P_WAIT => {
                WaitForSingleObject(info.process, 0xFFFF_FFFF);
                let mut code = 0u32;
                GetExitCodeProcess(info.process, &mut code);
                CloseHandle(info.process);
                code as i32 as isize
            }
            // The new program instead of this one.
            P_OVERLAY => _exit(0),
            P_DETACH => {
                CloseHandle(info.process);
                0
            }
            // The process's handle, which the caller closes (or `_cwait`s
            // on).
            _ => info.process as isize,
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _spawnv(mode: i32, path: *const u8, argv: *const *const u8) -> isize {
    unsafe { _spawnve(mode, path, argv, core::ptr::null()) }
}
