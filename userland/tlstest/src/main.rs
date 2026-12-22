//! A Windows program whose threads each have state of their own.
//!
//! The loader work DXVK needed, checked from the program's side:
//!
//! - Libraries start in dependency order. `tlsdll.dll` imports from
//!   `muninn.dll`, the program imports only `tlsdll.dll`, so the order
//!   the import tables name them in is the wrong one - and `tlsdll`
//!   records whether `muninn` had started when it was asked.
//! - Implicit thread-local storage, in the program and in its libraries:
//!   every thread gets its own copy of every module's variables, filled
//!   from the module's template, at an address no other thread has. A TLS
//!   callback runs before its library's `DllMain`.
//! - A library loaded at run time (`TLSLATE.DLL`, the same library under
//!   another name) gives a block to a thread that was already running.
//! - `TlsAlloc` slots are per thread, below sixty-four and above.
//! - A thread gets the stack it asks for, and more threads run at once
//!   than the sixteen there used to be room for.
//! - Libraries hear about every thread starting and ending.
//!
//! Exits with 7 when all of it held, or with a number naming the first
//! thing that did not - the kernel's check maps them back to words.

#![no_std]
#![no_main]
#![feature(thread_local)]

use core::ffi::c_void;
use core::sync::atomic::{AtomicU64, Ordering};

type Handle = *mut c_void;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetStdHandle(which: u32) -> Handle;
    fn WriteConsoleA(
        handle: Handle,
        buffer: *const u8,
        to_write: u32,
        written: *mut u32,
        reserved: *mut c_void,
    ) -> i32;
    fn CreateThread(
        security: *mut c_void,
        stack_size: u64,
        routine: *mut c_void,
        parameter: *mut c_void,
        flags: u32,
        thread_id: *mut u32,
    ) -> Handle;
    fn WaitForSingleObject(handle: Handle, millis: u32) -> u32;
    fn SwitchToThread() -> i32;
    fn TlsAlloc() -> u32;
    fn TlsFree(index: u32) -> i32;
    fn TlsGetValue(index: u32) -> *mut c_void;
    fn TlsSetValue(index: u32, value: *mut c_void) -> i32;
    fn LoadLibraryA(name: *const u8) -> Handle;
    fn GetProcAddress(module: Handle, name: *const u8) -> *mut c_void;
    fn ExitProcess(code: u32) -> !;
}

#[link(name = "tlsdll", kind = "raw-dylib")]
unsafe extern "win64" {
    fn tlsdll_report() -> u64;
    fn tlsdll_value() -> u64;
    fn tlsdll_set(value: u64);
    fn tlsdll_address() -> u64;
    fn tlsdll_threads(which: u64) -> u64;
}

const STD_OUTPUT_HANDLE: u32 = -11i32 as u32;
const STACK_SIZE_PARAM_IS_A_RESERVATION: u32 = 0x0001_0000;

/// What `tlsdll`'s variable starts as in every thread.
const SEED: u64 = 0x5EED;
/// `tlsdll_report`'s bits, all of which must be set.
const REPORT_ALL: u64 = 1 | 2 | 4;

fn say(text: &[u8]) {
    let mut written: u32 = 0;
    unsafe {
        WriteConsoleA(
            GetStdHandle(STD_OUTPUT_HANDLE),
            text.as_ptr(),
            text.len() as u32,
            &mut written,
            core::ptr::null_mut(),
        );
    }
}

fn fail(code: u32, why: &[u8]) -> ! {
    say(b"  WRONG - ");
    say(why);
    say(b"\n");
    unsafe { ExitProcess(code) }
}

// ---- the program's own thread-local directory ------------------------------
//
// Written out by hand, as in userland/tlsdll: no C runtime is linked, so
// nothing else would provide it. See there for why each piece is where
// it is.

type TlsCallback = unsafe extern "system" fn(*mut c_void, u32, *mut c_void);

#[repr(C)]
pub struct TlsDirectory {
    start: *const u8,
    end: *const u8,
    index: *const u32,
    callbacks: *const Option<TlsCallback>,
    zero_fill: u32,
    characteristics: u32,
}
unsafe impl Sync for TlsDirectory {}

#[unsafe(no_mangle)]
#[unsafe(link_section = ".tls")]
#[used]
static mut _tls_start: u8 = 0;

#[unsafe(no_mangle)]
#[unsafe(link_section = ".tls$ZZZ")]
#[used]
static mut _tls_end: u8 = 0;

#[unsafe(no_mangle)]
static mut _tls_index: u32 = 0;

