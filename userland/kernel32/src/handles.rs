//! Handles as objects: what kind of thing a handle names, a second
//! handle on the same thing, and the two flags a handle carries.
//!
//! A handle here is a number with a mark in its high byte saying what
//! kind of thing it names, and each kind keeps its own table. Those made
//! here count in fours, as Windows' do: a program keeps something of its
//! own in the low two bits, and the lowest of an event's in an OVERLAPPED
//! says that no completion port is to be told. An odd event was told to
//! its neighbour. What makes
//! a handle a handle rather than an object's name is that two of them can
//! name one object and be closed independently: the object lives until
//! the last one goes. Every kind does that now -
//!
//! - open files, pipe ends, sockets and file mappings, in the kernel's
//!   tables (`SYS_FCTL` 3, `SYS_CLONE`);
//! - events, mutexes, semaphores and waitable timers (sync.rs), completion
//!   ports (iocp.rs), threads and processes (here) and console handles
//!   (here), each a table of handles naming a table of objects, with a
//!   count of handles on each object.
//!
//! `DuplicateHandle` handed most of these back as the same number, so
//! closing the "duplicate" closed the original (MISTAKES.md, 2026-12-24).
//!
//! What is not offered, and fails rather than pretends:
//!
//! - Another process's handles, either side. A process handle that names
//!   another process is ERROR_NOT_SUPPORTED; anything that is not a
//!   process handle at all is ERROR_INVALID_HANDLE.
//! - The sound device, which is one handle by design (the kernel's
//!   `AUDIO_MARK`): ERROR_NOT_SUPPORTED.
//! - A directory search, a heap, a module or a window, which are not
//!   kernel objects on Windows either: ERROR_INVALID_HANDLE.
//! - A narrower access for the duplicate, but for a file mapping's. No
//!   other handle here carries access of its own apart from a file's,
//!   which is its open's; a duplicate has its source's access whatever is
//!   asked, as DUPLICATE_SAME_ACCESS asks.

use super::*;
use core::sync::atomic::AtomicU64;

const ERROR_NOT_SUPPORTED: u32 = 50;
const ERROR_NOT_ENOUGH_MEMORY: u32 = 8;

const DUPLICATE_CLOSE_SOURCE: u32 = 1;
const DUPLICATE_SAME_ACCESS: u32 = 2;

pub const HANDLE_FLAG_INHERIT: u32 = 0x1;
pub const HANDLE_FLAG_PROTECT_FROM_CLOSE: u32 = 0x2;

// ---- threads and processes -------------------------------------------
//
// A thread, or a process - which here is its first thread - is the
// kernel's number for that thread, twenty-four bits. The handle was that
// number under a mark, so every handle on one thread was the same number
// and closing one closed nothing (a thread holds nothing a handle could
// release), which made a closed handle still work and a duplicate
// indistinguishable from its original. Now a handle is a place in this
// table, which holds the thread's number and whether the handle is to
// the thread or to its process.

const THREAD_MARK: usize = 0x5400_0000;
const THREAD_HANDLES: usize = 4096;
const IN_USE: u64 = 1 << 63;
const PROCESS: u64 = 1 << 32;

static THREAD_TABLE: [AtomicU64; THREAD_HANDLES] = [const { AtomicU64::new(0) }; THREAD_HANDLES];

fn new_thread_entry(entry: u64) -> Handle {
    for (i, e) in THREAD_TABLE.iter().enumerate() {
        if e.compare_exchange(0, entry, Ordering::AcqRel, Ordering::Relaxed).is_ok() {
            return (THREAD_MARK | i << 2) as Handle;
        }
    }
    set_error(ERROR_NOT_ENOUGH_MEMORY);
    core::ptr::null_mut()
}

/// A new handle to a kernel thread.
pub fn thread_handle(which: u64) -> Handle {
    new_thread_entry(IN_USE | (which & 0x00FF_FFFF))
}

/// A new handle to the process whose first thread that is.
pub fn process_handle(which: u64) -> Handle {
    new_thread_entry(IN_USE | PROCESS | (which & 0x00FF_FFFF))
}

/// Whether some open handle here is to that thread, and not to a process.
/// A finished thread can still be opened while one is.
pub fn thread_is_held(which: u64) -> bool {
    THREAD_TABLE.iter().any(|e| e.load(Ordering::Acquire) == IN_USE | (which & 0x00FF_FFFF))
}

