//! A library with thread-local variables of its own, and a library of
//! its own to depend on.
//!
//! What the loader is being tested on here is everything a MinGW-built
//! library such as DXVK's d3d11.dll needs before its first call can work:
//!
//! - It imports from `muninn.dll`, so it must be started after that
//!   library. Its `DllMain` asks `muninn.dll` whether its own `DllMain`
//!   has run, and remembers the answer.
//! - It has a TLS directory, so it needs an index of its own, written
//!   into `_tls_index`, and a copy of its variables in every thread -
//!   including threads that existed before it was loaded.
//! - It has a TLS callback, which must be called with
//!   `DLL_PROCESS_ATTACH` before `DllMain` is, and with thread attach and
//!   detach for every thread after.
//!
//! The directory is written out here by hand rather than taken from a C
//! runtime, so that what the loader reads is exactly what this file says.
//! The same library is also on the volume as `TLSLATE.DLL`, which the
//! test program loads at run time - two modules from one source, each
//! with its own index and its own blocks.

#![no_std]
#![feature(thread_local)]

use core::ffi::c_void;
use core::sync::atomic::{AtomicU64, Ordering};

#[link(name = "muninn", kind = "raw-dylib")]
unsafe extern "win64" {
    fn muninn_initialised() -> u64;
}

/// What `muninn.dll`'s `muninn_initialised` returns once its `DllMain`
/// has run, and zero before.
const MUNINN_READY: u64 = 0xD11_1417;

// ---- the thread-local directory ------------------------------------------
//
// What a C runtime's `tlssup` provides, in Rust. The linker gathers
// every section named `.tls` or `.tls$something` into one, sorted by the
// part after the dollar: `_tls_start` in `.tls` comes first, the
// variables the compiler puts in `.tls$` come next, and `_tls_end` in
// `.tls$ZZZ` comes last - so the two markers bracket the template every
// thread's copy is made from. The callbacks are the same trick in
// `.CRT$XL*`, between a null at `XLA` and a null at `XLZ`.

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

// Mutable, though nothing writes them, because the variables between
// them are: the linker merges the pieces into one section and warns -
// and keeps the first piece's attributes - when they disagree, which
// would make every thread's template read-only.
#[unsafe(no_mangle)]
#[unsafe(link_section = ".tls")]
#[used]
static mut _tls_start: u8 = 0;

#[unsafe(no_mangle)]
#[unsafe(link_section = ".tls$ZZZ")]
#[used]
static mut _tls_end: u8 = 0;

/// Written by the loader: which entry of a thread's
/// `ThreadLocalStoragePointer` array is this library's.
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

// ---- the variables -----------------------------------------------------

/// Each thread's own, starting at a value that is not zero - so a block
/// that was allocated but never filled from the template reads wrong.
#[thread_local]
static mut VALUE: u64 = 0x5EED;

/// What every thread's copy of `VALUE` must start as.
const SEED: u64 = 0x5EED;

// ---- what happened, and in which order ---------------------------------

const DLL_PROCESS_ATTACH: u32 = 1;
const DLL_THREAD_ATTACH: u32 = 2;
const DLL_THREAD_DETACH: u32 = 3;

/// A clock for ordering: each event takes the next number.
static TICK: AtomicU64 = AtomicU64::new(0);
/// When the TLS callback saw the process attach, and when `DllMain` did.
static CALLBACK_ATTACHED_AT: AtomicU64 = AtomicU64::new(0);
static MAIN_ATTACHED_AT: AtomicU64 = AtomicU64::new(0);
/// What `muninn.dll` said when this library's `DllMain` asked.
static DEPENDENCY_SAID: AtomicU64 = AtomicU64::new(0);
/// What this library's own variable read in `DllMain`: its copy for
/// the thread loading it, which has to exist by then.
static VALUE_IN_DLLMAIN: AtomicU64 = AtomicU64::new(0);
/// Thread notifications, from each of the two places they arrive.
static CALLBACK_THREADS_IN: AtomicU64 = AtomicU64::new(0);
static CALLBACK_THREADS_OUT: AtomicU64 = AtomicU64::new(0);
static MAIN_THREADS_IN: AtomicU64 = AtomicU64::new(0);
static MAIN_THREADS_OUT: AtomicU64 = AtomicU64::new(0);