#[unsafe(link_section = ".CRT$XLA")]
#[used]
static TLS_CALLBACKS_START: Option<TlsCallback> = None;

#[unsafe(link_section = ".CRT$XLB")]
#[used]
static TLS_CALLBACK: Option<TlsCallback> = Some(on_tls);

#[unsafe(link_section = ".CRT$XLZ")]
#[used]
static TLS_CALLBACKS_END: Option<TlsCallback> = None;

#[unsafe(no_mangle)]
#[used]
static _tls_used: TlsDirectory = TlsDirectory {
    start: &raw const _tls_start,
    end: &raw const _tls_end,
    index: &raw const _tls_index,
    callbacks: unsafe { (&raw const TLS_CALLBACKS_START).add(1) },
    zero_fill: 0,
    characteristics: 0,
};

/// The program's own per-thread variable, starting non-zero for the same
/// reason as the library's.
#[thread_local]
static mut MINE: u64 = 0xE7E;
const MINE_SEED: u64 = 0xE7E;

/// What the program's own TLS callback has seen: process attach (which
/// must come before `start`), and threads in and out.
static PROCESS_ATTACHED: AtomicU64 = AtomicU64::new(0);
static THREADS_IN: AtomicU64 = AtomicU64::new(0);
static THREADS_OUT: AtomicU64 = AtomicU64::new(0);

unsafe extern "system" fn on_tls(_module: *mut c_void, reason: u32, _reserved: *mut c_void) {
    match reason {
        1 => PROCESS_ATTACHED.store(1, Ordering::Relaxed),
        2 => {
            THREADS_IN.fetch_add(1, Ordering::Relaxed);
        }
        3 => {
            THREADS_OUT.fetch_add(1, Ordering::Relaxed);
        }
        _ => {}
    }
}

fn mine() -> u64 {
    unsafe { MINE }
}

fn set_mine(v: u64) {
    unsafe { MINE = v };
}

fn mine_address() -> u64 {
    &raw const MINE as u64
}

/// The thread block's own address, gs:[0x30].
fn thread_block() -> u64 {
    let at: u64;
    unsafe { core::arch::asm!("mov {}, gs:[0x30]", out(reg) at, options(nostack, readonly)) };
    at
}

/// The stack the thread block says this thread has: base minus limit.
fn stack_in_block() -> u64 {
    let (base, limit): (u64, u64);
    unsafe {
        core::arch::asm!("mov {}, gs:[0x08]", out(reg) base, options(nostack, readonly));
        core::arch::asm!("mov {}, gs:[0x10]", out(reg) limit, options(nostack, readonly));
    }
    base.wrapping_sub(limit)
}

// ---- what the threads share ---------------------------------------------

/// The `TlsAlloc` indices: one below sixty-four and one above, in the
/// expansion slots.
static LOW: AtomicU64 = AtomicU64::new(0);
static HIGH: AtomicU64 = AtomicU64::new(0);

/// Where the main thread's copies are, so other threads can tell theirs
/// apart.
static MAIN_MINE_AT: AtomicU64 = AtomicU64::new(0);
static MAIN_LIB_AT: AtomicU64 = AtomicU64::new(0);
static MAIN_LATE_AT: AtomicU64 = AtomicU64::new(0);
static MAIN_BLOCK: AtomicU64 = AtomicU64::new(0);

/// `TLSLATE.DLL`'s functions, once it is loaded.
static LATE_VALUE: AtomicU64 = AtomicU64::new(0);
static LATE_SET: AtomicU64 = AtomicU64::new(0);
static LATE_ADDRESS: AtomicU64 = AtomicU64::new(0);

/// The early thread's handshake with the main one.
static EARLY_WAITING: AtomicU64 = AtomicU64::new(0);
static LATE_LOADED: AtomicU64 = AtomicU64::new(0);
/// What the early thread found, as bits; all of `EARLY_ALL` means right.
static EARLY_FOUND: AtomicU64 = AtomicU64::new(0);
const EARLY_ALL: u64 = 0x1FF;

/// The crowd: how many have started, the gate they wait at, and how
/// many found everything of theirs intact.
const CROWD: usize = 24;
static CROWD_STARTED: AtomicU64 = AtomicU64::new(0);
static CROWD_GO: AtomicU64 = AtomicU64::new(0);
static CROWD_RIGHT: AtomicU64 = AtomicU64::new(0);
/// Their handles - in a static rather than an array on the stack, which
/// the compiler would zero with a call to `memset`, from the C runtime
/// this program does not link.
static CROWD_HANDLES: [AtomicU64; CROWD] = [const { AtomicU64::new(0) }; CROWD];

