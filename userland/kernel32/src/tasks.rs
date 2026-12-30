//! Processes and threads by handle: opening one, ending it, asking about
//! it, stopping it, and reaching into its memory.
//!
//! A handle to either is the kernel's (kernel/src/life.rs), good for as long
//! as it is open whatever has become of what it names. It carries what may
//! be done with it, and the kernel is what says no: these functions ask, and
//! pass its error on. What a program does to itself it does without one,
//! in the functions meant for that.

use super::*;

const ERROR_NOACCESS: u32 = 998;
const ERROR_PARTIAL_COPY: u32 = 299;

const SYS_PROCESS: u64 = 113;
const FAILED: u64 = 0xFFFF_FFFF_0000_0000;

const OPEN_PROCESS: u64 = 0;
const OPEN_THREAD: u64 = 1;
const TERMINATE: u64 = 2;
const ABOUT: u64 = 3;
const IMAGE: u64 = 4;
const READ: u64 = 5;
const WRITE: u64 = 6;
const SUSPEND: u64 = 7;
const RESUME: u64 = 8;
const CONTEXT: u64 = 9;
const PAGES: u64 = 10;
const HOW_SOON: u64 = 11;
const SUSPEND_ALL: u64 = 13;
const RESUME_ALL: u64 = 14;

const THIS_PROCESS: isize = -1;
const THIS_THREAD: isize = -2;

fn ask(op: u64, handle: u64, a: u64, b: u64) -> Result<u64, u32> {
    let answer = unsafe { call_four(SYS_PROCESS, op, handle, a, b) };
    if answer & FAILED == FAILED { Err(answer as u32) } else { Ok(answer) }
}

/// The error set, and zero.
fn no(code: u32) -> i32 {
    set_error(code);
    0
}

fn yes_or(answer: Result<u64, u32>) -> i32 {
    match answer {
        Ok(_) => 1,
        Err(code) => no(code),
    }
}

/// The kernel's operation 11: a thread's priority.
pub fn how_soon(thread: Handle, what: u64, value: u64) -> Result<u64, u32> {
    ask(HOW_SOON, thread as u64, what, value)
}

// ---- which it is ----------------------------------------------------------

/// What the kernel knows of a process or a thread, laid out as it writes it.
/// Times are FILETIMEs and hundreds of nanoseconds.
#[repr(C)]
#[derive(Default)]
pub struct About {
    pub pid: u32,
    /// Zero for a process.
    pub tid: u32,
    pub parent: u32,
    /// STILL_ACTIVE until it is over.
    pub code: u32,
    pub over: u32,
    /// What the handle allows.
    pub access: u32,
    pub began: u64,
    pub ended: u64,
    pub spent: u64,
    /// The same in cycles.
    pub cycles: u64,
}

fn about(handle: Handle) -> Result<About, u32> {
    let mut a = About::default();
    ask(ABOUT, handle as u64, &raw mut a as u64, 0).map(|_| a)
}

/// About a process, and no thread.
pub fn process(handle: Handle) -> Result<About, u32> {
    about(handle).and_then(|a| if a.tid == 0 { Ok(a) } else { Err(ERROR_INVALID_HANDLE) })
}

/// About a thread, and no process.
pub fn thread(handle: Handle) -> Result<About, u32> {
    about(handle).and_then(|a| if a.tid != 0 { Ok(a) } else { Err(ERROR_INVALID_HANDLE) })
}

/// Whether a handle names this process.
pub fn is_this_process(handle: Handle) -> bool {
    handle as isize == THIS_PROCESS || process(handle).is_ok_and(|a| a.pid == GetCurrentProcessId())
}

/// The number of a thread that is one of this process's.
pub fn own_thread(handle: Handle) -> Result<u32, u32> {
    if handle as isize == THIS_THREAD {
        return Ok(GetCurrentThreadId());
    }
    let a = thread(handle)?;
    if a.pid == GetCurrentProcessId() { Ok(a.tid) } else { Err(ERROR_NOT_SUPPORTED) }
}

