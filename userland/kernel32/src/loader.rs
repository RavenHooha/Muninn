//! The loader's half that runs in the program: starting libraries in
//! the right order, telling them about threads, and the thread-local
//! storage a program asks for by number.
//!
//! The kernel places images, relocates them, resolves their imports and
//! gives every thread its own thread block with a copy of each module's
//! implicit thread-local storage in it. What it cannot do is call into
//! them, because `DllMain` and a TLS callback are Win64 functions taking
//! three arguments and the kernel's way into ring 3 passes one. So it
//! appends what it placed to `DLL_TABLE`, in the order the libraries
//! must start in, and this walks the table.
//!
//! Everything here happens under the loader lock, as on Windows: a
//! library starting, a thread being announced to the libraries, and a
//! thread ending are one at a time, so no library sees a thread before
//! it has started or after it has been told the thread is gone.

use super::*;

// ---- the thread block ------------------------------------------------

/// This thread's own thread block - the kernel gives every thread one,
/// and GS holds it while the thread is in ring 3.
pub(crate) fn teb() -> *mut u8 {
    let at: u64;
    unsafe {
        core::arch::asm!(
            "mov {}, gs:[0x30]",
            out(reg) at,
            options(nostack, readonly, preserves_flags),
        );
    }
    at as *mut u8
}

/// Fields of the block, by offset, as the x64 layout has them and as
/// kernel/src/user.rs fills them in.
const TEB_LAST_ERROR: usize = 0x68;
const TEB_CLIENT_PROCESS: u64 = 0x40;
const TEB_CLIENT_THREAD: u64 = 0x48;
const TEB_TLS_SLOTS: usize = 0x1480;
const TEB_TLS_EXPANSION: usize = 0x1780;
const TEB_FLS_DATA: usize = 0x17C8;

/// The last error, which is per thread - one thread's failure is not
/// another's, and a program that checks `GetLastError` after a call that
/// failed must not read what a different thread just set.
pub(crate) fn last_error() -> u32 {
    unsafe { (teb().add(TEB_LAST_ERROR) as *const u32).read_volatile() }
}

pub(crate) fn set_last_error(code: u32) {
    unsafe { (teb().add(TEB_LAST_ERROR) as *mut u32).write_volatile(code) }
}

// ---- the threads there are -------------------------------------------

/// Every live thread's block, so that something every thread holds can
/// be reached for all of them: `TlsFree` clears an index in every thread
/// and `FlsFree` hands every thread's value to its callback.
///
/// Sixty-four, which is the kernel's limit on threads at once.
const MAX_LIVE: usize = 64;
static LIVE: [AtomicU64; MAX_LIVE] = [const { AtomicU64::new(0) }; MAX_LIVE];

use core::sync::atomic::AtomicU64;

fn register_thread(block: u64) {
    // The thread block's ClientId - the process and thread ids compiled
    // code can read through GS without a call. The kernel lays the block
    // out before either number means anything here (the process's id is
    // its first thread's, see `GetCurrentProcessId`), so the thread
    // fills them in itself, before any of its own code runs.
    unsafe {
        ((block + TEB_CLIENT_PROCESS) as *mut u64).write_volatile(GetCurrentProcessId() as u64);
        ((block + TEB_CLIENT_THREAD) as *mut u64).write_volatile(GetCurrentThreadId() as u64);
    }
    for entry in LIVE.iter() {
        if entry
            .compare_exchange(0, block, Ordering::AcqRel, Ordering::Relaxed)
            .is_ok()
        {
            return;
        }
    }
}

fn unregister_thread(block: u64) {
    for entry in LIVE.iter() {
        if entry
            .compare_exchange(block, 0, Ordering::AcqRel, Ordering::Relaxed)
            .is_ok()
        {
            return;
        }
    }
}

/// The thread block of a live thread of this process, by its id.
pub(crate) fn teb_of_thread(id: u32) -> Option<u64> {
    live_threads().find(|&b| unsafe { ((b + TEB_CLIENT_THREAD) as *const u64).read_volatile() } == id as u64)
}