type ValueFn = unsafe extern "win64" fn() -> u64;
type SetFn = unsafe extern "win64" fn(u64);

fn late_value() -> u64 {
    let f: ValueFn = unsafe { core::mem::transmute(LATE_VALUE.load(Ordering::Acquire)) };
    unsafe { f() }
}

fn late_set(v: u64) {
    let f: SetFn = unsafe { core::mem::transmute(LATE_SET.load(Ordering::Acquire)) };
    unsafe { f(v) }
}

fn late_address() -> u64 {
    let f: ValueFn = unsafe { core::mem::transmute(LATE_ADDRESS.load(Ordering::Acquire)) };
    unsafe { f() }
}

fn tls_get(index: &AtomicU64) -> u64 {
    unsafe { TlsGetValue(index.load(Ordering::Relaxed) as u32) as u64 }
}

fn tls_set(index: &AtomicU64, v: u64) {
    unsafe { TlsSetValue(index.load(Ordering::Relaxed) as u32, v as *mut c_void) };
}

fn wait_for(flag: &AtomicU64, value: u64) {
    while flag.load(Ordering::Acquire) < value {
        unsafe { SwitchToThread() };
    }
}

// ---- the stack ------------------------------------------------------------

/// Goes `depth` frames down, each with three kilobytes of its own - under
/// a page, because a larger frame would call the compiler's stack probe,
/// which comes from a C runtime this program does not link. Returns a
/// sum the compiler cannot know, so neither the frames nor the recursion
/// can be optimised away.
#[inline(never)]
fn descend(depth: u32) -> u64 {
    // Not zeroed, which would be a call to `memset` - also from a C
    // runtime. Every eighth of it is written, which touches every page
    // the frame spans.
    let mut room = core::mem::MaybeUninit::<[u8; 3072]>::uninit();
    let at = room.as_mut_ptr() as *mut u8;
    for i in (0..3072).step_by(512) {
        unsafe { at.add(i).write_volatile((i as u32 ^ depth) as u8) };
    }
    core::hint::black_box(&mut room);
    let below = if depth == 0 { 0 } else { descend(depth - 1) };
    below + unsafe { at.add(512).read_volatile() } as u64 + core::hint::black_box(depth) as u64
}

// ---- the thread that was running before a library arrived --------------------

extern "win64" fn early(_parameter: u64) -> u32 {
    let mut found = 0u64;
    // Its own TlsAlloc slots, empty until it writes them, whatever the
    // main thread put in its own.
    if tls_get(&LOW) == 0 && tls_get(&HIGH) == 0 {
        found |= 1;
    }
    tls_set(&LOW, 0xBBB);
    tls_set(&HIGH, 0xBBC);
    // Its own copy of the program's variable, fresh from the template.
    if mine() == MINE_SEED && mine_address() != MAIN_MINE_AT.load(Ordering::Relaxed) {
        found |= 2;
    }
    set_mine(2);
    // And of the library's, which was loaded before it started.
    if unsafe { tlsdll_value() } == SEED
        && unsafe { tlsdll_address() } != MAIN_LIB_AT.load(Ordering::Relaxed)
    {
        found |= 4;
    }
    unsafe { tlsdll_set(0xB0B) };
    // A thread block of its own, and the megabyte of stack it asked for,
    // which it then uses: 256 frames of three kilobytes is more than
    // twelve times the 64 KiB thread stacks there used to be.
    if thread_block() != MAIN_BLOCK.load(Ordering::Relaxed) && stack_in_block() >= 1024 * 1024 {
        found |= 8;
    }
    if descend(256) != 0 {
        found |= 0x10;
    }

    // Now the library that arrives while this thread is running.
    EARLY_WAITING.store(1, Ordering::Release);
    wait_for(&LATE_LOADED, 1);
    if late_value() == SEED && late_address() != MAIN_LATE_AT.load(Ordering::Relaxed) {
        found |= 0x20;
    }
    late_set(0xB0C);

    // Nothing of its own was disturbed by the main thread meanwhile.
    if tls_get(&LOW) == 0xBBB && tls_get(&HIGH) == 0xBBC {
        found |= 0x40;
    }
    if mine() == 2 && unsafe { tlsdll_value() } == 0xB0B {
        found |= 0x80;
    }
    if late_value() == 0xB0C {
        found |= 0x100;
    }
    EARLY_FOUND.store(found, Ordering::Release);
    0
}

// ---- the crowd ------------------------------------------------------------