fn thread_entry(handle: Handle) -> Option<u64> {
    let h = handle as usize;
    if h & 0xFF00_0000 != THREAD_MARK {
        return None;
    }
    let e = THREAD_TABLE.get((h & 0x00FF_FFFF) >> 2)?.load(Ordering::Acquire);
    (e & IN_USE != 0).then_some(e)
}

/// The kernel thread behind a thread or process handle, or None if it is
/// not an open one. The pseudo-handles for this thread and this process
/// are not: they mean "me", and the callers that accept them say so.
pub fn thread_of(handle: Handle) -> Option<u64> {
    thread_entry(handle).map(|e| e & 0x00FF_FFFF)
}

/// The same for a handle to a process, and only a process.
pub fn process_of(handle: Handle) -> Option<u64> {
    thread_entry(handle).filter(|e| e & PROCESS != 0).map(|e| e & 0x00FF_FFFF)
}

fn close_thread(handle: Handle) -> bool {
    let h = handle as usize;
    match THREAD_TABLE.get((h & 0x00FF_FFFF) >> 2) {
        Some(e) if h & 0xFF00_0000 == THREAD_MARK => e.swap(0, Ordering::AcqRel) & IN_USE != 0,
        _ => false,
    }
}

// ---- the console -----------------------------------------------------
//
// Standard output and error are 1 and 2 and input is 0, as they always
// were here; those three stand for the console and are never really
// closed. `CreateFile("CONOUT$")`, `("CONIN$")` and `("CON")`, and a
// duplicate of any console handle, are handles of their own in this
// table, which close.

pub const CONSOLE_MARK: usize = 0x4400_0000;
const CONSOLE_HANDLES: usize = 256;
pub const CONSOLE_INPUT: u32 = 1;
pub const CONSOLE_OUTPUT: u32 = 2;

static CONSOLE_TABLE: [AtomicU32; CONSOLE_HANDLES] = [const { AtomicU32::new(0) }; CONSOLE_HANDLES];

/// A new handle on the console's input or its output.
pub fn console_handle(which: u32) -> Handle {
    for (i, e) in CONSOLE_TABLE.iter().enumerate() {
        if e.compare_exchange(0, which, Ordering::AcqRel, Ordering::Relaxed).is_ok() {
            return (CONSOLE_MARK | i << 2) as Handle;
        }
    }
    set_error(ERROR_NOT_ENOUGH_MEMORY);
    core::ptr::null_mut()
}

/// Which side of the console a handle is on: CONSOLE_INPUT for input,
/// CONSOLE_OUTPUT for output, None for anything else. The standard
/// handles' own numbers count - 0 (input here), 1 and 2, and the
/// STD_*_HANDLE values some programs pass where a handle goes.
pub fn console_of(handle: Handle) -> Option<u32> {
    let h = handle as usize;
    match handle as isize {
        0 | -10 => return Some(CONSOLE_INPUT),
        1 | 2 | -11 | -12 => return Some(CONSOLE_OUTPUT),
        _ => {}
    }
    if h & 0xFF00_0000 != CONSOLE_MARK {
        return None;
    }
    match CONSOLE_TABLE.get((h & 0x00FF_FFFF) >> 2)?.load(Ordering::Acquire) {
        0 => None,
        k => Some(k),
    }
}

fn close_console(handle: Handle) -> bool {
    let h = handle as usize;
    match CONSOLE_TABLE.get((h & 0x00FF_FFFF) >> 2) {
        Some(e) if h & 0xFF00_0000 == CONSOLE_MARK => e.swap(0, Ordering::AcqRel) != 0,
        _ => false,
    }
}

// ---- kinds -------------------------------------------------------------

/// The kernel's marks for the handles it hands out that are not files.
const PIPE_MARK: usize = 0x5000_0000;
const SOCKET_MARK: usize = 0x6000_0000;
pub const AUDIO_MARK: usize = 0x6800_0000;
const SYS_SOCKREADY: u64 = 53;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    File,
    Pipe,
    Socket,
    Audio,
    Mapping,
    Sync,
    Thread,
    Port,
    Console,
}

