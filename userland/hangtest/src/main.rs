//! A program that stops answering on purpose, and the lifecycle of
//! threads and processes around it.
//!
//! `HANGTEST.EXE` (no argument, or `hang`) parks five threads in five
//! different ways and never ends: one waiting for an event nobody will
//! set, one asleep on a condition variable nobody will wake, one spinning
//! in the program, one spinning until the main thread suspends it, and
//! the main thread joining the first. That is the
//! shape of a program stuck inside a library, and it gives the kernel's
//! hang report something with a known answer to describe - and the
//! kernel's way of stopping a process something it has to stop whole.
//!
//! `HANGTEST.EXE exit` starts three threads that never end of their own
//! accord - asleep on an event, asleep on the clock, spinning - and then
//! calls `ExitProcess(7)`. Every one of them has to be ended with it,
//! before the process's memory is handed back, or the machine finds out
//! a moment later when one of them is scheduled into freed page tables.
//!
//! `HANGTEST.EXE busy` makes system calls as fast as two threads can for
//! ten seconds - a yield, the clock, an event set, tested and cleared -
//! the load a program presenting frames in a tight loop puts on the
//! kernel, for running under the autorun's watch.
//!
//! `HANGTEST.EXE life` checks the rest of what a thread's life touches,
//! by the answers it gets, and exits 0 if every one was right:
//!
//! - a thread created suspended runs nothing until it is resumed, and
//!   the suspend counts come back as Windows documents them;
//! - a running thread can be suspended and resumed;
//! - closing a thread's handle closes the thread's handle, not a file
//!   that happens to share its number;
//! - when there is no room for another thread, `CreateThread` says so,
//!   and every thread it did hand back really runs.

#![no_std]
#![no_main]

use core::ffi::c_void;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

type Handle = *mut c_void;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetStdHandle(which: u32) -> Handle;
    fn WriteConsoleA(
        handle: Handle, buffer: *const u8, to_write: u32,
        written: *mut u32, reserved: *mut c_void,
    ) -> i32;
    fn GetCommandLineA() -> *const u8;
    fn CreateThread(
        security: *mut c_void, stack_size: u64, routine: *mut c_void,
        parameter: *mut c_void, flags: u32, thread_id: *mut u32,
    ) -> Handle;
    fn ResumeThread(thread: Handle) -> u32;
    fn SuspendThread(thread: Handle) -> u32;
    fn WaitForSingleObject(handle: Handle, millis: u32) -> u32;
    fn CloseHandle(handle: Handle) -> i32;
    fn ExitProcess(code: u32) -> !;
    fn Sleep(ms: u32);
    fn SwitchToThread() -> i32;
    fn GetTickCount() -> u32;
    fn ResetEvent(event: Handle) -> i32;
    fn GetLastError() -> u32;
    fn CreateEventA(security: *mut c_void, manual: i32, initial: i32, name: *const u8) -> Handle;
    fn SetEvent(event: Handle) -> i32;
    fn AcquireSRWLockExclusive(lock: *mut u64);
    fn SleepConditionVariableSRW(cv: *mut u64, lock: *mut u64, ms: u32, flags: u32) -> i32;
    fn CreateFileA(
        name: *const u8, access: u32, share: u32, security: *mut c_void,
        disposition: u32, flags: u32, template: Handle,
    ) -> Handle;
    fn ReadFile(
        file: Handle, buffer: *mut u8, to_read: u32, read: *mut u32, overlapped: *mut c_void,
    ) -> i32;
}

const STD_OUTPUT_HANDLE: u32 = -11i32 as u32;
const INFINITE: u32 = u32::MAX;
const WAIT_OBJECT_0: u32 = 0;
const WAIT_TIMEOUT: u32 = 0x102;
const CREATE_SUSPENDED: u32 = 4;

fn say(text: &[u8]) {
    let mut written: u32 = 0;
    unsafe {
        WriteConsoleA(GetStdHandle(STD_OUTPUT_HANDLE), text.as_ptr(), text.len() as u32,
                      &mut written, core::ptr::null_mut());
    }
}