extern "win64" fn crowd(parameter: u64) -> u32 {
    let me = 0x1000 + parameter;
    tls_set(&LOW, me);
    tls_set(&HIGH, me + 1);
    set_mine(me + 2);
    unsafe { tlsdll_set(me + 3) };
    late_set(me + 4);
    CROWD_STARTED.fetch_add(1, Ordering::AcqRel);
    // Everybody is alive at once before anybody checks: a value that
    // survives every other thread having written its own is a value that
    // was never shared.
    wait_for(&CROWD_GO, 1);
    for _ in 0..8 {
        unsafe { SwitchToThread() };
    }
    let right = tls_get(&LOW) == me
        && tls_get(&HIGH) == me + 1
        && mine() == me + 2
        && unsafe { tlsdll_value() } == me + 3
        && late_value() == me + 4;
    if right {
        CROWD_RIGHT.fetch_add(1, Ordering::AcqRel);
    }
    0
}

fn spawn(routine: extern "win64" fn(u64) -> u32, parameter: u64, stack: u64, flags: u32) -> Handle {
    let mut id = 0u32;
    unsafe {
        CreateThread(
            core::ptr::null_mut(),
            stack,
            routine as *mut c_void,
            parameter as *mut c_void,
            flags,
            &mut id,
        )
    }
}

// ---- the main thread ------------------------------------------------------