/// What an open handle names, or None for a number that is not one of
/// this process's open handles. Pseudo-handles are not handles here.
pub fn kind_of(handle: Handle) -> Option<Kind> {
    let h = handle as usize;
    if handle as isize == 1 || handle as isize == 2 {
        return Some(Kind::Console);
    }
    if is_file(handle) {
        return crate::files::file_access(handle).map(|_| Kind::File);
    }
    match h & 0xFF00_0000 {
        THREAD_MARK => thread_entry(handle).map(|_| Kind::Thread),
        CONSOLE_MARK => console_of(handle).map(|_| Kind::Console),
        PIPE_MARK => crate::pipes::is_open(handle).then_some(Kind::Pipe),
        AUDIO_MARK => (h == AUDIO_MARK).then_some(Kind::Audio),
        crate::mem::MAPPING_MARK => crate::mem::mapping_open(handle).then_some(Kind::Mapping),
        _ if h & 0xFFFF_0000 == SOCKET_MARK => {
            (unsafe { call(SYS_SOCKREADY, h as u64, 0, 0) } >> 63 == 1).then_some(Kind::Socket)
        }
        _ if crate::sync::is_open(handle) => Some(Kind::Sync),
        _ if crate::iocp::is_open(handle) => Some(Kind::Port),
        _ => None,
    }
}

// ---- the flags -------------------------------------------------------
//
// HANDLE_FLAG_INHERIT and HANDLE_FLAG_PROTECT_FROM_CLOSE, by handle
// number, for every kind - most handles have neither, so only those with
// one are written down. A handle closed takes its flags with it, so a
// later handle given the same number starts clean.

const FLAGGED: usize = 256;
static FLAG_HANDLES: [AtomicU64; FLAGGED] = [const { AtomicU64::new(0) }; FLAGGED];
static FLAG_BITS: [AtomicU32; FLAGGED] = [const { AtomicU32::new(0) }; FLAGGED];
static FLAG_LOCK: AtomicU32 = AtomicU32::new(0);
/// How many handles have a flag set, so that the common case - none -
/// costs `CloseHandle` one load rather than the lock and a search.
static FLAG_COUNT: AtomicU32 = AtomicU32::new(0);

fn with_flags<T>(f: impl FnOnce() -> T) -> T {
    crate::sync::mutex_lock(&FLAG_LOCK, None);
    let r = f();
    crate::sync::mutex_unlock(&FLAG_LOCK);
    r
}

pub fn flags_of(handle: Handle) -> u32 {
    if FLAG_COUNT.load(Ordering::Acquire) == 0 {
        return 0;
    }
    with_flags(|| {
        FLAG_HANDLES
            .iter()
            .position(|e| e.load(Ordering::Relaxed) == handle as u64)
            .map_or(0, |i| FLAG_BITS[i].load(Ordering::Relaxed))
    })
}

/// Sets a handle's flags. False if there is no room to write them down.
pub fn set_flags(handle: Handle, bits: u32) -> bool {
    // What a child is given, the kernel decides, for the kind it gives.
    if is_pipe(handle) {
        crate::pipes::set_inherit(handle, bits & HANDLE_FLAG_INHERIT != 0);
    }
    with_flags(|| {
        let at = FLAG_HANDLES.iter().position(|e| e.load(Ordering::Relaxed) == handle as u64);
        match (at, bits) {
            (Some(i), 0) => {
                FLAG_HANDLES[i].store(0, Ordering::Relaxed);
                FLAG_BITS[i].store(0, Ordering::Relaxed);
                FLAG_COUNT.fetch_sub(1, Ordering::AcqRel);
                true
            }
            (Some(i), b) => {
                FLAG_BITS[i].store(b, Ordering::Relaxed);
                true
            }
            (None, 0) => true,
            (None, b) => match FLAG_HANDLES.iter().position(|e| e.load(Ordering::Relaxed) == 0) {
                Some(i) => {
                    FLAG_BITS[i].store(b, Ordering::Relaxed);
                    FLAG_HANDLES[i].store(handle as u64, Ordering::Relaxed);
                    FLAG_COUNT.fetch_add(1, Ordering::AcqRel);
                    true
                }
                None => false,
            },
        }
    })
}

/// Forgets a closed handle's flags.
pub fn forget_flags(handle: Handle) {
    if !handle.is_null() && FLAG_COUNT.load(Ordering::Acquire) != 0 {
        set_flags(handle, 0);
    }
}

/// Whether `CloseHandle` must refuse a handle.
pub fn protected(handle: Handle) -> bool {
    flags_of(handle) & HANDLE_FLAG_PROTECT_FROM_CLOSE != 0
}

// ---- closing, for CloseHandle ------------------------------------------