fn say_number(label: &[u8], n: u64) {
    let mut digits = [0u8; 20];
    let mut i = digits.len();
    let mut v = n;
    loop {
        i -= 1;
        digits[i] = b'0' + (v % 10) as u8;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    say(label);
    say(&digits[i..]);
    say(b"\n");
}

fn fail(what: &[u8], code: u32) -> ! {
    say(b"  WRONG - ");
    say(what);
    say(b"\n");
    unsafe { ExitProcess(code) }
}

fn spawn_with(routine: extern "win64" fn(u64) -> u32, parameter: u64, flags: u32) -> Handle {
    unsafe {
        CreateThread(core::ptr::null_mut(), 0, routine as *mut c_void,
                     parameter as *mut c_void, flags, core::ptr::null_mut())
    }
}

fn spawn(routine: extern "win64" fn(u64) -> u32, parameter: u64) -> Handle {
    let h = spawn_with(routine, parameter, 0);
    if h.is_null() {
        fail(b"CreateThread refused", 40);
    }
    h
}

// ---- the ways to be stuck ----------------------------------------------

/// An event nobody sets. Made before any thread starts, so every thread
/// that waits on it waits on the same one.
static mut NEVER: Handle = core::ptr::null_mut();
/// A condition variable nobody wakes, and its lock.
static mut CONDITION: u64 = 0;
static mut LOCK: u64 = 0;
/// What the spinner counts, so it has something to do.
static SPUN: AtomicU64 = AtomicU64::new(0);

extern "win64" fn waits_for_an_event(_: u64) -> u32 {
    unsafe { WaitForSingleObject(NEVER, INFINITE) };
    0
}

extern "win64" fn sleeps_on_a_condition(_: u64) -> u32 {
    unsafe {
        AcquireSRWLockExclusive(&raw mut LOCK);
        // A loop, as every condition wait has to be; nothing will ever
        // make it false.
        loop {
            SleepConditionVariableSRW(&raw mut CONDITION, &raw mut LOCK, INFINITE, 0);
        }
    }
}

extern "win64" fn spins(_: u64) -> u32 {
    loop {
        SPUN.fetch_add(1, Ordering::Relaxed);
        core::hint::spin_loop();
    }
}

extern "win64" fn sleeps_for_ever(_: u64) -> u32 {
    unsafe { Sleep(INFINITE) };
    0
}

fn make_never() {
    unsafe {
        NEVER = CreateEventA(core::ptr::null_mut(), 1, 0, core::ptr::null());
        if NEVER.is_null() {
            fail(b"CreateEventA refused", 41);
        }
    }
}

/// Four threads stuck four ways, and the program never ends.
fn hang() -> ! {
    make_never();
    let first = spawn(waits_for_an_event, 0);
    spawn(sleeps_on_a_condition, 0);
    spawn(spins, 0);
    let held = spawn(spins, 0);
    if unsafe { SuspendThread(held) } != 0 {
        fail(b"suspending a spinning thread did not report zero", 43);
    }
    say(b"hangtest: an event, a condition variable, a spin, a suspended spin and a join - none will end\n");
    unsafe { WaitForSingleObject(first, INFINITE) };
    fail(b"the join came back", 42);
}

/// Three threads that will not end, and an exit that has to end them.
fn exit_with_threads_alive() -> ! {
    make_never();
    spawn(waits_for_an_event, 0);
    spawn(sleeps_for_ever, 0);
    spawn(spins, 0);
    // Long enough that all three are asleep or spinning, not starting.
    unsafe { Sleep(50) };
    say(b"hangtest: three threads alive, and ExitProcess(7)\n");
    unsafe { ExitProcess(7) }
}

// ---- a thread's life ---------------------------------------------------

static RAN: AtomicU32 = AtomicU32::new(0);

extern "win64" fn marks_that_it_ran(_: u64) -> u32 {
    RAN.fetch_add(1, Ordering::AcqRel);
    5
}

/// Created suspended, it must not run until resumed; the counts are the
/// counts before each call, as documented.
fn suspended_creation() {
    let h = spawn_with(marks_that_it_ran, 0, CREATE_SUSPENDED);
    if h.is_null() {
        fail(b"CreateThread refused a suspended thread", 50);
    }
    unsafe { Sleep(50) };
    if RAN.load(Ordering::Acquire) != 0 {
        fail(b"a thread created suspended ran before it was resumed", 51);
    }
    if unsafe { WaitForSingleObject(h, 20) } != WAIT_TIMEOUT {
        fail(b"a suspended thread read as finished", 52);
    }
    // Twice suspended now: resuming once must not start it.
    if unsafe { SuspendThread(h) } != 1 {
        fail(b"SuspendThread on a thread created suspended did not report one", 53);
    }
    if unsafe { ResumeThread(h) } != 2 {
        fail(b"ResumeThread did not report two", 54);
    }
    unsafe { Sleep(30) };
    if RAN.load(Ordering::Acquire) != 0 {
        fail(b"a thread still suspended once ran", 55);
    }
    if unsafe { ResumeThread(h) } != 1 {
        fail(b"ResumeThread did not report one", 56);
    }
    if unsafe { WaitForSingleObject(h, 5000) } != WAIT_OBJECT_0 {
        fail(b"a resumed thread did not finish", 57);
    }
    if RAN.load(Ordering::Acquire) != 1 {
        fail(b"a resumed thread did not run exactly once", 58);
    }
    // Resuming a thread that is not suspended changes nothing and says
    // zero - and a finished one is no different.
    if unsafe { ResumeThread(h) } != 0 {
        fail(b"ResumeThread on a running thread did not report zero", 59);
    }
    unsafe { CloseHandle(h) };
    say(b"  created suspended: held until resumed, counts as documented\n");
}

/// A spinning thread held still and let go again.
fn suspending_a_running_thread() {
    let before = SPUN.load(Ordering::Relaxed);
    let h = spawn(spins, 0);
    unsafe { Sleep(20) };
    if SPUN.load(Ordering::Relaxed) == before {
        fail(b"the spinner never ran", 60);
    }
    if unsafe { SuspendThread(h) } != 0 {
        fail(b"SuspendThread on a running thread did not report zero", 61);
    }
    // It stops at its next timer tick; give it a few.
    unsafe { Sleep(30) };
    let held = SPUN.load(Ordering::Relaxed);
    unsafe { Sleep(50) };
    if SPUN.load(Ordering::Relaxed) != held {
        fail(b"a suspended thread went on running", 62);
    }
    if unsafe { ResumeThread(h) } != 1 {
        fail(b"ResumeThread on the spinner did not report one", 63);
    }
    unsafe { Sleep(30) };
    if SPUN.load(Ordering::Relaxed) == held {
        fail(b"a resumed thread did not run again", 64);
    }
    // Left spinning: the process's end takes it, which is the point of
    // the `exit` case and true here as much.
    say(b"  a running thread suspended and resumed\n");
}

/// Closing a thread's handle must not close a file with the same number.
fn closing_a_thread_handle() {
    const GENERIC_READ: u32 = 0x8000_0000;
    const OPEN_EXISTING: u32 = 3;
    let file = unsafe {
        CreateFileA(b"HANGTEST.EXE\0".as_ptr(), GENERIC_READ, 1, core::ptr::null_mut(),
                    OPEN_EXISTING, 0, core::ptr::null_mut())
    };
    if file.is_null() || file as isize == -1 {
        fail(b"could not open HANGTEST.EXE to read", 70);
    }
    // Several threads, each joined and closed, so that whatever numbers
    // their handles are, one of them would have been the file's.
    for _ in 0..8 {
        let h = spawn(marks_that_it_ran, 0);
        if unsafe { WaitForSingleObject(h, 5000) } != WAIT_OBJECT_0 {
            fail(b"a thread to close did not finish", 71);
        }
        if unsafe { CloseHandle(h) } == 0 {
            fail(b"closing a thread's handle failed", 72);
        }
    }
    let mut header = [0u8; 2];
    let mut got = 0u32;
    let ok = unsafe {
        ReadFile(file, header.as_mut_ptr(), 2, &mut got, core::ptr::null_mut())
    };
    if ok == 0 || got != 2 || &header != b"MZ" {
        fail(b"a file stopped reading after thread handles were closed", 73);
    }
    unsafe { CloseHandle(file) };
    say(b"  a thread's handle closes the thread's handle, not a file\n");
}

static STARTED: AtomicU32 = AtomicU32::new(0);

extern "win64" fn starts_and_waits(_: u64) -> u32 {
    STARTED.fetch_add(1, Ordering::AcqRel);
    unsafe { WaitForSingleObject(NEVER, INFINITE) };
    0
}

/// Threads until there is no room for another: the refusal has to be a
/// refusal, and every thread handed back has to be real. More than a
/// process may have, which is 1,024, and than one core holds, which is 512.
const MOST: usize = 1200;

fn running_out_of_threads() {
    // A static rather than a local: there is no C runtime to clear a
    // local array with.
    static mut MADE: [usize; MOST] = [0; MOST];
    let made = unsafe { &mut *(&raw mut MADE) };
    let mut count = 0usize;
    let mut refused = false;
    // Small stacks, so it is threads that run out rather than memory.
    const STACK_SIZE_PARAM_IS_A_RESERVATION: u32 = 0x0001_0000;
    while count < MOST {
        let h = unsafe {
            CreateThread(core::ptr::null_mut(), 64 * 1024, starts_and_waits as *mut c_void,
                         core::ptr::null_mut(), STACK_SIZE_PARAM_IS_A_RESERVATION,
                         core::ptr::null_mut())
        };
        if h.is_null() {
            refused = true;
            if unsafe { GetLastError() } == 0 {
                fail(b"CreateThread refused and set no error", 80);
            }
            break;
        }
        made[count] = h as usize;
        count += 1;
    }
    if !refused {
        fail(b"1,200 threads at once and never a refusal", 81);
    }
    // Every handle it gave is a thread that runs.
    let mut waited = 0;
    while (STARTED.load(Ordering::Acquire) as usize) < count {
        unsafe { Sleep(10) };
        waited += 10;
        if waited > 20000 {
            say_number(b"  threads handed back: ", count as u64);
            say_number(b"  threads that started: ", STARTED.load(Ordering::Acquire) as u64);
            fail(b"CreateThread handed back a thread that never ran", 82);
        }
    }
    unsafe { SetEvent(NEVER) };
    for &h in &made[..count] {
        if unsafe { WaitForSingleObject(h as Handle, 5000) } != WAIT_OBJECT_0 {
            fail(b"a thread released from the wait did not finish", 83);
        }
        unsafe { CloseHandle(h as Handle) };
    }
    say_number(b"  threads at once before a refusal: ", count as u64);
}

fn life() -> ! {
    say(b"hangtest: a thread's life\n");
    make_never();
    suspended_creation();
    closing_a_thread_handle();
    running_out_of_threads();
    suspending_a_running_thread();
    say(b"  every answer was right\n");
    unsafe { ExitProcess(0) }
}

/// The first word after the program's own name, if any.
fn argument() -> &'static [u8] {
    unsafe {
        let line = GetCommandLineA();
        let mut n = 0usize;
        while *line.add(n) != 0 && n < 512 {
            n += 1;
        }
        let all = core::slice::from_raw_parts(line, n);
        let mut words = all.split(|&c| c == b' ').filter(|w| !w.is_empty());
        words.next();
        words.next().unwrap_or(b"")
    }
}