#[unsafe(no_mangle)]
pub extern "win64" fn start() -> ! {
    say(b"hello from a program whose threads each have their own\n");

    // Started in the right order, with storage of its own by then.
    let report = unsafe { tlsdll_report() };
    if report & 1 == 0 {
        fail(90, b"tlsdll.dll started before muninn.dll, which it imports from");
    }
    if report & 2 == 0 {
        fail(91, b"tlsdll.dll's TLS callback did not run before its DllMain");
    }
    if report & 4 == 0 {
        fail(92, b"tlsdll.dll had no thread-local storage of its own in DllMain");
    }
    say(b"  its library started after the library it imports from\n");

    if PROCESS_ATTACHED.load(Ordering::Relaxed) == 0 {
        fail(93, b"the program's own TLS callback did not run before it started");
    }
    if mine() != MINE_SEED || unsafe { tlsdll_value() } != SEED {
        fail(94, b"a thread-local variable did not start as its template");
    }
    say(b"  its thread-local variables started as their templates\n");
    set_mine(1);
    unsafe { tlsdll_set(0x111) };
    MAIN_MINE_AT.store(mine_address(), Ordering::Relaxed);
    MAIN_LIB_AT.store(unsafe { tlsdll_address() }, Ordering::Relaxed);
    MAIN_BLOCK.store(thread_block(), Ordering::Relaxed);

    // Two TlsAlloc indices: the first, and one past sixty-four.
    let low = unsafe { TlsAlloc() };
    let mut high = low;
    let mut spent = 0;
    while high != u32::MAX && high < 64 && spent < 80 {
        high = unsafe { TlsAlloc() };
        spent += 1;
    }
    if low == u32::MAX || high == u32::MAX || high < 64 {
        fail(95, b"TlsAlloc ran out of indices");
    }
    LOW.store(low as u64, Ordering::Relaxed);
    HIGH.store(high as u64, Ordering::Relaxed);
    tls_set(&LOW, 0xAAA);
    tls_set(&HIGH, 0xAAB);

    // A thread with a megabyte of stack, started before the late library.
    let early_thread = spawn(early, 0, 1024 * 1024, STACK_SIZE_PARAM_IS_A_RESERVATION);
    if early_thread.is_null() {
        fail(96, b"CreateThread refused a thread with a megabyte of stack");
    }
    wait_for(&EARLY_WAITING, 1);

    // The late library, while that thread is running.
    let late = unsafe { LoadLibraryA(b"tlslate.dll\0".as_ptr()) };
    if late.is_null() {
        fail(97, b"LoadLibrary could not load tlslate.dll");
    }
    let find = |name: &[u8]| unsafe { GetProcAddress(late, name.as_ptr()) as u64 };
    let late_report = find(b"tlsdll_report\0");
    LATE_VALUE.store(find(b"tlsdll_value\0"), Ordering::Release);
    LATE_SET.store(find(b"tlsdll_set\0"), Ordering::Release);
    LATE_ADDRESS.store(find(b"tlsdll_address\0"), Ordering::Release);
    if late_report == 0
        || LATE_VALUE.load(Ordering::Relaxed) == 0
        || LATE_SET.load(Ordering::Relaxed) == 0
        || LATE_ADDRESS.load(Ordering::Relaxed) == 0
    {
        fail(97, b"tlslate.dll is missing its exports");
    }
    let report: ValueFn = unsafe { core::mem::transmute(late_report) };
    if unsafe { report() } != REPORT_ALL {
        fail(98, b"tlslate.dll was not started properly when it was loaded");
    }
    if late_value() != SEED {
        fail(98, b"tlslate.dll's variable did not start as its template");
    }
    late_set(0x222);
    MAIN_LATE_AT.store(late_address(), Ordering::Release);
    say(b"  a library loaded late started, with storage in every thread\n");
    LATE_LOADED.store(1, Ordering::Release);

    unsafe { WaitForSingleObject(early_thread, 0xFFFF_FFFF) };
    let found = EARLY_FOUND.load(Ordering::Acquire);
    if found != EARLY_ALL {
        say(b"  the early thread found: ");
        let mut digits = [0u8; 4];
        for (i, d) in digits.iter_mut().enumerate() {
            let nibble = (found >> ((3 - i) * 4)) & 0xF;
            *d = if nibble < 10 { b'0' + nibble as u8 } else { b'a' + nibble as u8 - 10 };
        }
        say(&digits);
        say(b"\n");
        if found & 8 == 0 || found & 0x10 == 0 {
            fail(99, b"the early thread did not get its own block and a megabyte of stack");
        }
        if found & 0x20 == 0 {
            fail(100, b"a library loaded late gave a running thread no storage of its own");
        }
        fail(101, b"a thread's own storage was shared with another thread");
    }
    say(b"  a thread ran on a megabyte of stack with its own block and slots\n");

    // A crowd, all alive at once.
    for (i, h) in CROWD_HANDLES.iter().enumerate() {
        let made = spawn(crowd, i as u64, 0, 0);
        if made.is_null() {
            fail(102, b"CreateThread refused a thread in a crowd of 24");
        }
        h.store(made as u64, Ordering::Relaxed);
    }
    wait_for(&CROWD_STARTED, CROWD as u64);
    CROWD_GO.store(1, Ordering::Release);
    for h in CROWD_HANDLES.iter() {
        unsafe { WaitForSingleObject(h.load(Ordering::Relaxed) as Handle, 0xFFFF_FFFF) };
    }
    if CROWD_RIGHT.load(Ordering::Acquire) != CROWD as u64 {
        fail(103, b"threads in a crowd saw one another's values");
    }
    say(b"  24 threads at once, each with values nobody else saw\n");

    // The main thread's own, untouched by all of that.
    if tls_get(&LOW) != 0xAAA
        || tls_get(&HIGH) != 0xAAB
        || mine() != 1
        || unsafe { tlsdll_value() } != 0x111
        || late_value() != 0x222
    {
        fail(104, b"the main thread's values were changed by other threads");
    }

    // Every thread announced and seen off: the early one and the crowd,
    // to the program and to tlsdll. tlslate arrived after the early
    // thread started, so it heard only the crowd arrive - but it was
    // there when the early thread ended, and is told about that, as
    // Windows tells it.
    let threads = 1 + CROWD as u64;
    let late_threads = find(b"tlsdll_threads\0");
    if late_threads == 0 {
        fail(97, b"tlslate.dll is missing its exports");
    }
    let late_threads: unsafe extern "win64" fn(u64) -> u64 =
        unsafe { core::mem::transmute(late_threads) };
    let heard = [
        THREADS_IN.load(Ordering::Relaxed),
        THREADS_OUT.load(Ordering::Relaxed),
        unsafe { tlsdll_threads(0) },
        unsafe { tlsdll_threads(1) },
        unsafe { tlsdll_threads(2) },
        unsafe { tlsdll_threads(3) },
    ];
    if heard.iter().any(|n| *n != threads) {
        fail(105, b"a module was not told about every thread starting and ending");
    }
    let late_heard = unsafe { [late_threads(0), late_threads(1), late_threads(2), late_threads(3)] };
    if late_heard != [CROWD as u64, threads, CROWD as u64, threads] {
        fail(105, b"the late library was not told about the threads after it");
    }
    say(b"  every module heard every thread start and end\n");

    // An index given back is clear in every thread when handed out again.
    unsafe {
        TlsFree(low);
        let again = TlsAlloc();
        if again != low || !TlsGetValue(again).is_null() {
            fail(106, b"TlsFree left a value behind for the next TlsAlloc");
        }
    }

    say(b"  all of it held\n");
    unsafe { ExitProcess(7) }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    unsafe { ExitProcess(101) }
}