fn live_threads() -> impl Iterator<Item = u64> {
    LIVE.iter()
        .map(|e| e.load(Ordering::Acquire))
        .filter(|b| *b != 0)
}

// ---- the loader lock ---------------------------------------------------

/// Whose it is - a thread block address, zero for nobody - and how many
/// times that thread has taken it.
///
/// Recursive, because it has to be: a library's `DllMain` may load
/// another library, and that is the same thread asking again, not a
/// second thread to wait for.
static OWNER: AtomicU64 = AtomicU64::new(0);
static DEPTH: AtomicUsize = AtomicUsize::new(0);

/// The lock, held until the value is dropped.
pub(crate) struct Held;

pub(crate) fn hold() -> Held {
    let me = teb() as u64;
    if OWNER.load(Ordering::Acquire) == me {
        DEPTH.fetch_add(1, Ordering::Relaxed);
        return Held;
    }
    while OWNER
        .compare_exchange(0, me, Ordering::AcqRel, Ordering::Relaxed)
        .is_err()
    {
        // Whoever has it is running a library's entry point, which can
        // take a while. Giving the core away is what lets it finish.
        unsafe { call(SYS_YIELD, 0, 0, 0) };
    }
    DEPTH.store(1, Ordering::Relaxed);
    Held
}

impl Drop for Held {
    fn drop(&mut self) {
        if DEPTH.fetch_sub(1, Ordering::Relaxed) == 1 {
            OWNER.store(0, Ordering::Release);
        }
    }
}

// ---- starting libraries ------------------------------------------------

/// Why an entry point or a TLS callback is being called.
const DLL_PROCESS_ATTACH: u32 = 1;
const DLL_THREAD_ATTACH: u32 = 2;
const DLL_THREAD_DETACH: u32 = 3;

type DllMain = unsafe extern "win64" fn(base: u64, reason: u32, reserved: u64) -> i32;
type TlsCallback = unsafe extern "win64" fn(base: u64, reason: u32, reserved: u64);

/// How many entries of `DLL_TABLE` have been started, which is also
/// the next one to start. The kernel only ever appends, so a library
/// loaded at run time is simply the next entry.
static STARTED: AtomicUsize = AtomicUsize::new(0);
/// How many were placed with the program rather than loaded later. Their
/// `reserved` argument is non-zero, which is how Windows tells a library
/// it was loaded statically, and some libraries look.
static STATIC_COUNT: AtomicUsize = AtomicUsize::new(0);
/// Which libraries asked, with `DisableThreadLibraryCalls`, not to be
/// told about threads - by their entry in `DLL_TABLE`.
static QUIET: [AtomicBool; MAX_LIBRARIES] = [const { AtomicBool::new(false) }; MAX_LIBRARIES];

use core::sync::atomic::AtomicBool;

fn library(i: usize) -> LoadedLibrary {
    unsafe { (&raw const DLL_TABLE[i]).read() }
}

fn placed() -> usize {
    DLL_COUNT.load(Ordering::Acquire).min(MAX_LIBRARIES)
}

/// Where an image's thread-local storage directory is, from its own
/// headers, or zero if it has none.
unsafe fn tls_directory(base: u64) -> u64 {
    unsafe {
        let b = base as *const u8;
        if base == 0 || (b as *const u16).read_unaligned() != 0x5A4D {
            return 0;
        }
        let pe = (b.add(0x3C) as *const u32).read_unaligned() as usize;
        if (b.add(pe) as *const u32).read_unaligned() != 0x0000_4550 {
            return 0;
        }
        let opt = pe + 24;
        if (b.add(opt) as *const u16).read_unaligned() != 0x20B {
            return 0;
        }
        let dirs = (b.add(opt + 108) as *const u32).read_unaligned();
        if dirs <= 9 {
            return 0;
        }
        let rva = (b.add(opt + 112 + 9 * 8) as *const u32).read_unaligned();
        if rva == 0 { 0 } else { base + rva as u64 }
    }
}