/// Closes a thread, process or console handle. None for a handle of
/// another kind; otherwise whether it was open.
pub fn close_own(handle: Handle) -> Option<bool> {
    let h = handle as usize;
    match h & 0xFF00_0000 {
        THREAD_MARK => Some(close_thread(handle)),
        CONSOLE_MARK => Some(close_console(handle)),
        _ => None,
    }
}

/// Whether a socket handle - which `CloseHandle` closes, as on Windows,
/// though Winsock asks for `closesocket`.
pub fn is_socket(handle: Handle) -> bool {
    (handle as usize) & 0xFFFF_0000 == SOCKET_MARK
}

// ---- duplicating -------------------------------------------------------

/// Whether a process handle is this process: the pseudo-handle, or a
/// handle opened on this process's id. Err with the reason otherwise.
fn this_process(process: Handle) -> Result<(), u32> {
    if process as isize == -1 {
        return Ok(());
    }
    match process_of(process) {
        Some(which) if which as u32 + 1 == GetCurrentProcessId() => Ok(()),
        Some(_) => Err(ERROR_NOT_SUPPORTED),
        None => Err(ERROR_INVALID_HANDLE),
    }
}

/// A second handle on what `source` names, of the same kind.
fn duplicate(kind: Kind, source: Handle, access: Option<u32>) -> Result<Handle, u32> {
    let h = source as usize;
    let made = match kind {
        Kind::File => {
            let made = unsafe { call(crate::files::SYS_FCTL, h as u64, 3, 0) };
            if crate::files::refusal(made).is_some() {
                return Err(ERROR_INVALID_HANDLE);
            }
            let made = made as usize as Handle;
            crate::files::copy_handle_name(source, made);
            made
        }
        Kind::Pipe | Kind::Socket => {
            let made = unsafe { call(SYS_CLONE, h as u64, 0, 0) };
            if made == REFUSED {
                return Err(ERROR_INVALID_HANDLE);
            }
            made as usize as Handle
        }
        Kind::Audio => return Err(ERROR_NOT_SUPPORTED),
        Kind::Mapping => crate::mem::duplicate_mapping(source, access)?,
        Kind::Sync => crate::sync::duplicate(source)?,
        Kind::Port => crate::iocp::duplicate(source)?,
        Kind::Thread => {
            let e = thread_entry(source).ok_or(ERROR_INVALID_HANDLE)?;
            let made = new_thread_entry(e);
            if made.is_null() {
                return Err(ERROR_NOT_ENOUGH_MEMORY);
            }
            made
        }
        Kind::Console => {
            let which = console_of(source).ok_or(ERROR_INVALID_HANDLE)?;
            let made = console_handle(which);
            if made.is_null() {
                return Err(ERROR_NOT_ENOUGH_MEMORY);
            }
            made
        }
    };
    // An association with a completion port belongs to the file, socket
    // or pipe, not to one number for it; a duplicate's I/O completes to
    // the same port.
    if matches!(kind, Kind::File | Kind::Pipe | Kind::Socket) {
        crate::iocp::copy_link(source, made);
    }
    Ok(made)
}

