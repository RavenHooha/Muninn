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

/// The lock is a critical section, and the process block points at it
/// (`LoaderLock`, at 0x110), because programs look: Chromium asks whether
/// its own thread holds the loader lock by comparing the section's
/// `OwningThread` with the thread's id, and reads through that pointer
/// without asking whether there is one.
///
/// Recursive, as every critical section is, and it has to be: a
/// library's `DllMain` may load another library, and that is the same
/// thread asking again, not a second thread to wait for.
struct Lock(core::cell::UnsafeCell<sync::CriticalSection>);

// Only ever touched through the critical section calls, which are made
// for several threads.
unsafe impl Sync for Lock {}

static LOCK: Lock = Lock(core::cell::UnsafeCell::new(sync::CriticalSection {
    debug: core::ptr::null_mut(),
    lock_count: 0,
    recursion_count: 0,
    owner: core::ptr::null_mut(),
    semaphore: core::ptr::null_mut(),
    spin_count: 0,
}));

/// Where the process block keeps the loader lock's address.
const PEB_LOADER_LOCK: u64 = 0x110;

/// Tells the process block where the lock is. Once, before any library
/// or the program runs.
pub(crate) fn publish_lock() {
    unsafe { ((machine::peb() + PEB_LOADER_LOCK) as *mut u64).write_volatile(LOCK.0.get() as u64) };
}

/// The lock, held until the value is dropped.
pub(crate) struct Held;

pub(crate) fn hold() -> Held {
    unsafe { sync::EnterCriticalSection(LOCK.0.get()) };
    Held
}

impl Drop for Held {
    fn drop(&mut self) {
        unsafe { sync::LeaveCriticalSection(LOCK.0.get()) };
    }
}

// ---- starting libraries ------------------------------------------------

/// Why an entry point or a TLS callback is being called.
const DLL_PROCESS_ATTACH: u32 = 1;
const DLL_THREAD_ATTACH: u32 = 2;
const DLL_THREAD_DETACH: u32 = 3;

type DllMain = unsafe extern "win64" fn(base: u64, reason: u32, reserved: u64) -> i32;
type TlsCallback = unsafe extern "win64" fn(base: u64, reason: u32, reserved: u64);

/// One library the process has, in the order they were placed - which
/// is the order they start in, each after the libraries it imports from.
#[derive(Clone, Copy)]
struct Library {
    base: u64,
    /// Its `DllMain`, or zero if it has none.
    entry: u64,
    /// Its start-up has been called, or is being.
    started: bool,
    /// It asked, with `DisableThreadLibraryCalls`, not to be told about
    /// threads.
    quiet: bool,
    /// Placed with the program rather than loaded later. Its `reserved`
    /// argument is non-zero, which is how Windows tells a library it was
    /// loaded statically, and some libraries look.
    with_program: bool,
}

/// The libraries, under the loader lock. `DLL_TABLE` is only where the
/// kernel leaves the ones it has just placed: it writes there because it
/// cannot call in, and `take_placed` moves them here and empties it. So
/// the table bounds how many one load may bring, and nothing bounds how
/// many a process may have - VLC looks through some three hundred
/// plugins as it starts, and the sixty-fifth used to be placed and never
/// started.
///
/// The first so many are in the image, for a process that starts before
/// its heap is there; past them the list is on the heap.
struct Libraries {
    first: core::cell::UnsafeCell<[Library; FIRST]>,
    more: core::cell::UnsafeCell<*mut Library>,
    room: core::cell::UnsafeCell<usize>,
    count: core::cell::UnsafeCell<usize>,
}

// Only touched with the loader lock held.
unsafe impl Sync for Libraries {}

const FIRST: usize = 64;
const NOT_ONE: Library = Library { base: 0, entry: 0, started: false, quiet: false, with_program: false };

static LIBRARIES: Libraries = Libraries {
    first: core::cell::UnsafeCell::new([NOT_ONE; FIRST]),
    more: core::cell::UnsafeCell::new(core::ptr::null_mut()),
    room: core::cell::UnsafeCell::new(FIRST),
    count: core::cell::UnsafeCell::new(0),
};

/// How many libraries there are. With the loader lock held.
fn count() -> usize {
    unsafe { *LIBRARIES.count.get() }
}

/// Where the i-th is. With the loader lock held, and not kept across a
/// call that may load another: the list may have moved.
fn at(i: usize) -> *mut Library {
    unsafe {
        let more = *LIBRARIES.more.get();
        if more.is_null() { (LIBRARIES.first.get() as *mut Library).add(i) } else { more.add(i) }
    }
}

fn library(i: usize) -> Library {
    unsafe { at(i).read() }
}

/// Adds one to the end. False if there is no memory to grow into.
fn add(lib: Library) -> bool {
    unsafe {
        let n = count();
        if n == *LIBRARIES.room.get() {
            let room = n * 2;
            let grown = crate::mem::heap_alloc(room * core::mem::size_of::<Library>()) as *mut Library;
            if grown.is_null() {
                return false;
            }
            core::ptr::copy_nonoverlapping(at(0), grown, n);
            let old = *LIBRARIES.more.get();
            if !old.is_null() {
                crate::mem::heap_free(old as *mut u8);
            }
            *LIBRARIES.more.get() = grown;
            *LIBRARIES.room.get() = room;
        }
        at(n).write(lib);
        *LIBRARIES.count.get() = n + 1;
        true
    }
}

/// Moves what the kernel has placed since the last time out of
/// `DLL_TABLE` and onto the list.
///
/// With the loader lock held - and the kernel only places a library for
/// a thread that holds it (`LoadLibrary`, and `GetProcAddress` for a
/// function that is another library's), so nothing is being written
/// there while this reads.
fn take_placed(with_program: bool) {
    let n = DLL_COUNT.load(Ordering::Acquire).min(MAX_LIBRARIES);
    for i in 0..n {
        let placed = unsafe { (&raw const DLL_TABLE[i]).read() };
        if !add(Library { base: placed.base, entry: placed.entry, with_program, ..NOT_ONE }) {
            crate::wanted_by_putty::log_line(&[b"  kernel32: no memory to keep a library by - it will not be started"]);
        }
    }
    DLL_COUNT.store(0, Ordering::Release);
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
/// It is marked started before the call, not after. A `DllMain` that
/// loads another library comes back in here, and must find this one
/// already under way rather than start it a second time.
///
/// # Safety
/// Called with the loader lock held.
pub(crate) unsafe fn start_pending() -> Option<u64> {
    loop {
        take_placed(false);
        let Some(i) = (0..count()).find(|&i| !library(i).started) else { return None };
        unsafe { (*at(i)).started = true };
        let lib = library(i);
        let reserved = lib.with_program as u64;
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
///
/// # Safety
/// Called with the loader lock held.
pub(crate) unsafe fn settle() -> bool {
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
    take_placed(true);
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
    // Counted once: a library one of these calls loads is started with
    // this thread already there, and is not told of it again.
    for i in 0..count() {
        let lib = library(i);
        if !lib.started {
            continue;
        }
        unsafe { tls_callbacks(lib.base, DLL_THREAD_ATTACH, 0) };
        if lib.entry != 0 && !lib.quiet {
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
        for i in (0..count()).rev() {
            let lib = library(i);
            if !lib.started {
                continue;
            }
            unsafe { tls_callbacks(lib.base, DLL_THREAD_DETACH, 0) };
            if lib.entry != 0 && !lib.quiet {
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
    let _held = hold();
    take_placed(false);
    for i in 0..count() {
        if library(i).base == module as u64 {
            unsafe { (*at(i)).quiet = true };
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