/// Calls an image's TLS callbacks, in their order, with a reason.
///
/// The list is an array of absolute addresses ending in zero, and it is
/// read afresh for each call because a callback is allowed to add to it.
/// Bounded, so a list nobody terminated is a short walk rather than a
/// jump into whatever follows it.
unsafe fn tls_callbacks(base: u64, reason: u32, reserved: u64) {
    unsafe {
        let dir = tls_directory(base);
        if dir == 0 {
            return;
        }
        let list = ((dir + 24) as *const u64).read_unaligned();
        if list == 0 {
            return;
        }
        for i in 0..256u64 {
            let f = ((list + i * 8) as *const u64).read_unaligned();
            if f == 0 {
                break;
            }
            let callback: TlsCallback = core::mem::transmute(f);
            callback(base, reason, reserved);
        }
    }
}

/// Starts every library the kernel has placed and nothing has started
/// yet, in the order the kernel wrote them - each after the libraries it
/// imports from. Returns the base of a library whose `DllMain` refused.
///
/// For each: its TLS callbacks, then its `DllMain`, which is the order
/// Windows uses - a MinGW library's callbacks set up the thread-local
/// state its constructors then use.
///
/// The count moves before the call, not after. A `DllMain` that loads
/// another library comes back in here, and must find this one already
/// under way rather than start it a second time.
///
/// # Safety
/// Called with the loader lock held.
pub(crate) unsafe fn start_pending() -> Option<u64> {
    loop {
        let i = STARTED.load(Ordering::Relaxed);
        if i >= placed() {
            return None;
        }
        STARTED.store(i + 1, Ordering::Relaxed);
        let lib = library(i);
        let reserved = if i < STATIC_COUNT.load(Ordering::Relaxed) { 1 } else { 0 };
        unsafe { tls_callbacks(lib.base, DLL_PROCESS_ATTACH, reserved) };
        if lib.entry != 0 {
            let f: DllMain = unsafe { core::mem::transmute(lib.entry) };
            if unsafe { f(lib.base, DLL_PROCESS_ATTACH, reserved) } == 0 {
                return Some(lib.base);
            }
        }
    }
}

/// Starts what a call that is not `LoadLibrary` brought in:
/// `GetProcAddress` for a function its library says is another's. False if
/// one of them refused.
pub(crate) fn settle() -> bool {
    if STARTED.load(Ordering::Relaxed) >= placed() {
        return true;
    }
    let _held = hold();
    unsafe { start_pending() }.is_none()
}

/// Everything that has to happen before the program's first instruction.
///
/// Every library the program was linked against, started; then the
/// program's own TLS callbacks, which on Windows run after its libraries
/// and before its entry point. A program whose library refused to start
/// is refused too, as Windows refuses it - failing here names the cause,
/// failing later names nothing.
///
/// # Safety
/// Called once, from `muninn_start`, before anything else of the
/// program's has run.
pub(crate) unsafe fn start_process() {
    register_thread(teb() as u64);
    let _held = hold();
    STATIC_COUNT.store(placed(), Ordering::Relaxed);
    if unsafe { start_pending() }.is_some() {
        ExitProcess(69)
    }
    unsafe { tls_callbacks(IMAGE_BASE.load(Ordering::Relaxed) as u64, DLL_PROCESS_ATTACH, 1) };
}

/// A new thread, announced to everything that has started: each
/// library's TLS callbacks and its `DllMain` with `DLL_THREAD_ATTACH`, in
/// the order they started, and then the program's own callbacks.
///
/// A library that asked not to be told gets no `DllMain` call; its TLS
/// callbacks still run, as on Windows, because those belong to the
/// library's thread-local storage rather than to the library.
///
/// # Safety
/// Called on the new thread, before its routine.
pub(crate) unsafe fn thread_attach() {
    register_thread(teb() as u64);
    let _held = hold();
    let started = STARTED.load(Ordering::Relaxed).min(MAX_LIBRARIES);
    for i in 0..started {
        let lib = library(i);
        unsafe { tls_callbacks(lib.base, DLL_THREAD_ATTACH, 0) };
        if lib.entry != 0 && !QUIET[i].load(Ordering::Relaxed) {
            let f: DllMain = unsafe { core::mem::transmute(lib.entry) };
            unsafe { f(lib.base, DLL_THREAD_ATTACH, 0) };
        }
    }
    unsafe { tls_callbacks(IMAGE_BASE.load(Ordering::Relaxed) as u64, DLL_THREAD_ATTACH, 0) };
}

