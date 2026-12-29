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
//! - open files, pipe ends, sockets, file mappings and the console, in the
//!   kernel's tables (`SYS_HANDLE`, kernel/src/handles.rs), which hold their
//!   flags too and give a child what is marked for it;
//! - events, mutexes, semaphores and waitable timers (sync.rs), completion
//!   ports (iocp.rs), threads and processes (here), each a table of handles
//!   naming a table of objects, with a count of handles on each object.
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
//! - A narrower access for the duplicate of one of the second lot. They
//!   carry no access of their own; a duplicate has its source's whatever is
//!   asked, as DUPLICATE_SAME_ACCESS asks.

use super::*;
use core::sync::atomic::AtomicU64;

const ERROR_NOT_SUPPORTED: u32 = 50;
const ERROR_NOT_ENOUGH_MEMORY: u32 = 8;

const DUPLICATE_CLOSE_SOURCE: u32 = 1;
const DUPLICATE_SAME_ACCESS: u32 = 2;

pub const HANDLE_FLAG_INHERIT: u32 = 0x1;
pub const HANDLE_FLAG_PROTECT_FROM_CLOSE: u32 = 0x2;

// ---- the kernel's ----------------------------------------------------

const SYS_HANDLE: u64 = 112;
/// In the high half of an answer that is an error (`kernel/src/vm.rs`).
const FAILED: u64 = 0xFFFF_FFFF_0000_0000;
const OP_CLOSE: u64 = 0;
const OP_FLAGS: u64 = 1;
const OP_SET_FLAGS: u64 = 2;
const OP_DUPLICATE: u64 = 3;
const OP_ABOUT: u64 = 4;
const OP_CONSOLE: u64 = 5;

fn kernel(op: u64, a: u64, b: u64) -> Result<u64, u32> {
    let answer = unsafe { call(SYS_HANDLE, op, a, b) };
    if answer & FAILED == FAILED { Err(answer as u32) } else { Ok(answer) }
}

/// Whether a number is one the kernel's tables would have, open or not.
fn is_kernels(handle: Handle) -> bool {
    let h = handle as usize;
    is_file(handle)
        || matches!(h & 0xFF00_0000, crate::mem::MAPPING_MARK | CONSOLE_MARK | PIPE_MARK)
        || h & 0xFFFF_0000 == SOCKET_MARK
}

/// What it is asked for another handle with.
#[repr(C)]
struct Duplicate {
    from: u64,
    source: u64,
    to: u64,
    access: u32,
    options: u32,
}

/// Closes one of the kernel's. The error it says no with is the thread's.
pub fn close_kernels(handle: Handle) -> bool {
    kernel(OP_CLOSE, handle as u64, 0).map_err(set_error).is_ok()
}

/// A second one on a file of this library's own, which it closes itself.
pub fn second(file: u64) -> Option<u64> {
    let ask = Duplicate { from: u64::MAX, source: file, to: u64::MAX, access: 0, options: DUPLICATE_SAME_ACCESS };
    kernel(OP_DUPLICATE, &raw const ask as u64, 0).ok()
}

/// Marks a new handle for a child, where a SECURITY_ATTRIBUTES says so:
/// the last of its three fields.
pub unsafe fn apply_security(handle: Handle, security: *const c_void) {
    if !security.is_null() && unsafe { (security as *const i32).add(4).read_unaligned() } != 0 {
        set_flags(handle, HANDLE_FLAG_INHERIT);
    }
}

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
// Its handles are the kernel's, and say in the two bits above the lowest
// two which side they are on: 1 is input, and 2 or 3 output. Every program
// that is given the console starts with one for each standard handle, and
// `CreateFile("CONOUT$")`, `("CONIN$")` and `("CON")` make more.

pub const CONSOLE_MARK: usize = 0x4400_0000;
pub const CONSOLE_INPUT: u32 = 1;
pub const CONSOLE_OUTPUT: u32 = 2;

/// A new handle on the console's input or its output.
pub fn console_handle(which: u32) -> Handle {
    match kernel(OP_CONSOLE, which as u64, 0) {
        Ok(h) => h as usize as Handle,
        Err(code) => {
            set_error(code);
            core::ptr::null_mut()
        }
    }
}

/// Which side of the console an open handle is on: CONSOLE_INPUT for
/// input, CONSOLE_OUTPUT for output, None for anything else.
pub fn console_of(handle: Handle) -> Option<u32> {
    let h = handle as usize;
    if h & !0x00FF_FFFF != CONSOLE_MARK || kernel(OP_ABOUT, h as u64, 0).is_err() {
        return None;
    }
    Some(if h >> 2 & 3 == CONSOLE_INPUT as usize { CONSOLE_INPUT } else { CONSOLE_OUTPUT })
}

/// What to read for a handle, in the kernel's words: the console's input is
/// read as number 0. None for the console's output, which cannot be read,
/// and for no handle at all.
pub fn to_read(handle: Handle) -> Option<Handle> {
    let handle = meant(handle);
    if (handle as usize) & !0x00FF_FFFF != CONSOLE_MARK {
        return (!handle.is_null()).then_some(handle);
    }
    (console_of(handle)? == CONSOLE_INPUT).then_some(core::ptr::null_mut())
}

/// The handle a call to read or write means. STD_OUTPUT_HANDLE and the
/// other two will do for one, as on Windows: some programs pass them where
/// a handle goes.
pub fn meant(handle: Handle) -> Handle {
    match handle as isize {
        -12..=-10 => crate::process::GetStdHandle(handle as usize as u32),
        _ => handle,
    }
}

// ---- kinds -------------------------------------------------------------