/// `DuplicateHandle`, within this process.
///
/// A real second handle for every kind of handle there is (see the top),
/// closed independently of the first. DUPLICATE_CLOSE_SOURCE closes the
/// source whether or not the duplicate could be made, as Microsoft
/// documents; a source that is not an open handle has nothing to close
/// and is ERROR_INVALID_HANDLE. bInheritHandle sets the duplicate's
/// HANDLE_FLAG_INHERIT. A null target makes nothing - the duplicate
/// could never be closed - and with DUPLICATE_CLOSE_SOURCE is a close.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn DuplicateHandle(
    source_process: Handle, source: Handle, target_process: Handle,
    target: *mut Handle, access: u32, inherit: i32, options: u32,
) -> i32 {
    let close_source = options & DUPLICATE_CLOSE_SOURCE != 0;
    let refuse = |code: u32| -> i32 {
        crate::report(false, |l| {
            use core::fmt::Write;
            let _ = l.write_str("DuplicateHandle ");
            l.handle(source);
            let _ = write!(l, " (options {:#x})", options);
            l.error(code);
        });
        set_error(code);
        0
    };
    // Another process's handle cannot be reached, so neither duplicated
    // nor closed.
    if let Err(code) = this_process(source_process) {
        return refuse(code);
    }

    // The pseudo-handle for "this thread" means whichever thread is
    // asking; its duplicate is a real handle to the thread that made it,
    // which another thread can then suspend, read or wait on. That is the
    // whole reason a program duplicates it: a garbage collector
    // registering a thread keeps the duplicate, and its stop-the-world
    // later suspends each registered thread through it. Handed back
    // unchanged, every thread's "own handle" was -2, and the collector's
    // SuspendThread on another thread suspended the collector itself -
    // IL2CPP's Boehm collector did exactly that in Monsters & Memories
    // and never woke. The pseudo-handle for this process likewise gives a
    // real handle to this process. Neither is closed by
    // DUPLICATE_CLOSE_SOURCE: a pseudo-handle is not a handle.
    let pseudo = match source as isize {
        -2 => Some(false),
        -1 => Some(true),
        _ => None,
    };
    let kind = match pseudo {
        Some(_) => None,
        None => match kind_of(source) {
            Some(k) => Some(k),
            None => return refuse(ERROR_INVALID_HANDLE),
        },
    };
    if close_source && kind.is_some() && protected(source) {
        // CloseHandle would refuse it, and so does this, before anything
        // is made.
        return refuse(ERROR_INVALID_HANDLE);
    }
    let finish_close = || {
        if close_source && kind.is_some() {
            CloseHandle(source);
        }
    };
    // No target process at all is allowed with DUPLICATE_CLOSE_SOURCE,
    // and is then only the close.
    if target_process.is_null() && close_source {
        finish_close();
        return 1;
    }
    if let Err(code) = this_process(target_process) {
        finish_close();
        return refuse(code);
    }
    if target.is_null() {
        finish_close();
        return 1;
    }
    let made = match (pseudo, kind) {
        (Some(false), _) => {
            let h = thread_handle(GetCurrentThreadId() as u64 - 1);
            if h.is_null() { Err(ERROR_NOT_ENOUGH_MEMORY) } else { Ok(h) }
        }
        (Some(true), _) => {
            let h = process_handle(GetCurrentProcessId() as u64 - 1);
            if h.is_null() { Err(ERROR_NOT_ENOUGH_MEMORY) } else { Ok(h) }
        }
        (None, Some(k)) => duplicate(k, source, (options & DUPLICATE_SAME_ACCESS == 0).then_some(access)),
        (None, None) => Err(ERROR_INVALID_HANDLE),
    };
    let made = match made {
        Ok(h) => h,
        Err(code) => {
            finish_close();
            return refuse(code);
        }
    };
    if inherit != 0 && !set_flags(made, HANDLE_FLAG_INHERIT) {
        CloseHandle(made);
        finish_close();
        return refuse(ERROR_NOT_ENOUGH_MEMORY);
    }
    finish_close();
    unsafe { *target = made };
    1
}

/// The flags `SetHandleInformation` set: HANDLE_FLAG_INHERIT and
/// HANDLE_FLAG_PROTECT_FROM_CLOSE. ERROR_INVALID_HANDLE for anything that
/// is not an open handle - null, a pseudo-handle, a closed one.
///
/// A child is given the pipes marked for it, and its standard handles
/// (CreateProcessA). For any other kind the mark is kept and reported and
/// nothing more.
#[unsafe(no_mangle)]
pub extern "win64" fn GetHandleInformation(handle: Handle, flags: *mut u32) -> i32 {
    if kind_of(handle).is_none() {
        set_error(ERROR_INVALID_HANDLE);
        return 0;
    }
    if flags.is_null() {
        set_error(crate::ERROR_INVALID_PARAMETER);
        return 0;
    }
    unsafe { flags.write_unaligned(flags_of(handle)) };
    1
}

/// Changes the flags `mask` names to what `flags` says. It used to
/// answer yes to anything and keep nothing.
#[unsafe(no_mangle)]
pub extern "win64" fn SetHandleInformation(handle: Handle, mask: u32, flags: u32) -> i32 {
    if kind_of(handle).is_none() {
        set_error(ERROR_INVALID_HANDLE);
        return 0;
    }
    const KNOWN: u32 = HANDLE_FLAG_INHERIT | HANDLE_FLAG_PROTECT_FROM_CLOSE;
    if mask & !KNOWN != 0 {
        set_error(crate::ERROR_INVALID_PARAMETER);
        return 0;
    }
    let now = (flags_of(handle) & !mask) | (flags & mask);
    if !set_flags(handle, now) {
        set_error(ERROR_NOT_ENOUGH_MEMORY);
        return 0;
    }
    1
}