/// The process's number, out of this thread's own block, where the kernel
/// writes it.
#[unsafe(no_mangle)]
pub extern "win64" fn GetCurrentProcessId() -> u32 {
    let id: u64;
    unsafe { core::arch::asm!("mov {}, gs:[0x40]", out(reg) id, options(nostack, readonly)) };
    id as u32
}

/// The thread's, from beside it. A lock asks on every use.
#[unsafe(no_mangle)]
pub extern "win64" fn GetCurrentThreadId() -> u32 {
    let id: u64;
    unsafe { core::arch::asm!("mov {}, gs:[0x48]", out(reg) id, options(nostack, readonly)) };
    id as u32
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetProcessId(handle: Handle) -> u32 {
    if handle as isize == THIS_PROCESS {
        return GetCurrentProcessId();
    }
    process(handle).map_or_else(|code| no(code) as u32, |a| a.pid)
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetThreadId(handle: Handle) -> u32 {
    if handle as isize == THIS_THREAD {
        return GetCurrentThreadId();
    }
    thread(handle).map_or_else(|code| no(code) as u32, |a| a.tid)
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetProcessIdOfThread(handle: Handle) -> u32 {
    thread(handle).map_or_else(|code| no(code) as u32, |a| a.pid)
}

#[unsafe(no_mangle)]
pub extern "win64" fn OpenProcess(access: u32, inherit: i32, id: u32) -> Handle {
    open(OPEN_PROCESS, access, inherit, id)
}

#[unsafe(no_mangle)]
pub extern "win64" fn OpenThread(access: u32, inherit: i32, id: u32) -> Handle {
    open(OPEN_THREAD, access, inherit, id)
}

fn open(what: u64, access: u32, inherit: i32, id: u32) -> Handle {
    match ask(what, id as u64, access as u64, (inherit != 0) as u64) {
        Ok(h) => h as usize as Handle,
        Err(code) => no(code) as usize as Handle,
    }
}

// ---- how it ended -----------------------------------------------------------

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetExitCodeProcess(handle: Handle, code: *mut u32) -> i32 {
    unsafe { exit_code(process(handle), code) }
}

/// A thread's, which `std::thread::join` wants.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetExitCodeThread(handle: Handle, code: *mut u32) -> i32 {
    unsafe { exit_code(thread(handle), code) }
}

unsafe fn exit_code(about: Result<About, u32>, code: *mut u32) -> i32 {
    match about {
        Ok(_) if code.is_null() => no(ERROR_NOACCESS),
        Ok(a) => {
            unsafe { code.write_unaligned(a.code) };
            1
        }
        Err(why) => no(why),
    }
}

/// Ends a process, whoever's, with every thread of it. On this one it does
/// not come back.
#[unsafe(no_mangle)]
pub extern "win64" fn TerminateProcess(handle: Handle, code: u32) -> i32 {
    yes_or(ask(TERMINATE, handle as u64, code as u64, 0))
}

/// The thread ends where it stands: no library hears of it, nothing it held
/// is let go - a lock of this library's included, as one of Windows' own
/// heap is there - and this does not wait for it. An exit code of its own,
/// if it had finished already, stays.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn TerminateThread(handle: Handle, code: u32) -> i32 {
    yes_or(ask(TERMINATE, handle as u64, code as u64, 1))
}

// ---- how long it has run ------------------------------------------------------
//
// Kernel time is not told apart, so all of it is given as the program's own.

unsafe fn times(about: Result<About, u32>, into: [*mut u64; 4]) -> i32 {
    let a = match about {
        Ok(a) => a,
        Err(why) => return no(why),
    };
    if into.iter().any(|p| p.is_null()) {
        return no(ERROR_NOACCESS);
    }
    for (p, v) in into.into_iter().zip([a.began, a.ended, 0, a.spent]) {
        unsafe { p.write_unaligned(v) };
    }
    1
}

/// Its threads' together, the ended ones' too.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetProcessTimes(
    handle: Handle, creation: *mut u64, exit: *mut u64, kernel: *mut u64, user: *mut u64,
) -> i32 {
    unsafe { times(process(handle), [creation, exit, kernel, user]) }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetThreadTimes(
    handle: Handle, creation: *mut u64, exit: *mut u64, kernel: *mut u64, user: *mut u64,
) -> i32 {
    unsafe { times(thread(handle), [creation, exit, kernel, user]) }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn QueryProcessCycleTime(handle: Handle, cycles: *mut u64) -> i32 {
    unsafe { cycles_of(process(handle), cycles) }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn QueryThreadCycleTime(handle: Handle, cycles: *mut u64) -> i32 {
    unsafe { cycles_of(thread(handle), cycles) }
}

unsafe fn cycles_of(about: Result<About, u32>, into: *mut u64) -> i32 {
    match about {
        _ if into.is_null() => no(ERROR_INVALID_PARAMETER),
        Ok(a) => {
            unsafe { into.write_unaligned(a.cycles) };
            1
        }
        Err(why) => no(why),
    }
}

// ---- stopping it ---------------------------------------------------------------

/// The count before, or (DWORD)-1.
#[unsafe(no_mangle)]
pub extern "win64" fn SuspendThread(handle: Handle) -> u32 {
    ask(SUSPEND, handle as u64, 0, 0).map_or_else(|code| (no(code) - 1) as u32, |was| was as u32)
}

#[unsafe(no_mangle)]
pub extern "win64" fn ResumeThread(handle: Handle) -> u32 {
    ask(RESUME, handle as u64, 0, 0).map_or_else(|code| (no(code) - 1) as u32, |was| was as u32)
}

fn whole_process(op: u64, handle: Handle) -> i32 {
    let handle = if handle as isize == THIS_PROCESS { OpenProcess(0x800, 0, GetCurrentProcessId()) } else { handle };
    match ask(op, handle as u64, 0, 0) {
        Ok(_) => 0,
        Err(ERROR_ACCESS_DENIED_CODE) => 0xC000_0022u32 as i32,
        Err(_) => 0xC000_0008u32 as i32,
    }
}

/// Every thread of a process: what a crash handler does to it before it
/// looks.
#[unsafe(no_mangle)]
pub extern "win64" fn NtSuspendProcess(handle: Handle) -> i32 {
    whole_process(SUSPEND_ALL, handle)
}

#[unsafe(no_mangle)]
pub extern "win64" fn NtResumeProcess(handle: Handle) -> i32 {
    whole_process(RESUME_ALL, handle)
}

/// Another thread's registers, for context.rs: read into a CONTEXT, or
/// written from one.
pub fn registers(handle: Handle, write: bool, context: *mut u8) -> i32 {
    yes_or(ask(CONTEXT, handle as u64, write as u64, context as u64))
}

// ---- its memory -------------------------------------------------------------------

/// Does to another process's memory what `mem::vm` does to this one's.
pub fn vm(handle: Handle, op: u64, a: u64, b: u64, c: u64, d: u64) -> Result<u64, u32> {
    let what = [op, a, b, c, d];
    ask(PAGES, handle as u64, what.as_ptr() as u64, 0)
}

/// Reads another process's memory, or writes it.
pub unsafe fn move_memory(
    handle: Handle, write: bool, at: u64, here: u64, size: usize, moved: *mut usize,
) -> i32 {
    // Where there, where here, how much, and what came of it.
    let mut what = [at, here, size as u64, 0];
    let answer = ask(if write { WRITE } else { READ }, handle as u64, what.as_mut_ptr() as u64, 0);
    let done = unsafe { (&raw const what[3]).read_volatile() } as usize;
    if write && done == 0 && answer == Err(ERROR_PARTIAL_COPY) {
        // Its own error, and nothing said of how much.
        return no(ERROR_NOACCESS);
    }
    if !moved.is_null() {
        unsafe { moved.write_unaligned(done) };
    }
    yes_or(answer)
}

/// The path of a process's file, as Windows spells it.
pub fn image(handle: Handle, into: *mut u16, room: usize) -> Result<usize, u32> {
    ask(IMAGE, handle as u64, into as u64, room as u64).map(|n| n as usize)
}