/// The kernel's marks for the handles it hands out that are not files.
const PIPE_MARK: usize = 0x5000_0000;
const SOCKET_MARK: usize = 0x6000_0000;
pub const AUDIO_MARK: usize = 0x6800_0000;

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
    if is_kernels(handle) {
        // The kinds by the kernel's numbers for them.
        return Some(match kernel(OP_ABOUT, h as u64, 0).ok()? as u32 {
            1 => Kind::File,
            2 => Kind::Mapping,
            3 => Kind::Pipe,
            4 => Kind::Socket,
            _ => Kind::Console,
        });
    }
    match h & 0xFF00_0000 {
        THREAD_MARK => thread_entry(handle).map(|_| Kind::Thread),
        AUDIO_MARK => (h == AUDIO_MARK).then_some(Kind::Audio),
        _ if crate::sync::is_open(handle) => Some(Kind::Sync),
        _ if crate::iocp::is_open(handle) => Some(Kind::Port),
        _ => None,
    }
}

// ---- the flags -------------------------------------------------------
//
// HANDLE_FLAG_INHERIT and HANDLE_FLAG_PROTECT_FROM_CLOSE. The kernel keeps
// those of its own handles. For the others they are here by number - most
// have neither, so only those with one are written down. A handle closed
// takes its flags with it, so a later handle given the same number starts
// clean.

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
    if is_kernels(handle) {
        return kernel(OP_FLAGS, handle as u64, 0).unwrap_or(0) as u32;
    }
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
    if is_kernels(handle) {
        let both = ((HANDLE_FLAG_INHERIT | HANDLE_FLAG_PROTECT_FROM_CLOSE) as u64) << 32;
        return kernel(OP_SET_FLAGS, handle as u64, both | bits as u64).is_ok();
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

/// Whether a handle in a child's list is one the child cannot have yet: an
/// event, say, which is this process's alone. It is said in the log, and
/// the rest of the list goes over. Error 87 for one not marked for it, as
/// the kernel gives for its own.
pub fn stays(handle: Handle) -> Result<bool, u32> {
    if is_kernels(handle) {
        return Ok(false);
    }
    let kind = kind_of(handle).ok_or(crate::ERROR_INVALID_PARAMETER)?;
    if flags_of(handle) & HANDLE_FLAG_INHERIT == 0 {
        return Err(crate::ERROR_INVALID_PARAMETER);
    }
    say_it_stays(handle, kind);
    Ok(true)
}

fn say_it_stays(handle: Handle, kind: Kind) {
    crate::files::report(false, |l| {
        use core::fmt::Write;
        let _ = l.write_str("CreateProcess: handle ");
        l.handle(handle);
        let _ = write!(l, " is marked for the child, which is not given it: {:?}s are not shared yet", kind);
    });
}

/// Says the same of every one that is marked.
pub fn say_what_stays() {
    if FLAG_COUNT.load(Ordering::Acquire) == 0 {
        return;
    }
    for i in 0..FLAGGED {
        let handle = FLAG_HANDLES[i].load(Ordering::Relaxed) as usize as Handle;
        if FLAG_BITS[i].load(Ordering::Relaxed) & HANDLE_FLAG_INHERIT != 0 {
            if let Some(kind) = kind_of(handle) {
                say_it_stays(handle, kind);
            }
        }
    }
}

/// Forgets a closed handle's flags. The kernel does for its own.
pub fn forget_flags(handle: Handle) {
    if !handle.is_null() && !is_kernels(handle) && FLAG_COUNT.load(Ordering::Acquire) != 0 {
        set_flags(handle, 0);
    }
}

/// Whether `CloseHandle` must refuse a handle that is not the kernel's,
/// which refuses to close one itself.
pub fn protected(handle: Handle) -> bool {
    !is_kernels(handle) && flags_of(handle) & HANDLE_FLAG_PROTECT_FROM_CLOSE != 0
}

// ---- closing, for CloseHandle ------------------------------------------

/// Closes a thread or process handle. None for a handle of
/// another kind; otherwise whether it was open.
pub fn close_own(handle: Handle) -> Option<bool> {
    let h = handle as usize;
    match h & 0xFF00_0000 {
        THREAD_MARK => Some(close_thread(handle)),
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
        Kind::File | Kind::Pipe | Kind::Socket | Kind::Mapping | Kind::Console => {
            // What was asked for in the words the kernel has for that kind.
            // All there is to be had is what the first has.
            const MAXIMUM_ALLOWED: u32 = 0x0200_0000;
            let access = access.filter(|a| a & MAXIMUM_ALLOWED == 0).map(|a| match kind {
                Kind::File => crate::files::kernel_access(a, false),
                Kind::Pipe => crate::pipes::kernel_access(a),
                Kind::Mapping => crate::section::specific(a),
                _ => a,
            });
            let ask = Duplicate {
                from: u64::MAX, source: h as u64, to: u64::MAX,
                access: access.unwrap_or(0),
                options: if access.is_none() { DUPLICATE_SAME_ACCESS } else { 0 },
            };
            let made = kernel(OP_DUPLICATE, &raw const ask as u64, 0)? as usize as Handle;
            match kind {
                Kind::File => crate::files::copy_handle_name(source, made),
                Kind::Mapping => {
                    if let Err(code) = crate::mem::duplicated(source, made) {
                        close_kernels(made);
                        return Err(code);
                    }
                }
                _ => {}
            }
            made
        }
        Kind::Audio => return Err(ERROR_NOT_SUPPORTED),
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
/// A child started with handles inherited is given what is marked, of the
/// kernel's kinds. For any other the mark is kept and reported, and the log
/// says that it was not passed on (`CreateProcessW`).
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