/// A thread ending: the reverse of `thread_attach`, libraries last-started
/// first and then the program, followed by the thread's fibre-local
/// values going to their callbacks. Then the thread leaves the list of
/// live threads, and nothing will reach into its block again.
///
/// # Safety
/// Called on the ending thread, after its routine.
pub(crate) unsafe fn thread_detach() {
    {
        let _held = hold();
        let started = STARTED.load(Ordering::Relaxed).min(MAX_LIBRARIES);
        for i in (0..started).rev() {
            let lib = library(i);
            unsafe { tls_callbacks(lib.base, DLL_THREAD_DETACH, 0) };
            if lib.entry != 0 && !QUIET[i].load(Ordering::Relaxed) {
                let f: DllMain = unsafe { core::mem::transmute(lib.entry) };
                unsafe { f(lib.base, DLL_THREAD_DETACH, 0) };
            }
        }
        unsafe { tls_callbacks(IMAGE_BASE.load(Ordering::Relaxed) as u64, DLL_THREAD_DETACH, 0) };
    }
    unsafe { fls_thread_ends() };
    unregister_thread(teb() as u64);
}

/// "Stop telling me about threads."
///
/// A library calls this in `DllMain` to say it does not want attach and
/// detach notifications for every thread - which it now would get, so
/// the request is honoured rather than merely agreed to.
#[unsafe(no_mangle)]
pub extern "win64" fn DisableThreadLibraryCalls(module: *mut c_void) -> i32 {
    for i in 0..placed() {
        if library(i).base == module as u64 {
            QUIET[i].store(true, Ordering::Relaxed);
            return 1;
        }
    }
    set_error(ERROR_INVALID_PARAMETER);
    0
}

/// How much stack the program's image asks for, from its optional
/// header - what Windows gives a thread whose creator did not say.
pub(crate) fn image_stack_reserve() -> u64 {
    let base = IMAGE_BASE.load(Ordering::Relaxed) as u64;
    if base == 0 {
        return 0;
    }
    unsafe {
        let b = base as *const u8;
        let pe = (b.add(0x3C) as *const u32).read_unaligned() as usize;
        if (b.add(pe) as *const u32).read_unaligned() != 0x0000_4550 {
            return 0;
        }
        (b.add(pe + 24 + 72) as *const u64).read_unaligned()
    }
}

// ---- thread-local storage by number --------------------------------------
//
// `TlsAlloc` hands out an index and every thread has its own value at
// it. The values live where Windows keeps them, in the thread block: 64
// slots at 0x1480 and 1024 more behind the pointer at 0x1780. Code that
// reads its slots straight out of the block - compilers have been known
// to inline `TlsGetValue` that way - finds them there too.
//
// They used to be one array in this shim, shared by every thread, which
// is a single global variable with extra steps: DXVK's spinlocks and
// winpthreads' `pthread_self` keep per-thread state here, and every
// thread read the last one's.

const TLS_MINIMUM: usize = 64;
const TLS_EXPANSION: usize = 1024;
const TLS_SLOTS: usize = TLS_MINIMUM + TLS_EXPANSION;
const TLS_OUT_OF_INDEXES: u32 = u32::MAX;
const ERROR_NO_MORE_ITEMS: u32 = 259;

/// Which indices are handed out, one bit each.
static TLS_TAKEN: [AtomicU64; TLS_SLOTS / 64] = [const { AtomicU64::new(0) }; TLS_SLOTS / 64];

