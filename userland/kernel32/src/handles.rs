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
//! - open files, pipe ends, sockets, file mappings, the console, processes
//!   and threads, in the kernel's tables (`SYS_HANDLE`,
//!   kernel/src/handles.rs), which hold their flags too and give a child
//!   what is marked for it;
//! - events, semaphores and mutexes, in the program's own until another
//!   program is given one, and from then on in the kernel's (sync.rs);
//! - waitable timers (sync.rs) and completion ports (iocp.rs), each a table
//!   of handles naming a table of objects, with a count of handles on each
//!   object.
//!
//! `DuplicateHandle` handed most of these back as the same number, so
//! closing the "duplicate" closed the original (MISTAKES.md, 2026-12-24).
//!
//! What is not offered, and fails rather than pretends:
//!
//! - Another process's timers and ports, or one of this process's for
//!   another: ERROR_NOT_SUPPORTED, for those are not the kernel's.
//! - A stream to the sound device, whose end nothing counts (the kernel's
//!   `AUDIO_MARK`): ERROR_NOT_SUPPORTED.
//! - A directory search, a heap, a module or a window, which are not
//!   kernel objects on Windows either: ERROR_INVALID_HANDLE.
//! - A narrower access for the duplicate of a completion port. They carry
//!   no access of their own; a duplicate has its source's whatever is asked,
//!   as DUPLICATE_SAME_ACCESS asks.

use super::*;
use core::sync::atomic::AtomicU64;

const ERROR_NOT_SUPPORTED: u32 = 50;
const ERROR_NOT_ENOUGH_MEMORY: u32 = 8;

const DUPLICATE_CLOSE_SOURCE: u32 = 1;
const DUPLICATE_SAME_ACCESS: u32 = 2;
/// Of the kernel's own: what bInheritHandle says.
const DUPLICATE_INHERITED: u32 = 0x100;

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
const OP_SAME: u64 = 6;

fn kernel(op: u64, a: u64, b: u64) -> Result<u64, u32> {
    let answer = unsafe { call(SYS_HANDLE, op, a, b) };
    if answer & FAILED == FAILED { Err(answer as u32) } else { Ok(answer) }
}

/// Whether a number is one the kernel's tables would have, open or not.
fn is_kernels(handle: Handle) -> bool {
    let h = handle as usize;
    is_file(handle)
        || matches!(h & 0xFF00_0000, crate::mem::MAPPING_MARK | CONSOLE_MARK | PIPE_MARK | LIFE_MARK | JOB_MARK | TOKEN_MARK)
        || h & 0xFFFF_0000 == SOCKET_MARK
        || crate::sync::is_kernels(handle)
}

/// Whether a handle is one a process or a thread would have, open or not:
/// the two that are always this process and this thread among them.
pub fn is_task(handle: Handle) -> bool {
    matches!(handle as isize, -1 | -2) || handle as usize & !0x00FF_FFFF == LIFE_MARK
}