fn tick() -> u64 {
    TICK.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "system" fn on_tls(_module: *mut c_void, reason: u32, _reserved: *mut c_void) {
    match reason {
        DLL_PROCESS_ATTACH => {
            CALLBACK_ATTACHED_AT.store(tick(), Ordering::Relaxed);
        }
        DLL_THREAD_ATTACH => {
            CALLBACK_THREADS_IN.fetch_add(1, Ordering::Relaxed);
        }
        DLL_THREAD_DETACH => {
            CALLBACK_THREADS_OUT.fetch_add(1, Ordering::Relaxed);
        }
        _ => {}
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn DllMain(_module: *mut c_void, reason: u32, _reserved: *mut c_void) -> i32 {
    match reason {
        DLL_PROCESS_ATTACH => {
            MAIN_ATTACHED_AT.store(tick(), Ordering::Relaxed);
            DEPENDENCY_SAID.store(unsafe { muninn_initialised() }, Ordering::Relaxed);
            VALUE_IN_DLLMAIN.store(unsafe { VALUE }, Ordering::Relaxed);
        }
        DLL_THREAD_ATTACH => {
            MAIN_THREADS_IN.fetch_add(1, Ordering::Relaxed);
        }
        DLL_THREAD_DETACH => {
            MAIN_THREADS_OUT.fetch_add(1, Ordering::Relaxed);
        }
        _ => {}
    }
    1
}

// ---- what the test program asks --------------------------------------------

/// Bits for `tlsdll_report`: what went right while this library started.
pub const STARTED_AFTER_DEPENDENCY: u64 = 1;
pub const CALLBACK_BEFORE_DLLMAIN: u64 = 2;
pub const OWN_STORAGE_IN_DLLMAIN: u64 = 4;

/// Which of the startup checks passed, as bits.
#[unsafe(no_mangle)]
pub extern "win64" fn tlsdll_report() -> u64 {
    let mut good = 0;
    if DEPENDENCY_SAID.load(Ordering::Relaxed) == MUNINN_READY {
        good |= STARTED_AFTER_DEPENDENCY;
    }
    let callback = CALLBACK_ATTACHED_AT.load(Ordering::Relaxed);
    let main = MAIN_ATTACHED_AT.load(Ordering::Relaxed);
    if callback != 0 && main != 0 && callback < main {
        good |= CALLBACK_BEFORE_DLLMAIN;
    }
    if VALUE_IN_DLLMAIN.load(Ordering::Relaxed) == SEED {
        good |= OWN_STORAGE_IN_DLLMAIN;
    }
    good
}

/// This thread's copy of the variable.
#[unsafe(no_mangle)]
pub extern "win64" fn tlsdll_value() -> u64 {
    unsafe { VALUE }
}

#[unsafe(no_mangle)]
pub extern "win64" fn tlsdll_set(value: u64) {
    unsafe { VALUE = value };
}

/// Where this thread's copy is - two threads with the same address are
/// two threads sharing one copy.
#[unsafe(no_mangle)]
pub extern "win64" fn tlsdll_address() -> u64 {
    &raw const VALUE as u64
}

/// The index the loader gave this library.
#[unsafe(no_mangle)]
pub extern "win64" fn tlsdll_index() -> u64 {
    unsafe { _tls_index as u64 }
}

/// Thread notifications seen: which = 0 callback attach, 1 callback
/// detach, 2 `DllMain` attach, 3 `DllMain` detach.
#[unsafe(no_mangle)]
pub extern "win64" fn tlsdll_threads(which: u64) -> u64 {
    match which {
        0 => CALLBACK_THREADS_IN.load(Ordering::Relaxed),
        1 => CALLBACK_THREADS_OUT.load(Ordering::Relaxed),
        2 => MAIN_THREADS_IN.load(Ordering::Relaxed),
        _ => MAIN_THREADS_OUT.load(Ordering::Relaxed),
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    // An illegal instruction, which the kernel reports with the name of
    // this library and the address, and which ends the program. Spinning
    // here left it running with nothing said.
    unsafe { core::arch::asm!("ud2", options(noreturn)) }
}