// ---- busy ---------------------------------------------------------------

/// System calls as fast as they will go, the way a program presenting
/// frames in a tight loop makes them: a yield, the clock, an event set,
/// tested and cleared. Two threads of it, for `seconds`.
fn busy_for(seconds: u32) -> u64 {
    let began = unsafe { GetTickCount() };
    let mut calls = 0u64;
    while unsafe { GetTickCount() }.wrapping_sub(began) < seconds * 1000 {
        unsafe {
            SwitchToThread();
            SetEvent(NEVER);
            WaitForSingleObject(NEVER, 0);
            ResetEvent(NEVER);
        }
        calls += 5;
    }
    calls
}

extern "win64" fn busy_thread(seconds: u64) -> u32 {
    BUSY_CALLS.fetch_add(busy_for(seconds as u32), Ordering::Relaxed);
    0
}

static BUSY_CALLS: AtomicU64 = AtomicU64::new(0);

fn busy() -> ! {
    say(b"hangtest: system calls in a tight loop, two threads, ten seconds\n");
    make_never();
    let other = spawn(busy_thread, 10);
    let mine = busy_for(10);
    unsafe { WaitForSingleObject(other, INFINITE) };
    say_number(b"  calls: ", mine + BUSY_CALLS.load(Ordering::Relaxed));
    unsafe { ExitProcess(0) }
}

#[unsafe(no_mangle)]
pub extern "win64" fn start() -> ! {
    match argument() {
        b"busy" => busy(),
        b"exit" => exit_with_threads_alive(),
        b"life" => life(),
        _ => hang(),
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    unsafe { ExitProcess(101) }
}