/// Claims the lowest clear bit of a bitmap below `limit`, from `first`.
fn claim_bit(map: &[AtomicU64], first: usize, limit: usize) -> Option<usize> {
    for (w, word) in map.iter().enumerate() {
        if (w + 1) * 64 <= first {
            continue;
        }
        loop {
            let held = word.load(Ordering::Relaxed);
            let mut free = !held;
            if w * 64 < first {
                free &= !((1u64 << (first - w * 64)) - 1);
            }
            if free == 0 {
                break;
            }
            let bit = free.trailing_zeros() as usize;
            let index = w * 64 + bit;
            if index >= limit {
                return None;
            }
            if word
                .compare_exchange(held, held | (1 << bit), Ordering::AcqRel, Ordering::Relaxed)
                .is_ok()
            {
                return Some(index);
            }
        }
    }
    None
}

fn bit_is_set(map: &[AtomicU64], index: usize) -> bool {
    map.get(index / 64)
        .is_some_and(|w| w.load(Ordering::Acquire) & (1 << (index % 64)) != 0)
}

fn clear_bit(map: &[AtomicU64], index: usize) {
    if let Some(w) = map.get(index / 64) {
        w.fetch_and(!(1 << (index % 64)), Ordering::AcqRel);
    }
}

/// Where index `i`'s value is in the thread block `block`.
unsafe fn tls_slot(block: u64, i: usize) -> *mut u64 {
    unsafe {
        if i < TLS_MINIMUM {
            return (block as usize + TEB_TLS_SLOTS + i * 8) as *mut u64;
        }
        let expansion = ((block as usize + TEB_TLS_EXPANSION) as *const u64).read_volatile();
        if expansion == 0 {
            return core::ptr::null_mut();
        }
        (expansion as usize + (i - TLS_MINIMUM) * 8) as *mut u64
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn TlsAlloc() -> u32 {
    match claim_bit(&TLS_TAKEN, 0, TLS_SLOTS) {
        Some(i) => i as u32,
        None => {
            set_error(ERROR_NO_MORE_ITEMS);
            TLS_OUT_OF_INDEXES
        }
    }
}

/// Clears the last error on success, as documented: a value of zero is
/// a legal value, and the last error is how a caller tells it from a
/// failure.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn TlsGetValue(index: u32) -> *mut c_void {
    let i = index as usize;
    if i >= TLS_SLOTS {
        set_error(ERROR_INVALID_PARAMETER);
        return core::ptr::null_mut();
    }
    let at = unsafe { tls_slot(teb() as u64, i) };
    set_error(ERROR_SUCCESS);
    if at.is_null() {
        return core::ptr::null_mut();
    }
    unsafe { at.read_volatile() as *mut c_void }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn TlsSetValue(index: u32, value: *mut c_void) -> i32 {
    let i = index as usize;
    if i >= TLS_SLOTS {
        set_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let at = unsafe { tls_slot(teb() as u64, i) };
    if at.is_null() {
        set_error(ERROR_NOT_ENOUGH_MEMORY);
        return 0;
    }
    unsafe { at.write_volatile(value as u64) };
    1
}

/// Gives an index back, and clears it in every thread - so the next
/// `TlsAlloc` to return it hands out a slot that reads as null
/// everywhere, which is what a program allocating it expects.
#[unsafe(no_mangle)]
pub extern "win64" fn TlsFree(index: u32) -> i32 {
    let i = index as usize;
    if i >= TLS_SLOTS || !bit_is_set(&TLS_TAKEN, i) {
        set_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    for block in live_threads() {
        let at = unsafe { tls_slot(block, i) };
        if !at.is_null() {
            unsafe { at.write_volatile(0) };
        }
    }
    clear_bit(&TLS_TAKEN, i);
    1
}

// ---- fibre-local storage -------------------------------------------------
//
// The same thing again with a destructor: a callback per index, called
// with a thread's value when that thread ends or the index is freed.
// Muninn has no fibres, so fibre-local is thread-local, which is what it
// is on Windows for a thread that never converts itself into a fibre.
// Each thread's values are in its slot, behind the pointer at 0x17C8
// where Windows keeps its own fibre-local data.
//
// One array for every thread, until now - and the C runtime keeps its
// per-thread state here.

const FLS_SLOTS: usize = 512;
const FLS_OUT_OF_INDEXES: u32 = u32::MAX;

static FLS_TAKEN: [AtomicU64; FLS_SLOTS / 64] = [const { AtomicU64::new(0) }; FLS_SLOTS / 64];
static FLS_CALLBACKS: [AtomicU64; FLS_SLOTS] = [const { AtomicU64::new(0) }; FLS_SLOTS];

type FlsCallback = unsafe extern "win64" fn(value: *mut c_void);

/// Where index `i`'s value is for the thread with block `block`.
unsafe fn fls_slot(block: u64, i: usize) -> *mut u64 {
    unsafe {
        let data = ((block as usize + TEB_FLS_DATA) as *const u64).read_volatile();
        if data == 0 || i >= FLS_SLOTS {
            return core::ptr::null_mut();
        }
        (data as usize + i * 8) as *mut u64
    }
}

/// Hands a value to its index's callback, if it has one and the value
/// is set, and clears it - before the call, so a callback that looks
/// finds it gone.
unsafe fn fls_release(at: *mut u64, i: usize) {
    if at.is_null() {
        return;
    }
    unsafe {
        let value = at.read_volatile();
        at.write_volatile(0);
        let callback = FLS_CALLBACKS[i].load(Ordering::Acquire);
        if value != 0 && callback != 0 {
            let f: FlsCallback = core::mem::transmute(callback);
            f(value as *mut c_void);
        }
    }
}

/// This thread's fibre-local values, each to its callback.
unsafe fn fls_thread_ends() {
    let block = teb() as u64;
    for i in 1..FLS_SLOTS {
        if bit_is_set(&FLS_TAKEN, i) {
            unsafe { fls_release(fls_slot(block, i), i) };
        }
    }
}

/// Index zero is never handed out, as it never was here: a runtime that
/// keeps its index in zero-initialised memory can then tell "not yet
/// allocated" from a real index.
#[unsafe(no_mangle)]
pub extern "win64" fn FlsAlloc(callback: *mut c_void) -> u32 {
    match claim_bit(&FLS_TAKEN, 1, FLS_SLOTS) {
        Some(i) => {
            FLS_CALLBACKS[i].store(callback as u64, Ordering::Release);
            i as u32
        }
        None => {
            set_error(ERROR_NO_MORE_ITEMS);
            FLS_OUT_OF_INDEXES
        }
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn FlsSetValue(slot: u32, value: *mut c_void) -> i32 {
    let at = unsafe { fls_slot(teb() as u64, slot as usize) };
    if at.is_null() || !bit_is_set(&FLS_TAKEN, slot as usize) {
        set_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    unsafe { at.write_volatile(value as u64) };
    1
}

#[unsafe(no_mangle)]
pub extern "win64" fn FlsGetValue(slot: u32) -> *mut c_void {
    let at = unsafe { fls_slot(teb() as u64, slot as usize) };
    if at.is_null() {
        set_error(ERROR_INVALID_PARAMETER);
        return core::ptr::null_mut();
    }
    set_error(ERROR_SUCCESS);
    unsafe { at.read_volatile() as *mut c_void }
}

/// Gives an index back, handing every thread's value to the callback
/// first, as Windows does.
#[unsafe(no_mangle)]
pub extern "win64" fn FlsFree(slot: u32) -> i32 {
    let i = slot as usize;
    if i == 0 || i >= FLS_SLOTS || !bit_is_set(&FLS_TAKEN, i) {
        set_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    for block in live_threads() {
        unsafe { fls_release(fls_slot(block, i), i) };
    }
    FLS_CALLBACKS[i].store(0, Ordering::Release);
    clear_bit(&FLS_TAKEN, i);
    1
}