/// Whether a wait on it is a question for the kernel.
pub fn is_waited_there(handle: Handle) -> bool {
    is_task(handle) || handle as usize & !0x00FF_FFFF == JOB_MARK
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

/// Whether a SECURITY_ATTRIBUTES, where one is given, says that a new handle
/// is marked for a child: the last of its three fields.
pub unsafe fn inherits(security: *const c_void) -> bool {
    !security.is_null() && unsafe { (security as *const i32).add(4).read_unaligned() } != 0
}

/// Marks it if so.
pub unsafe fn apply_security(handle: Handle, security: *const c_void) {
    if unsafe { inherits(security) } {
        set_flags(handle, HANDLE_FLAG_INHERIT);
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
/// A process or a thread.
const LIFE_MARK: usize = 0x5400_0000;
const JOB_MARK: usize = 0x5500_0000;
/// A token: who a process runs as. advapi32's to make and to ask.
const TOKEN_MARK: usize = 0x5600_0000;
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
    Process,
    Thread,
    Job,
    Port,
    Console,
    Token,
}

/// What an open handle names, or None for a number that is not one of
/// this process's open handles. Pseudo-handles are not handles here.
pub fn kind_of(handle: Handle) -> Option<Kind> {
    let h = handle as usize;
    if is_kernels(handle) {
        // The kinds by the kernel's numbers for them.
        return Some(match kernel(OP_ABOUT, h as u64, 0).ok()? as u32 & 0xFF {
            1 => Kind::File,
            2 => Kind::Mapping,
            3 => Kind::Pipe,
            4 => Kind::Socket,
            5 => Kind::Console,
            6 => Kind::Process,
            7 => Kind::Thread,
            9 => Kind::Job,
            10 => Kind::Token,
            _ => Kind::Sync,
        });
    }
    match h & 0xFF00_0000 {
        AUDIO_MARK => Some(Kind::Audio),
        _ if crate::sync::is_open(handle) => Some(Kind::Sync),
        _ if crate::iocp::is_open(handle) => Some(Kind::Port),
        _ => None,
    }
}

/// Of an event and what is like it: which it is, in sync.rs's kinds, and
/// what the handle allows. None for any other.
pub fn sync_kind(handle: Handle) -> Option<(u32, u32)> {
    if !is_kernels(handle) {
        return crate::sync::about(handle);
    }
    let about = kernel(OP_ABOUT, handle as u64, 0).ok()?;
    let sort = about as u32 >> 8 & 0xFF;
    (sort != 0).then_some((sort, (about >> 32) as u32))
}

/// What a handle of the kernel's allows, in its own kind's terms.
pub fn access_of(handle: Handle) -> Option<u32> {
    kernel(OP_ABOUT, handle as u64, 0).ok().map(|about| (about >> 32) as u32)
}

// ---- the flags -------------------------------------------------------
//
// HANDLE_FLAG_INHERIT and HANDLE_FLAG_PROTECT_FROM_CLOSE. The kernel keeps
// those of its own handles, and sync.rs has them in its. For completion
// ports they are here by number - most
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
    crate::sync::mutex_lock(&FLAG_LOCK, u64::MAX);
    let r = f();
    crate::sync::mutex_unlock(&FLAG_LOCK);
    r
}

pub fn flags_of(handle: Handle) -> u32 {
    if is_kernels(handle) {
        return kernel(OP_FLAGS, handle as u64, 0).unwrap_or(0) as u32;
    }
    if crate::sync::is_sync_handle(handle) {
        return crate::sync::flags(handle);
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
    if crate::sync::is_sync_handle(handle) {
        return crate::sync::set_flags(handle, bits);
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

/// Whether a handle in a child's list is one the child cannot have: a timer
/// or a port, which are this process's alone. It is said in the log, and
/// the rest of the list goes over. Error 87 for one not marked for it, as
/// the kernel gives for its own.
pub fn stays(handle: Handle) -> Result<bool, u32> {
    if is_kernels(handle) || crate::sync::is_open(handle) && !crate::sync::is_timers(handle) {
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
        let what = if kind == Kind::Port { "completion ports" } else { "timers" };
        let _ = write!(l, " is marked for the child, which is not given it: {} are not shared", what);
    });
}

/// Says the same of every one that is marked.
pub fn say_what_stays() {
    crate::sync::marked_timers().for_each(|h| say_it_stays(h, Kind::Sync));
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
    if !handle.is_null() && !is_kernels(handle) && !crate::sync::is_sync_handle(handle) && FLAG_COUNT.load(Ordering::Acquire) != 0 {
        set_flags(handle, 0);
    }
}

/// Whether `CloseHandle` must refuse a handle that is not the kernel's,
/// which refuses to close one itself.
pub fn protected(handle: Handle) -> bool {
    !is_kernels(handle) && flags_of(handle) & HANDLE_FLAG_PROTECT_FROM_CLOSE != 0
}

/// Whether a socket handle - which `CloseHandle` closes, as on Windows,
/// though Winsock asks for `closesocket`.
pub fn is_socket(handle: Handle) -> bool {
    (handle as usize) & 0xFFFF_0000 == SOCKET_MARK
}

// ---- duplicating -------------------------------------------------------

/// What a duplicate is to allow, in the words the kernel has for the kind of
/// thing that `source` is; None for what the first does. All there is to be
/// had is what the first has.
fn in_its_words(source: Handle, access: u32, options: u32) -> Option<u32> {
    const MAXIMUM_ALLOWED: u32 = 0x0200_0000;
    if options & DUPLICATE_SAME_ACCESS != 0 || access & MAXIMUM_ALLOWED != 0 {
        return None;
    }
    Some(match source as usize & 0xFF00_0000 {
        0 => crate::files::kernel_access(access, false),
        PIPE_MARK => crate::pipes::kernel_access(access),
        crate::mem::MAPPING_MARK => crate::section::specific(access),
        _ => access,
    })
}

/// Another handle on something of the kernel's, from one process's into
/// another's, either of which may be this one.
fn another(from: Handle, source: Handle, to: Handle, access: u32, options: u32) -> Result<Handle, u32> {
    let words = in_its_words(source, access, options);
    let ask = Duplicate {
        from: from as u64, source: source as u64, to: to as u64,
        access: words.unwrap_or(0),
        options: options & !DUPLICATE_SAME_ACCESS | if words.is_none() { DUPLICATE_SAME_ACCESS } else { 0 },
    };
    kernel(OP_DUPLICATE, &raw const ask as u64, 0).map(|h| h as usize as Handle)
}

/// One of this process's, within it. What this library knows of the first
/// goes with it.
fn duplicate_here(source: Handle, access: u32, options: u32) -> Result<Handle, u32> {
    const HERE: Handle = -1isize as Handle;
    let kind = kind_of(source);
    let made = match kind {
        Some(Kind::Audio) => return Err(ERROR_NOT_SUPPORTED),
        Some(Kind::Sync) if !is_kernels(source) => {
            let access = (options & DUPLICATE_SAME_ACCESS == 0).then_some(access);
            return crate::sync::duplicate(source, access, options & DUPLICATE_INHERITED != 0);
        }
        Some(Kind::Port) => crate::iocp::duplicate(source)?,
        Some(_) => another(HERE, source, HERE, access, options)?,
        None if is_task(source) => return another(HERE, source, HERE, access, options),
        None => return Err(ERROR_INVALID_HANDLE),
    };
    match kind {
        Some(Kind::File) => crate::files::copy_handle_name(source, made),
        Some(Kind::Mapping) => {
            if let Err(code) = crate::mem::duplicated(source, made) {
                close_kernels(made);
                return Err(code);
            }
        }
        _ => {}
    }
    // An association with a completion port belongs to the file, socket
    // or pipe, not to one number for it; a duplicate's I/O completes to
    // the same port.
    if matches!(kind, Some(Kind::File | Kind::Pipe | Kind::Socket)) {
        crate::iocp::copy_link(source, made);
    }
    if options & DUPLICATE_INHERITED != 0 && !is_kernels(made) && !set_flags(made, HANDLE_FLAG_INHERIT) {
        CloseHandle(made);
        return Err(ERROR_NOT_ENOUGH_MEMORY);
    }
    Ok(made)
}

/// `DuplicateHandle`: a second handle on what the first names, in any
/// process there is a handle to that allows it (PROCESS_DUP_HANDLE).
///
/// Within this process it is made of every kind of handle there is (see the
/// top). Between two it is made of the kernel's kinds, by the kernel: the
/// other process is not asked, and may not have run yet.
///
/// The pseudo-handles become real ones: a duplicate of "this thread" can be
/// used by another to suspend, read or wait on the thread that made it. A
/// garbage collector registering a thread keeps one, and its stop-the-world
/// later suspends each registered thread through it. Handed back unchanged
/// it was -2 for all of them, and the collector's SuspendThread on another
/// thread suspended the collector itself - IL2CPP's Boehm collector did
/// exactly that in Monsters & Memories and never woke.
///
/// DUPLICATE_CLOSE_SOURCE closes the source whether or not the duplicate
/// could be made, as Microsoft documents. One that is protected stays, and
/// that is no error. With nowhere to say what was made it is made all the
/// same.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn DuplicateHandle(
    source_process: Handle, source: Handle, target_process: Handle,
    target: *mut Handle, access: u32, inherit: i32, options: u32,
) -> i32 {
    let mut options = options & (DUPLICATE_CLOSE_SOURCE | DUPLICATE_SAME_ACCESS);
    if inherit != 0 {
        options |= DUPLICATE_INHERITED;
    }
    let closes = options & DUPLICATE_CLOSE_SOURCE != 0;
    let to_us = tasks::is_this_process(target_process);
    let made = if tasks::is_this_process(source_process) {
        let made = if to_us {
            duplicate_here(source, access, options)
        } else if target_process.is_null() && closes && kind_of(source).is_some() {
            Ok(core::ptr::null_mut())
        } else {
            match kind_of(source) {
                None if !is_task(source) => Err(ERROR_INVALID_HANDLE),
                // Not something another process could use: what is behind
                // the number is in this one's memory.
                Some(Kind::Port | Kind::Audio) => tasks::process(target_process).and(Err(ERROR_NOT_SUPPORTED)),
                Some(Kind::Sync) if crate::sync::is_timers(source) => {
                    tasks::process(target_process).and(Err(ERROR_NOT_SUPPORTED))
                }
                // Closed below, by way of what else is known of it here.
                _ => another(source_process, source, target_process, access, options & !DUPLICATE_CLOSE_SOURCE),
            }
        };
        if closes && !matches!(source as isize, -1 | -2) {
            let error = GetLastError();
            CloseHandle(source);
            set_error(error);
        }
        made
    } else {
        another(source_process, source, target_process, access, options)
    };
    match made {
        Ok(made) => {
            if !target.is_null() && !made.is_null() {
                unsafe { target.write_unaligned(made) };
            }
            1
        }
        Err(code) => {
            crate::report(false, |l| {
                use core::fmt::Write;
                let _ = l.write_str("DuplicateHandle ");
                l.handle(source);
                let has = access_of(source).unwrap_or(0);
                let _ = write!(l, " asking {:#x} of one that allows {:#x} (options {:#x})", access, has, options);
                l.error(code);
            });
            set_error(code);
            0
        }
    }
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

/// Whether two handles are on one thing. ERROR_NOT_SAME_OBJECT where they
/// are not.
#[unsafe(no_mangle)]
pub extern "win64" fn CompareObjectHandles(a: Handle, b: Handle) -> i32 {
    const ERROR_NOT_SAME_OBJECT: u32 = 1656;
    let known = |h: Handle| is_task(h) || kind_of(h).is_some();
    let same = if !known(a) || !known(b) {
        Err(ERROR_INVALID_HANDLE)
    } else if let Some(same) = crate::sync::same(a, b).or_else(|| crate::iocp::same(a, b)) {
        Ok(same)
    } else {
        // One of the program's own is none of the kernel's.
        Ok((is_kernels(a) || is_task(a)) && (is_kernels(b) || is_task(b)) && kernel(OP_SAME, a as u64, b as u64) == Ok(1))
    };
    let code = match same {
        Ok(true) => return 1,
        Ok(false) => ERROR_NOT_SAME_OBJECT,
        Err(code) => code,
    };
    set_error(code);
    0
}
