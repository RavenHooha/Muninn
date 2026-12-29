//! Locks, condition variables, and the objects a program waits on.
//!
//! These were counters. One thread ran, so a critical section that
//! nobody contended was always free and a wait for something only this
//! thread could change would have waited forever - so `Enter` counted,
//! `Leave` uncounted, and every wait returned. That stopped being true
//! the day a program could make a second thread, and it was hidden by
//! the programs that did: none of them shared anything a lock had to
//! protect. DXVK does. Its `dxvk::mutex` is an SRW lock, its
//! `recursive_mutex` a critical section, its `condition_variable` the
//! Windows one, and it runs a submission thread, a presenter and a
//! command-stream thread that hand work to each other through all
//! three. A lock that does not exclude is two threads in one queue's
//! bookkeeping at once.
//!
//! Everything here is built on one primitive: sleep while a word of
//! memory holds a value, and wake whoever sleeps on a word
//! (`SYS_ADDRESS`, which is what `WaitOnAddress` is on Windows too). The
//! word is always the authority. A waker changes it first and wakes
//! second; a sleeper names the value it saw, and the kernel arms the
//! sleep before it reads the word, so a change that lands in between
//! cancels the sleep rather than being slept through. Being woken means
//! only "look again", which is why every wait below is a loop.
//!
//! A program's threads all run on one core today, but they are
//! preempted by the timer at any instruction, so every state change is
//! still a single atomic operation - and nothing here assumes one core,
//! because the day a process spans two is not the day to find out.
//! Read-modify-writes are `AcqRel`/`SeqCst` on purpose: on x86 they are
//! all one locked instruction anyway, and the orderings document which
//! side of the lock each access belongs to.
//!
//! Named objects are names within the process: a second `Create` of a
//! name hands back the first object with ERROR_ALREADY_EXISTS and `Open`
//! finds it. What is not here: names shared between processes (two
//! processes making "the same" event get two events). Alertable waits
//! run the calling thread's APCs (apc.rs) and return WAIT_IO_COMPLETION.

use super::*;
use core::sync::atomic::{AtomicU64, AtomicI32};

const SYS_ADDRESS: u64 = 60;

const ERROR_TIMEOUT: u32 = 1460;
const ERROR_NOT_OWNER: u32 = 288;
const ERROR_TOO_MANY_POSTS: u32 = 298;
const INFINITE: u32 = 0xFFFF_FFFF;
const WAIT_TIMEOUT: u32 = 0x102;
const WAIT_FAILED: u32 = 0xFFFF_FFFF;

// ---- the primitive ---------------------------------------------------

/// Milliseconds since boot, in sixty-four bits so a deadline computed
/// from it cannot wrap. `GetTickCount` wraps after 49 days and a wait
/// that straddles the wrap would end at once.
fn now_ms() -> u64 {
    (unsafe { call(SYS_UPTIME, 0, 0, 0) }) / (clock_hz() / 1000).max(1)
}

/// When a wait of `ms` milliseconds begun now ends, or `None` for ever.
fn deadline(ms: u32) -> Option<u64> {
    if ms == INFINITE { None } else { Some(now_ms() + ms as u64) }
}

fn expired(deadline: Option<u64>) -> bool {
    matches!(deadline, Some(d) if now_ms() >= d)
}

/// Sleeps while the 32-bit word at `at` holds `seen`, until it changes or
/// the deadline passes. Returns false only for the deadline.
///
/// One kernel call can come back without anything having changed - the
/// scheduler's backstop wakes every sleeper within a millisecond - so
/// this loops, and the deadline is kept here rather than in the kernel.
fn wait_while(at: *const u32, seen: u32, deadline: Option<u64>) -> bool {
    loop {
        if unsafe { (*(at as *const AtomicU32)).load(Ordering::Acquire) } != seen {
            return true;
        }
        if expired(deadline) {
            return false;
        }
        let r = unsafe { call(SYS_ADDRESS, 4, at as u64, seen as u64) };
        if r == u64::MAX {
            // Refused - unaligned or unmapped, either of which is the
            // caller's bug. Yield rather than spin, so the loop still
            // terminates when the word changes.
            unsafe { call(SYS_YIELD, 0, 0, 0) };
        }
    }
}

/// Wakes everything sleeping on a word. Always everything: which waiter
/// should win is decided by the word, not by the waker, and a waker that
/// picked would sometimes pick one that then finds nothing to do while
/// another that could have proceeded stays asleep.
fn wake(at: *const c_void) {
    unsafe { call(SYS_ADDRESS, 0, at as u64, 0) };
}

/// Sleeps until the value at an address stops matching a given one, or
/// the time runs out.
///
/// This polled: it yielded and looked again, which was correct and kept
/// the core busy for as long as anything waited. It now sleeps in the
/// kernel until somebody calls `WakeByAddress*` on the address - or for
/// at most a millisecond, after which it looks again, so a program that
/// changes the value and never calls wake is still noticed.
#[unsafe(no_mangle)]
pub extern "win64" fn WaitOnAddress(
    address: *mut c_void,
    compare: *mut c_void,
    size: usize,
    ms: u32,
) -> i32 {
    if address.is_null() || compare.is_null() || !matches!(size, 1 | 2 | 4 | 8) {
        set_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    // Volatile, because the whole point is that another thread writes it.
    let read = |at: *const c_void| -> u64 {
        unsafe {
            match size {
                1 => (at as *const u8).read_volatile() as u64,
                2 => (at as *const u16).read_volatile() as u64,
                4 => (at as *const u32).read_volatile() as u64,
                _ => (at as *const u64).read_volatile(),
            }
        }
    };
    let want = read(compare);
    let until = deadline(ms);
    loop {
        if read(address) != want {
            return 1;
        }
        if expired(until) {
            set_error(ERROR_TIMEOUT);
            return 0;
        }
        if unsafe { call(SYS_ADDRESS, size as u64, address as u64, want) } == u64::MAX {
            // Unaligned: the kernel will not sleep on a word that
            // straddles two, so fall back to looking again after a yield.
            unsafe { call(SYS_YIELD, 0, 0, 0) };
        }
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn WakeByAddressSingle(address: *mut c_void) {
    // Wakes all of them, which `WaitOnAddress`'s contract allows - a
    // waiter may always return without the value having changed, and
    // each one re-reads the value and goes back to sleep if it has not.
    wake(address);
}

#[unsafe(no_mangle)]
pub extern "win64" fn WakeByAddressAll(address: *mut c_void) {
    wake(address);
}

// ---- a plain mutex, the part every lock below shares -----------------
//
// One 32-bit word: 0 free, 1 held, 2 held and somebody may be asleep
// waiting for it. The third state is what lets an uncontended release
// skip the kernel entirely: only a release that finds a 2 has anybody
// to wake. A waiter always writes 2 before it sleeps, so a release can
// never miss one - at worst it wakes a thread that has since given up.

fn mutex_try(word: &AtomicU32) -> bool {
    word.compare_exchange(0, 1, Ordering::Acquire, Ordering::Relaxed).is_ok()
}

/// Takes the mutex, or gives up at the deadline. True if it was taken.
pub(crate) fn mutex_lock(word: &AtomicU32, until: Option<u64>) -> bool {
    if mutex_try(word) {
        return true;
    }
    loop {
        // Marking it contended and taking it are one exchange: if the
        // previous value was 0 the lock was free and is now ours (held
        // with the contended mark, which costs one unnecessary wake on
        // release and is never wrong).
        if word.swap(2, Ordering::Acquire) == 0 {
            return true;
        }
        if !wait_while(word.as_ptr(), 2, until) {
            return false;
        }
    }
}

pub(crate) fn mutex_unlock(word: &AtomicU32) {
    if word.swap(0, Ordering::Release) == 2 {
        wake(word.as_ptr() as *const c_void);
    }
}

// ---- critical sections -----------------------------------------------
//
// The layout is Windows' own, because programs allocate these themselves
// and some read the fields: forty bytes, the debug pointer, a lock
// count, a recursion count, the owning thread, a semaphore handle and a
// spin count. What the lock count *means* is this file's business - it
// is the mutex word above, and zero is free, so a section that a
// program zeroed rather than initialised still works. `OwningThread`
// holds the owner's thread id, as on Windows.

#[repr(C)]
pub struct CriticalSection {
    pub debug: *mut c_void,
    pub lock_count: i32,
    pub recursion_count: i32,
    pub owner: *mut c_void,
    pub semaphore: *mut c_void,
    pub spin_count: u64,
}

unsafe fn cs_word<'a>(cs: *mut CriticalSection) -> &'a AtomicU32 {
    unsafe { &*(&raw mut (*cs).lock_count as *const AtomicU32) }
}

unsafe fn cs_owner<'a>(cs: *mut CriticalSection) -> &'a AtomicU64 {
    unsafe { &*(&raw mut (*cs).owner as *const AtomicU64) }
}

unsafe fn cs_depth<'a>(cs: *mut CriticalSection) -> &'a AtomicI32 {
    unsafe { &*(&raw mut (*cs).recursion_count as *const AtomicI32) }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn InitializeCriticalSection(cs: *mut CriticalSection) {
    if cs.is_null() {
        return;
    }
    unsafe {
        (*cs).debug = core::ptr::null_mut();
        cs_word(cs).store(0, Ordering::Relaxed);
        cs_depth(cs).store(0, Ordering::Relaxed);
        cs_owner(cs).store(0, Ordering::Relaxed);
        (*cs).semaphore = core::ptr::null_mut();
        (*cs).spin_count = 0;
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn InitializeCriticalSectionAndSpinCount(
    cs: *mut CriticalSection,
    spin: u32,
) -> i32 {
    unsafe {
        InitializeCriticalSection(cs);
        // Remembered, not used. Spinning before sleeping pays off when
        // the holder is running on another core; every thread of a
        // process here shares one, so the holder cannot release while
        // the waiter spins.
        if !cs.is_null() {
            (*cs).spin_count = spin as u64;
        }
    }
    1
}

/// Recursive, as the Windows one is: the owner entering again only
/// deepens the count. The owner check reads a field only the owner
/// writes its own id into, so a thread can never mistake itself for the
/// owner - another thread's id or zero is all it can see otherwise.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn EnterCriticalSection(cs: *mut CriticalSection) {
    if cs.is_null() {
        return;
    }
    let me = GetCurrentThreadId() as u64;
    unsafe {
        if cs_owner(cs).load(Ordering::Relaxed) == me {
            cs_depth(cs).fetch_add(1, Ordering::Relaxed);
            return;
        }
        mutex_lock(cs_word(cs), None);
        cs_owner(cs).store(me, Ordering::Relaxed);
        cs_depth(cs).store(1, Ordering::Relaxed);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn TryEnterCriticalSection(cs: *mut CriticalSection) -> i32 {
    if cs.is_null() {
        return 0;
    }
    let me = GetCurrentThreadId() as u64;
    unsafe {
        if cs_owner(cs).load(Ordering::Relaxed) == me {
            cs_depth(cs).fetch_add(1, Ordering::Relaxed);
            return 1;
        }
        if !mutex_try(cs_word(cs)) {
            return 0;
        }
        cs_owner(cs).store(me, Ordering::Relaxed);
        cs_depth(cs).store(1, Ordering::Relaxed);
    }
    1
}

/// Leaving a section this thread does not hold is a program bug, and
/// Windows' answer to it is undefined. Here it is ignored, which is the
/// one answer that cannot release a lock out from under its real owner.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn LeaveCriticalSection(cs: *mut CriticalSection) {
    if cs.is_null() {
        return;
    }
    unsafe {
        if cs_owner(cs).load(Ordering::Relaxed) != GetCurrentThreadId() as u64 {
            return;
        }
        if cs_depth(cs).fetch_sub(1, Ordering::Relaxed) > 1 {
            return;
        }
        // Owner cleared before the word is, so that the next owner's
        // store of its own id cannot be overwritten by this one's zero.
        cs_owner(cs).store(0, Ordering::Relaxed);
        mutex_unlock(cs_word(cs));
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn DeleteCriticalSection(_cs: *mut CriticalSection) {
    // Nothing was allocated for it: the whole lock lives in the forty
    // bytes the program owns.
}

// ---- slim reader/writer locks ----------------------------------------
//
// Pointer-sized and zero when free, which is `SRWLOCK_INIT` - so a lock
// in static memory needs no initialising call, and many programs make
// none. The low 32 bits are the state: the top bit says a writer holds
// it, the next says somebody may be asleep, and the rest count readers.
//
// Readers are admitted whenever no writer holds the lock, so a steady
// stream of readers can keep a writer waiting. Windows does not promise
// fairness either, and DXVK takes these only exclusively; when something
// shared-heavy arrives this is the place to make writers block new
// readers.

const SRW_WRITER: u32 = 1 << 31;
const SRW_SLEEPERS: u32 = 1 << 30;
const SRW_READERS: u32 = SRW_SLEEPERS - 1;

unsafe fn srw_word<'a>(lock: *mut u64) -> &'a AtomicU32 {
    unsafe { &*(lock as *const AtomicU32) }
}

/// Marks the lock as having a sleeper and sleeps until its state moves.
fn srw_sleep(word: &AtomicU32, seen: u32) {
    let marked = seen | SRW_SLEEPERS;
    if seen & SRW_SLEEPERS == 0
        && word
            .compare_exchange(seen, marked, Ordering::Relaxed, Ordering::Relaxed)
            .is_err()
    {
        // It moved while we looked; look again rather than sleep.
        return;
    }
    wait_while(word.as_ptr(), marked, None);
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn InitializeSRWLock(lock: *mut u64) {
    if !lock.is_null() {
        unsafe { lock.write_volatile(0) };
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn TryAcquireSRWLockExclusive(lock: *mut u64) -> u8 {
    let word = unsafe { srw_word(lock) };
    let s = word.load(Ordering::Relaxed);
    if s & (SRW_WRITER | SRW_READERS) != 0 {
        return 0;
    }
    word.compare_exchange(s, s | SRW_WRITER, Ordering::Acquire, Ordering::Relaxed)
        .is_ok() as u8
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn AcquireSRWLockExclusive(lock: *mut u64) {
    let word = unsafe { srw_word(lock) };
    loop {
        let s = word.load(Ordering::Relaxed);
        if s & (SRW_WRITER | SRW_READERS) == 0 {
            if word
                .compare_exchange(s, s | SRW_WRITER, Ordering::Acquire, Ordering::Relaxed)
                .is_ok()
            {
                return;
            }
            continue;
        }
        srw_sleep(word, s);
    }
}

/// Clears the writer bit and the sleeper mark together, and wakes if
/// the mark was set. Any sleeper that still cannot proceed puts the mark
/// back before it sleeps again.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn ReleaseSRWLockExclusive(lock: *mut u64) {
    let word = unsafe { srw_word(lock) };
    let was = word.fetch_and(!(SRW_WRITER | SRW_SLEEPERS), Ordering::Release);
    if was & SRW_SLEEPERS != 0 {
        wake(lock as *const c_void);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn TryAcquireSRWLockShared(lock: *mut u64) -> u8 {
    let word = unsafe { srw_word(lock) };
    loop {
        let s = word.load(Ordering::Relaxed);
        if s & SRW_WRITER != 0 || s & SRW_READERS == SRW_READERS {
            return 0;
        }
        if word
            .compare_exchange(s, s + 1, Ordering::Acquire, Ordering::Relaxed)
            .is_ok()
        {
            return 1;
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn AcquireSRWLockShared(lock: *mut u64) {
    let word = unsafe { srw_word(lock) };
    loop {
        let s = word.load(Ordering::Relaxed);
        if s & SRW_WRITER == 0 && s & SRW_READERS != SRW_READERS {
            if word
                .compare_exchange(s, s + 1, Ordering::Acquire, Ordering::Relaxed)
                .is_ok()
            {
                return;
            }
            continue;
        }
        srw_sleep(word, s);
    }
}

/// The last reader out wakes the sleepers; earlier ones leave them be,
/// because a writer cannot get in while any reader remains.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn ReleaseSRWLockShared(lock: *mut u64) {
    let word = unsafe { srw_word(lock) };
    loop {
        let s = word.load(Ordering::Relaxed);
        let last = s & SRW_READERS == 1;
        let next = if last { (s - 1) & !SRW_SLEEPERS } else { s - 1 };
        if word
            .compare_exchange(s, next, Ordering::Release, Ordering::Relaxed)
            .is_ok()
        {
            if last && s & SRW_SLEEPERS != 0 {
                wake(lock as *const c_void);
            }
            return;
        }
    }
}

// ---- condition variables ---------------------------------------------
//
// Pointer-sized and zero when free, like the SRW lock. The low half is a
// sequence number every wake advances; the high half counts sleepers.
// A sleeper reads the sequence while it still holds the lock, releases
// the lock, and sleeps until the number moves - so a wake that happens
// after the release but before the sleep still moves the number and is
// not lost, which is the whole difficulty with condition variables.
//
// The count is there so a wake with nobody asleep - DXVK signals after
// every queued item whether or not its worker is waiting - costs one
// atomic add and no call into the kernel. Both sides publish first and
// look second (`SeqCst`), so at least one of them sees the other: either
// the waker sees the sleeper's count and wakes, or the sleeper's read of
// the sequence already includes the wake - in which case the wake came
// before the sleeper began waiting and was never owed to it.
//
// `Wake` wakes every sleeper rather than one. Each re-takes the lock and
// re-checks its predicate, which every caller of a condition variable
// must do anyway: Windows documents spurious wakes.

const CV_SLEEPER: u64 = 1 << 32;

unsafe fn cv_word<'a>(cv: *mut u64) -> &'a AtomicU64 {
    unsafe { &*(cv as *const AtomicU64) }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn InitializeConditionVariable(cv: *mut u64) {
    if !cv.is_null() {
        unsafe { cv.write_volatile(0) };
    }
}

/// Shared between the SRW and critical-section forms: the lock is given
/// up and retaken by the two closures, and everything else is the same.
///
/// An infinite sleep wakes every 100 ms and says it was woken - the
/// spurious wakeup Windows documents a condition variable may give, and
/// every caller must loop on its predicate for. DXVK's presenter sleeps
/// on a predicate that also asks whether the device is lost, but only a
/// present notifies it, and after a loss it presents no more: without
/// the wakeup its main thread slept for ever (2026-12-23).
unsafe fn cv_sleep(cv: *mut u64, ms: u32, release: impl FnOnce(), retake: impl FnOnce()) -> i32 {
    const RECHECK_MS: u32 = 100;
    let word = unsafe { cv_word(cv) };
    let until = deadline(if ms == INFINITE { RECHECK_MS } else { ms });
    let seen = word.fetch_add(CV_SLEEPER, Ordering::SeqCst) as u32;
    release();
    let woken = wait_while(cv as *const u32, seen, until);
    word.fetch_sub(CV_SLEEPER, Ordering::SeqCst);
    retake();
    if woken || ms == INFINITE {
        1
    } else {
        set_error(ERROR_TIMEOUT);
        0
    }
}

fn cv_wake(cv: *mut u64) {
    let word = unsafe { cv_word(cv) };
    // Only the low half is the sequence, and it is allowed to wrap; an
    // add that carried into the sleeper count would invent a sleeper.
    let mut s = word.load(Ordering::Relaxed);
    loop {
        let next = (s & !0xFFFF_FFFF) | ((s as u32).wrapping_add(1) as u64);
        match word.compare_exchange_weak(s, next, Ordering::SeqCst, Ordering::Relaxed) {
            Ok(_) => break,
            Err(now) => s = now,
        }
    }
    if word.load(Ordering::SeqCst) >> 32 != 0 {
        wake(cv as *const c_void);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SleepConditionVariableSRW(
    cv: *mut u64,
    lock: *mut u64,
    ms: u32,
    flags: u32,
) -> i32 {
    // CONDITION_VARIABLE_LOCKMODE_SHARED: the lock is held shared.
    let shared = flags & 1 != 0;
    unsafe {
        cv_sleep(
            cv,
            ms,
            || if shared { ReleaseSRWLockShared(lock) } else { ReleaseSRWLockExclusive(lock) },
            || if shared { AcquireSRWLockShared(lock) } else { AcquireSRWLockExclusive(lock) },
        )
    }
}

/// The critical section form. A section entered recursively is released
/// all the way and re-entered to the same depth, so the caller holds it
/// exactly as it did before - Windows requires a single entry here, and
/// this makes the deeper case work rather than deadlock.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SleepConditionVariableCS(
    cv: *mut u64,
    cs: *mut CriticalSection,
    ms: u32,
) -> i32 {
    let depth = unsafe { cs_depth(cs).load(Ordering::Relaxed) }.max(1);
    unsafe {
        cv_sleep(
            cv,
            ms,
            || {
                for _ in 0..depth {
                    LeaveCriticalSection(cs);
                }
            },
            || {
                for _ in 0..depth {
                    EnterCriticalSection(cs);
                }
            },
        )
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn WakeConditionVariable(cv: *mut u64) {
    cv_wake(cv);
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn WakeAllConditionVariable(cv: *mut u64) {
    cv_wake(cv);
}

// ---- events, semaphores and mutexes ----------------------------------
//
// The three objects a program refers to by handle and waits on with
// `WaitForSingleObject`. There is no handle table in the kernel for
// them, and none is needed: they are words of this process's memory and
// nothing outside the process can name them. So they live in a fixed
// table here, and a handle is a place in a second table, of handles,
// which names a slot in the first - with a mark in its high byte.
//
// The handle was the slot itself, so a name opened twice gave the same
// number twice and a duplicate was the original: closing either took
// the other's handle with it (MISTAKES.md, 2026-12-24). Now each handle
// is its own place, and an object counts its handles and goes with the
// last.
//
// Each slot's `state` is the word waiters sleep on:
//   an event      - 1 set, 0 not;
//   a semaphore   - the count;
//   a mutex       - 0 free, otherwise held (`owner` says by whom).

const SYNC_MARK: usize = 0x5900_0000;
const SYNC_SLOTS: usize = 1024;

const KIND_FREE: u32 = 0;
const KIND_EVENT_MANUAL: u32 = 1;
const KIND_EVENT_AUTO: u32 = 2;
const KIND_SEMAPHORE: u32 = 3;
const KIND_MUTEX: u32 = 4;
/// Claimed and not yet filled in: no other creator can take it, and no
/// waiter treats it as an object yet.
const KIND_CLAIMED: u32 = 5;
/// Waitable timers: signalled when their due time passes, which is
/// noticed by whoever looks - a wait, or the next look after a nap -
/// rather than by a clock interrupt of their own.
const KIND_TIMER_MANUAL: u32 = 6;
const KIND_TIMER_AUTO: u32 = 7;

struct Object {
    kind: AtomicU32,
    state: AtomicU32,
    /// A semaphore's ceiling, or a mutex's recursion depth.
    extra: AtomicU32,
    /// The thread holding a mutex.
    owner: AtomicU32,
    /// Handles open on it: a name opened twice is one object with two
    /// handles, and it ends when the last is closed.
    refs: AtomicU32,
    /// A timer's due time in the processor's clock, 0 when it is not
    /// set, and the period that moves it on each time it fires.
    due: AtomicU64,
    period: AtomicU64,
    /// A timer's completion routine and its argument, and the thread
    /// that set it - the one the routine is queued to as an APC.
    apc_routine: AtomicU64,
    apc_argument: AtomicU64,
    apc_thread: AtomicU32,
}

static OBJECTS: [Object; SYNC_SLOTS] = [const {
    Object {
        kind: AtomicU32::new(KIND_FREE),
        state: AtomicU32::new(0),
        extra: AtomicU32::new(0),
        owner: AtomicU32::new(0),
        refs: AtomicU32::new(0),
        due: AtomicU64::new(0),
        period: AtomicU64::new(0),
        apc_routine: AtomicU64::new(0),
        apc_argument: AtomicU64::new(0),
        apc_thread: AtomicU32::new(0),
    }
}; SYNC_SLOTS];

/// Handles open at once, on any of the objects.
const SYNC_HANDLES: usize = 4096;

/// By handle: the object's slot plus one, 0 for a free place.
static HANDLES: [AtomicU32; SYNC_HANDLES] = [const { AtomicU32::new(0) }; SYNC_HANDLES];

/// Whether a handle has this mark, for `CloseHandle` and the waits.
pub fn is_sync_handle(handle: Handle) -> bool {
    (handle as usize) & 0xFF00_0000 == SYNC_MARK
}

/// The slot an open handle names.
fn slot_of(handle: Handle) -> Option<usize> {
    if !is_sync_handle(handle) {
        return None;
    }
    let slot = HANDLES.get(((handle as usize) & 0x00FF_FFFF) >> 2)?.load(Ordering::Acquire);
    (slot != 0).then(|| slot as usize - 1)
}

fn object(handle: Handle) -> Option<&'static Object> {
    let o = OBJECTS.get(slot_of(handle)?)?;
    match o.kind.load(Ordering::Acquire) {
        KIND_FREE | KIND_CLAIMED => None,
        _ => Some(o),
    }
}

/// Whether a handle is an open one on one of these.
pub fn is_open(handle: Handle) -> bool {
    object(handle).is_some()
}

/// A new handle on a slot whose count already includes it. Null when
/// every place is taken.
fn new_handle(slot: usize) -> Handle {
    for (i, h) in HANDLES.iter().enumerate() {
        if h.compare_exchange(0, slot as u32 + 1, Ordering::AcqRel, Ordering::Relaxed).is_ok() {
            return (SYNC_MARK | i << 2) as Handle;
        }
    }
    core::ptr::null_mut()
}

/// `DuplicateHandle` for one of these: one more handle on the object.
pub fn duplicate(handle: Handle) -> Result<Handle, u32> {
    let slot = slot_of(handle).filter(|_| object(handle).is_some()).ok_or(ERROR_INVALID_HANDLE)?;
    let h = reopen(slot);
    if h.is_null() { Err(ERROR_NOT_ENOUGH_MEMORY) } else { Ok(h) }
}

fn make(kind: u32, state: u32, extra: u32, owner: u32) -> Handle {
    for (i, o) in OBJECTS.iter().enumerate() {
        if o.kind
            .compare_exchange(KIND_FREE, KIND_CLAIMED, Ordering::Acquire, Ordering::Relaxed)
            .is_ok()
        {
            o.state.store(state, Ordering::Relaxed);
            o.extra.store(extra, Ordering::Relaxed);
            o.owner.store(owner, Ordering::Relaxed);
            o.refs.store(1, Ordering::Relaxed);
            o.due.store(0, Ordering::Relaxed);
            o.period.store(0, Ordering::Relaxed);
            o.apc_routine.store(0, Ordering::Relaxed);
            o.apc_thread.store(0, Ordering::Relaxed);
            o.kind.store(kind, Ordering::Release);
            let h = new_handle(i);
            if h.is_null() {
                o.kind.store(KIND_FREE, Ordering::Release);
                break;
            }
            return h;
        }
    }
    set_error(ERROR_NOT_ENOUGH_MEMORY);
    core::ptr::null_mut()
}

/// `CloseHandle` for one of these: the handle goes, and the object with
/// its last handle. A thread still waiting on an object whose last handle
/// is closed keeps waiting on a slot that may be reused - which on
/// Windows is equally the program's bug, since closing a handle another
/// thread is waiting on is undefined there too.
pub fn close(handle: Handle) -> i32 {
    let place = HANDLES.get(((handle as usize) & 0x00FF_FFFF) >> 2).filter(|_| is_sync_handle(handle));
    let slot = match place.map(|p| p.swap(0, Ordering::AcqRel)) {
        Some(s) if s != 0 => s as usize - 1,
        _ => {
            set_error(ERROR_INVALID_HANDLE);
            return 0;
        }
    };
    let o = &OBJECTS[slot];
    if o.refs.fetch_sub(1, Ordering::AcqRel) <= 1 {
        // A closed timer fires no more routines.
        set_timer_routine(o, 0, 0);
        forget_name(slot);
        o.kind.store(KIND_FREE, Ordering::Release);
    }
    1
}

/// Tries to take one object without waiting: consumes an auto-reset
/// event's signal or one unit of a semaphore, or takes a mutex. True if
/// a wait on it would be satisfied now.
fn try_take(o: &Object, me: u32) -> bool {
    match o.kind.load(Ordering::Acquire) {
        KIND_TIMER_MANUAL => {
            fire_if_due(o);
            o.state.load(Ordering::Acquire) != 0
        }
        KIND_TIMER_AUTO => {
            fire_if_due(o);
            o.state.compare_exchange(1, 0, Ordering::Acquire, Ordering::Relaxed).is_ok()
        }
        KIND_EVENT_MANUAL => o.state.load(Ordering::Acquire) != 0,
        KIND_EVENT_AUTO => o
            .state
            .compare_exchange(1, 0, Ordering::Acquire, Ordering::Relaxed)
            .is_ok(),
        KIND_SEMAPHORE => {
            let mut n = o.state.load(Ordering::Relaxed);
            while n > 0 {
                match o.state.compare_exchange_weak(n, n - 1, Ordering::Acquire, Ordering::Relaxed) {
                    Ok(_) => return true,
                    Err(now) => n = now,
                }
            }
            false
        }
        KIND_MUTEX => {
            if o.owner.load(Ordering::Relaxed) == me {
                o.extra.fetch_add(1, Ordering::Relaxed);
                return true;
            }
            if o.state.compare_exchange(0, 1, Ordering::Acquire, Ordering::Relaxed).is_ok() {
                o.owner.store(me, Ordering::Relaxed);
                o.extra.store(1, Ordering::Relaxed);
                return true;
            }
            false
        }
        _ => false,
    }
}

/// Gives back what `try_take` took, for a wait-for-all that got some of
/// its objects and not the rest.
fn give_back(o: &Object) {
    match o.kind.load(Ordering::Acquire) {
        KIND_EVENT_AUTO => {
            o.state.store(1, Ordering::Release);
            wake(o.state.as_ptr() as *const c_void);
        }
        KIND_TIMER_AUTO => {
            o.state.store(1, Ordering::Release);
            wake(o.due.as_ptr() as *const c_void);
        }
        KIND_SEMAPHORE => {
            o.state.fetch_add(1, Ordering::Release);
            wake(o.state.as_ptr() as *const c_void);
        }
        KIND_MUTEX => release_mutex(o),
        _ => {}
    }
}

fn release_mutex(o: &Object) {
    if o.extra.fetch_sub(1, Ordering::Relaxed) > 1 {
        return;
    }
    o.owner.store(0, Ordering::Relaxed);
    o.state.store(0, Ordering::Release);
    wake(o.state.as_ptr() as *const c_void);
}

// ---- waiting ---------------------------------------------------------------

/// The kernel's part of a wait on something of its own (kernel/src/wait.rs):
/// takes it if it can be had, or says whether it may be waited on.
const SYS_SYNC: u64 = 114;
const TAKE: u64 = 0;
const MAY_WAIT: u64 = 1;
const SYS_WAIT: u64 = 115;
const FAILED: u64 = 0xFFFF_FFFF_0000_0000;

fn kernels(op: u64, handle: Handle) -> Result<bool, u32> {
    let answer = unsafe { call(SYS_SYNC, op, handle as u64, 0) };
    if answer & FAILED == FAILED { Err(answer as u32) } else { Ok(answer == 0) }
}

/// One thing a sleep ends by, as the kernel has it: a handle of its own, or
/// a word that no longer holds what it did.
#[repr(C)]
#[derive(Clone, Copy)]
struct Item {
    /// 0 for a handle, or how many bytes the word has.
    what: u64,
    at: u64,
    seen: u64,
}

/// Every handle there can be in one wait, and this thread's APCs.
const MOST: usize = 65;

/// One sleep, for whichever of several things is first.
///
/// What a word held is read before it is looked at whether to wait at all,
/// so a change in between ends the sleep before it begins.
pub struct Sleep {
    items: [core::mem::MaybeUninit<Item>; MOST],
    n: usize,
    until: u64,
}

impl Sleep {
    /// Until the clock says so, if nothing else comes: a `moment`.
    pub fn until(until: u64) -> Sleep {
        Sleep { items: [const { core::mem::MaybeUninit::uninit() }; MOST], n: 0, until }
    }

    fn on(&mut self, what: u64, at: u64, seen: u64) {
        self.items[self.n].write(Item { what, at, seen });
        self.n += 1;
    }

    pub fn word(&mut self, word: &AtomicU32, seen: u32) {
        self.on(4, word.as_ptr() as u64, seen as u64);
    }

    /// This thread's APCs too. False where one is waiting already.
    pub fn apcs(&mut self) -> bool {
        if let Some(due) = next_apc_timer() {
            self.until = self.until.min(due);
        }
        let Some(word) = crate::apc::my_word() else { return true };
        self.word(word, 0);
        word.load(Ordering::Acquire) == 0
    }

    /// One handle of a wait that was not satisfied. False where it is by
    /// now.
    fn handle(&mut self, handle: Handle) -> bool {
        let Some(o) = object(handle) else {
            self.on(0, handle as u64, 0);
            return true;
        };
        let kind = o.kind.load(Ordering::Relaxed);
        if is_timer(kind) {
            // It changes when it fires as well as when it is set.
            let due = o.due.load(Ordering::Acquire);
            self.on(8, o.due.as_ptr() as u64, due);
            if due != 0 {
                self.until = self.until.min(due);
            }
            return o.state.load(Ordering::Acquire) == 0;
        }
        let seen = o.state.load(Ordering::Acquire);
        self.word(&o.state, seen);
        // Held is what a mutex is waited for in; the others are at zero.
        if kind == KIND_MUTEX { seen != 0 } else { seen == 0 }
    }

    /// Sleeps. Afterwards it is worth looking again, whatever ended it.
    pub fn now(self) {
        let answer = unsafe { call(SYS_WAIT, self.items.as_ptr() as u64, self.n as u64, self.until) };
        if self.n == 0 || answer & FAILED == FAILED {
            // A handle closed meanwhile, which whoever looks again finds
            // out. Not a spin until then.
            unsafe { call(SYS_REST, 1, 1, 0) };
        }
    }
}

fn cycles_now() -> u64 {
    unsafe { call(SYS_UPTIME, 0, 0, 0) }
}

/// When a wait of `ms` milliseconds begun now is over, by the clock the
/// kernel keeps; `u64::MAX` for never.
pub fn moment(ms: u32) -> u64 {
    if ms == INFINITE {
        return u64::MAX;
    }
    cycles_now() + (ms as u128 * clock_hz() as u128 / 1000) as u64
}

pub fn is_past(until: u64) -> bool {
    until != u64::MAX && cycles_now() >= until
}

/// Whether a wait may be given a handle: one that is open, of a kind that
/// can be waited on, and that allows it. A closed handle, or a number that
/// was never one, is WAIT_FAILED with ERROR_INVALID_HANDLE.
fn waitable(handle: Handle) -> Result<(), u32> {
    if is_sync_handle(handle) {
        object(handle).map(|_| ()).ok_or(ERROR_INVALID_HANDLE)
    } else if crate::handles::is_task(handle) {
        kernels(MAY_WAIT, handle).map(|_| ())
    } else {
        crate::handles::kind_of(handle).map(|_| ()).ok_or(ERROR_INVALID_HANDLE)
    }
}

/// Takes what a wait on a handle takes, if it can be had now.
fn take(handle: Handle, me: u32) -> Result<bool, u32> {
    if let Some(o) = object(handle) {
        return Ok(try_take(o, me));
    }
    if crate::handles::is_task(handle) {
        return kernels(TAKE, handle);
    }
    // A file, a pipe or the console is always signalled here; an object
    // that is gone never.
    if is_sync_handle(handle) { Err(ERROR_INVALID_HANDLE) } else { Ok(true) }
}

/// Waiting for any returns the index of the first that is satisfied;
/// waiting for all returns once every one is, having taken all of them
/// together; a timeout returns WAIT_TIMEOUT.
///
/// For "all", the objects are taken one by one and given back if a later
/// one cannot be had, then tried again - so no thread ever holds part of
/// a set while sleeping for the rest, which is the deadlock taking them
/// in turn would otherwise build.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn WaitForMultipleObjects(
    count: u32,
    handles: *const Handle,
    all: i32,
    ms: u32,
) -> u32 {
    unsafe { wait_for(count, handles, all, ms, false) }
}

/// The wait itself, alertable or not. Alertable, the objects are looked
/// at first - one that is already signalled satisfies the wait, as on
/// Windows - and then the APC queue: anything in it is run and the wait
/// returns WAIT_IO_COMPLETION without having taken an object.
pub unsafe fn wait_for(
    count: u32,
    handles: *const Handle,
    all: i32,
    ms: u32,
    alertable: bool,
) -> u32 {
    if count == 0 || count > 64 || handles.is_null() {
        set_error(ERROR_INVALID_PARAMETER);
        return WAIT_FAILED;
    }
    let list = unsafe { core::slice::from_raw_parts(handles, count as usize) };
    match wait_on(list, all != 0, ms, alertable) {
        Ok(answer) => answer,
        Err(code) => {
            set_error(code);
            WAIT_FAILED
        }
    }
}

fn wait_on(list: &[Handle], all: bool, ms: u32, alertable: bool) -> Result<u32, u32> {
    for &h in list {
        waitable(h)?;
    }
    let me = GetCurrentThreadId();
    let mut until = None;
    loop {
        // How many could be had, where it takes all of them.
        let mut got = 0;
        if all {
            while got < list.len() && take(list[got], me)? {
                got += 1;
            }
            if got == list.len() {
                return Ok(0);
            }
            for &h in &list[..got] {
                if let Some(o) = object(h) {
                    give_back(o);
                }
            }
        } else {
            for (i, &h) in list.iter().enumerate() {
                if take(h, me)? {
                    return Ok(i as u32);
                }
            }
        }
        if alertable && crate::apc::deliver() {
            return Ok(crate::apc::WAIT_IO_COMPLETION);
        }
        // The clock is asked only by a wait that has to go on.
        if ms == 0 {
            return Ok(WAIT_TIMEOUT);
        }
        let until = *until.get_or_insert_with(|| moment(ms));
        if is_past(until) {
            return Ok(WAIT_TIMEOUT);
        }
        let mut sleep = Sleep::until(until);
        // All of them cannot be had before the one that could not.
        let missing = if all { &list[got..=got] } else { list };
        let wait = missing.iter().all(|&h| sleep.handle(h)) && (!alertable || sleep.apcs());
        if wait {
            sleep.now();
        }
    }
}

/// Waits on one handle: a thread, a process, an event, a semaphore or a
/// mutex.
#[unsafe(no_mangle)]
pub extern "win64" fn WaitForSingleObject(handle: Handle, ms: u32) -> u32 {
    unsafe { WaitForMultipleObjects(1, &handle, 0, ms) }
}

/// The same wait. It returned 0 without waiting, which DXVK's
/// `thread::join` took for "the thread has finished" while it was still
/// running. Alertable, it also runs this thread's APCs (apc.rs).
#[unsafe(no_mangle)]
pub extern "win64" fn WaitForSingleObjectEx(handle: Handle, ms: u32, alertable: i32) -> u32 {
    unsafe { wait_for(1, &handle, 0, ms, alertable != 0) }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn WaitForMultipleObjectsEx(
    count: u32,
    handles: *const Handle,
    all: i32,
    ms: u32,
    alertable: i32,
) -> u32 {
    unsafe { wait_for(count, handles, all, ms, alertable != 0) }
}

/// `SignalObjectAndWait`: signals one object - sets an event, releases
/// a semaphore by one or a mutex this thread holds - then waits on
/// another, alertably if asked. Windows does the two as one step so no
/// other thread can see the signal before the wait has begun; here a
/// thread woken by the signal may run before this one sleeps, which a
/// waiter cannot tell apart from being slow to look.
#[unsafe(no_mangle)]
pub extern "win64" fn SignalObjectAndWait(signal: Handle, wait: Handle, ms: u32, alertable: i32) -> u32 {
    let Some(o) = object(signal) else {
        set_error(ERROR_INVALID_HANDLE);
        return WAIT_FAILED;
    };
    let kind = o.kind.load(Ordering::Acquire);
    let ok = if is_event(kind) {
        SetEvent(signal)
    } else if is_semaphore(kind) {
        unsafe { ReleaseSemaphore(signal, 1, core::ptr::null_mut()) }
    } else if is_mutex(kind) {
        ReleaseMutex(signal)
    } else {
        set_error(ERROR_INVALID_HANDLE);
        0
    };
    if ok == 0 {
        return WAIT_FAILED;
    }
    unsafe { wait_for(1, &wait, 0, ms, alertable != 0) }
}

// Events.

#[unsafe(no_mangle)]
pub extern "win64" fn CreateEventA(
    _security: *mut c_void, manual: i32, initial: i32, _name: *const u8,
) -> Handle {
    let kind = if manual != 0 { KIND_EVENT_MANUAL } else { KIND_EVENT_AUTO };
    make(kind, (initial != 0) as u32, 0, 0)
}

#[unsafe(no_mangle)]
pub extern "win64" fn CreateEventW(
    security: *mut c_void, manual: i32, initial: i32, name: *const u16,
) -> Handle {
    named(name, is_event, || CreateEventA(security, manual, initial, core::ptr::null()))
}

/// CREATE_EVENT_MANUAL_RESET is 1 and CREATE_EVENT_INITIAL_SET is 2.
#[unsafe(no_mangle)]
pub extern "win64" fn CreateEventExW(
    security: *mut c_void, name: *const u16, flags: u32, _access: u32,
) -> Handle {
    CreateEventW(security, (flags & 1) as i32, (flags & 2) as i32, name)
}

#[unsafe(no_mangle)]
pub extern "win64" fn OpenEventW(_access: u32, _inherit: i32, name: *const u16) -> Handle {
    open_named(name, is_event)
}

#[unsafe(no_mangle)]
pub extern "win64" fn SetEvent(handle: Handle) -> i32 {
    match object(handle) {
        Some(o) if matches!(o.kind.load(Ordering::Relaxed), KIND_EVENT_MANUAL | KIND_EVENT_AUTO) => {
            o.state.store(1, Ordering::Release);
            wake(o.state.as_ptr() as *const c_void);
            1
        }
        _ => {
            set_error(ERROR_INVALID_HANDLE);
            0
        }
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn ResetEvent(handle: Handle) -> i32 {
    match object(handle) {
        Some(o) if matches!(o.kind.load(Ordering::Relaxed), KIND_EVENT_MANUAL | KIND_EVENT_AUTO) => {
            o.state.store(0, Ordering::Release);
            1
        }
        _ => {
            set_error(ERROR_INVALID_HANDLE);
            0
        }
    }
}

// Semaphores.

#[unsafe(no_mangle)]
pub extern "win64" fn CreateSemaphoreA(
    _security: *mut c_void, initial: i32, maximum: i32, _name: *const u8,
) -> Handle {
    if maximum <= 0 || initial < 0 || initial > maximum {
        set_error(ERROR_INVALID_PARAMETER);
        return core::ptr::null_mut();
    }
    make(KIND_SEMAPHORE, initial as u32, maximum as u32, 0)
}

#[unsafe(no_mangle)]
pub extern "win64" fn CreateSemaphoreW(
    security: *mut c_void, initial: i32, maximum: i32, name: *const u16,
) -> Handle {
    named(name, is_semaphore, || CreateSemaphoreA(security, initial, maximum, core::ptr::null()))
}

#[unsafe(no_mangle)]
pub extern "win64" fn CreateSemaphoreExW(
    security: *mut c_void, initial: i32, maximum: i32, name: *const u16,
    _flags: u32, _access: u32,
) -> Handle {
    CreateSemaphoreW(security, initial, maximum, name)
}

#[unsafe(no_mangle)]
pub extern "win64" fn OpenSemaphoreW(_access: u32, _inherit: i32, name: *const u16) -> Handle {
    open_named(name, is_semaphore)
}

/// Adds to the count, all or nothing: a release that would pass the
/// maximum changes nothing and fails, as Windows' does.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn ReleaseSemaphore(handle: Handle, add: i32, previous: *mut i32) -> i32 {
    let Some(o) = object(handle).filter(|o| o.kind.load(Ordering::Relaxed) == KIND_SEMAPHORE) else {
        set_error(ERROR_INVALID_HANDLE);
        return 0;
    };
    if add <= 0 {
        set_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let max = o.extra.load(Ordering::Relaxed);
    let mut n = o.state.load(Ordering::Relaxed);
    loop {
        if n as u64 + add as u64 > max as u64 {
            set_error(ERROR_TOO_MANY_POSTS);
            return 0;
        }
        match o.state.compare_exchange_weak(n, n + add as u32, Ordering::Release, Ordering::Relaxed) {
            Ok(_) => break,
            Err(now) => n = now,
        }
    }
    if !previous.is_null() {
        unsafe { *previous = n as i32 };
    }
    wake(o.state.as_ptr() as *const c_void);
    1
}

// Mutexes. They returned a constant handle and excluded nothing.

#[unsafe(no_mangle)]
pub extern "win64" fn CreateMutexA(_security: *mut c_void, owned: i32, _name: *const u8) -> Handle {
    if owned != 0 {
        make(KIND_MUTEX, 1, 1, GetCurrentThreadId())
    } else {
        make(KIND_MUTEX, 0, 0, 0)
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn CreateMutexW(security: *mut c_void, owned: i32, name: *const u16) -> Handle {
    // An existing mutex opened by name is not taken by asking for it
    // owned, as on Windows: the caller has to wait for it.
    named(name, is_mutex, || CreateMutexA(security, owned, core::ptr::null()))
}

/// CREATE_MUTEX_INITIAL_OWNER is 1.
#[unsafe(no_mangle)]
pub extern "win64" fn CreateMutexExW(
    security: *mut c_void, name: *const u16, flags: u32, _access: u32,
) -> Handle {
    CreateMutexW(security, (flags & 1) as i32, name)
}

#[unsafe(no_mangle)]
pub extern "win64" fn OpenMutexW(_access: u32, _inherit: i32, name: *const u16) -> Handle {
    open_named(name, is_mutex)
}

#[unsafe(no_mangle)]
pub extern "win64" fn ReleaseMutex(handle: Handle) -> i32 {
    let Some(o) = object(handle).filter(|o| o.kind.load(Ordering::Relaxed) == KIND_MUTEX) else {
        set_error(ERROR_INVALID_HANDLE);
        return 0;
    };
    if o.owner.load(Ordering::Relaxed) != GetCurrentThreadId() {
        set_error(ERROR_NOT_OWNER);
        return 0;
    }
    release_mutex(o);
    1
}

// ---- names --------------------------------------------------------------
//
// A short table of names and the slot each names, behind a spin lock -
// creating a named object is rare and quick, and the lock is never held
// across anything that waits. Names are compared exactly, as Windows
// compares them, with the `Local\` prefix meaning the same as none: this
// process's session is the only one.

const NAMES: usize = 64;
const NAME_MAX: usize = 260;

struct Name {
    /// The slot it names, plus one; 0 for an unused entry.
    slot: AtomicU32,
    text: core::cell::UnsafeCell<[u16; NAME_MAX]>,
    len: AtomicU32,
}

unsafe impl Sync for Name {}

static NAME_TABLE: [Name; NAMES] = [const {
    Name { slot: AtomicU32::new(0), text: core::cell::UnsafeCell::new([0; NAME_MAX]), len: AtomicU32::new(0) }
}; NAMES];
static NAME_LOCK: AtomicU32 = AtomicU32::new(0);

fn lock_names() {
    while NAME_LOCK.compare_exchange(0, 1, Ordering::Acquire, Ordering::Relaxed).is_err() {
        unsafe { call(SYS_YIELD, 0, 0, 0) };
    }
}

fn unlock_names() {
    NAME_LOCK.store(0, Ordering::Release);
}

/// A name as the slice that identifies it, `Local\` taken off. None for
/// no name at all (null or empty), which makes an unnamed object.
unsafe fn name_key<'a>(name: *const u16, buf: &'a mut [u16; NAME_MAX]) -> Option<Result<&'a [u16], ()>> {
    if name.is_null() || unsafe { name.read_unaligned() } == 0 {
        return None;
    }
    let mut n = 0;
    unsafe {
        while n < NAME_MAX && name.add(n).read_unaligned() != 0 {
            buf[n] = name.add(n).read_unaligned();
            n += 1;
        }
        if n == NAME_MAX {
            return Some(Err(()));
        }
    }
    let local: [u16; 6] = [b'L' as u16, b'o' as u16, b'c' as u16, b'a' as u16, b'l' as u16, b'\\' as u16];
    let start = if n > 6 && buf[..6] == local { 6 } else { 0 };
    Some(Ok(&buf[start..n]))
}

/// The entry holding a name, with the table locked.
fn find_name(key: &[u16]) -> Option<usize> {
    NAME_TABLE.iter().position(|e| {
        e.slot.load(Ordering::Relaxed) != 0
            && e.len.load(Ordering::Relaxed) as usize == key.len()
            && unsafe { &(&*e.text.get())[..key.len()] } == key
    })
}

fn forget_name(slot: usize) {
    lock_names();
    for e in &NAME_TABLE {
        if e.slot.load(Ordering::Relaxed) == slot as u32 + 1 {
            e.slot.store(0, Ordering::Relaxed);
        }
    }
    unlock_names();
}

fn is_event(kind: u32) -> bool { matches!(kind, KIND_EVENT_MANUAL | KIND_EVENT_AUTO) }
fn is_semaphore(kind: u32) -> bool { kind == KIND_SEMAPHORE }
fn is_mutex(kind: u32) -> bool { kind == KIND_MUTEX }
fn is_timer(kind: u32) -> bool { matches!(kind, KIND_TIMER_MANUAL | KIND_TIMER_AUTO) }

/// Another handle to an existing object, of its own: one more reference.
/// Null, with ERROR_NOT_ENOUGH_MEMORY, when no place is free.
fn reopen(slot: usize) -> Handle {
    OBJECTS[slot].refs.fetch_add(1, Ordering::AcqRel);
    let h = new_handle(slot);
    if h.is_null() {
        OBJECTS[slot].refs.fetch_sub(1, Ordering::AcqRel);
        set_error(ERROR_NOT_ENOUGH_MEMORY);
    }
    h
}

/// Makes an object, or with a name already in use hands back the one
/// that has it - ERROR_ALREADY_EXISTS for the same kind,
/// ERROR_INVALID_HANDLE for a name taken by another kind, as Windows
/// answers. A new object leaves the last error 0, which is how a caller
/// tells the two apart.
fn named(name: *const u16, kind_ok: fn(u32) -> bool, make_one: impl FnOnce() -> Handle) -> Handle {
    let mut buf = [0u16; NAME_MAX];
    let key = match unsafe { name_key(name, &mut buf) } {
        None => return make_one(),
        Some(Err(())) => {
            set_error(206); // ERROR_FILENAME_EXCED_RANGE
            return core::ptr::null_mut();
        }
        Some(Ok(k)) => k,
    };
    lock_names();
    if let Some(i) = find_name(key) {
        let slot = NAME_TABLE[i].slot.load(Ordering::Relaxed) as usize - 1;
        let kind = OBJECTS[slot].kind.load(Ordering::Acquire);
        if !kind_ok(kind) {
            unlock_names();
            set_error(ERROR_INVALID_HANDLE);
            return core::ptr::null_mut();
        }
        let h = reopen(slot);
        unlock_names();
        if !h.is_null() {
            set_error(ERROR_ALREADY_EXISTS);
        }
        return h;
    }
    let h = make_one();
    if !h.is_null() {
        match NAME_TABLE.iter().position(|e| e.slot.load(Ordering::Relaxed) == 0) {
            Some(i) => {
                let e = &NAME_TABLE[i];
                unsafe { (&mut *e.text.get())[..key.len()].copy_from_slice(key) };
                e.len.store(key.len() as u32, Ordering::Relaxed);
                e.slot.store(slot_of(h).map_or(0, |s| s as u32 + 1), Ordering::Relaxed);
            }
            None => {
                // No room for the name: the object would exist without
                // the name it was asked to have, so it is not made.
                unlock_names();
                close(h);
                set_error(ERROR_NOT_ENOUGH_MEMORY);
                return core::ptr::null_mut();
            }
        }
        set_error(ERROR_SUCCESS);
    }
    unlock_names();
    h
}

/// An existing object by name: ERROR_FILE_NOT_FOUND when nothing has the
/// name, ERROR_INVALID_HANDLE when something of another kind does.
fn open_named(name: *const u16, kind_ok: fn(u32) -> bool) -> Handle {
    let mut buf = [0u16; NAME_MAX];
    let key = match unsafe { name_key(name, &mut buf) } {
        Some(Ok(k)) => k,
        _ => {
            set_error(ERROR_INVALID_PARAMETER);
            return core::ptr::null_mut();
        }
    };
    lock_names();
    let found = find_name(key).map(|i| NAME_TABLE[i].slot.load(Ordering::Relaxed) as usize - 1);
    let h = match found {
        Some(slot) if kind_ok(OBJECTS[slot].kind.load(Ordering::Acquire)) => reopen(slot),
        Some(_) => {
            set_error(ERROR_INVALID_HANDLE);
            core::ptr::null_mut()
        }
        None => {
            set_error(ERROR_FILE_NOT_FOUND);
            core::ptr::null_mut()
        }
    };
    unlock_names();
    h
}

// ---- waitable timers ----------------------------------------------------------
//
// A due time in the processor's clock (the one `QueryPerformanceCounter`
// reads), checked by whoever waits: a wait on a timer sleeps no longer than
// to when it is due, and fires it itself. Setting or stopping one wakes
// those who sleep, to work that out again.

/// Fires a timer whose time has come: signalled, and moved on by its
/// period (past now, so a late look does not fire it a dozen times) or
/// unset if it has none.
fn fire_if_due(o: &Object) {
    loop {
        let due = o.due.load(Ordering::Acquire);
        if due == 0 {
            return;
        }
        let now = unsafe { call(SYS_UPTIME, 0, 0, 0) };
        if now < due {
            return;
        }
        let period = o.period.load(Ordering::Relaxed);
        let next = if period == 0 { 0 } else { due + period * ((now - due) / period + 1) };
        if o.due.compare_exchange(due, next, Ordering::AcqRel, Ordering::Relaxed).is_ok() {
            o.state.store(1, Ordering::Release);
            wake(o.due.as_ptr() as *const c_void);
            queue_timer_apc(o);
            return;
        }
    }
}

/// How many timers have a completion routine, so the alertable waits
/// only look for due ones when there are any.
static APC_TIMERS: AtomicU32 = AtomicU32::new(0);

/// What a timer's APC needs: `PTIMERAPCROUTINE` takes three arguments
/// and an APC one, so they travel in a record from the heap.
#[repr(C)]
struct TimerApc {
    routine: u64,
    argument: u64,
    when: u64,
}

unsafe extern "win64" fn run_timer_apc(record: usize) {
    let r = record as *mut TimerApc;
    let (routine, argument, when) = unsafe { ((*r).routine, (*r).argument, (*r).when) };
    crate::heap_free(r as *mut u8);
    let f: unsafe extern "win64" fn(u64, u32, u32) = unsafe { core::mem::transmute(routine) };
    unsafe { f(argument, when as u32, (when >> 32) as u32) };
}

/// A timer with a completion routine has fired: the routine goes to the
/// thread that set the timer, with the time it fired as a FILETIME.
fn queue_timer_apc(o: &Object) {
    let routine = o.apc_routine.load(Ordering::Acquire);
    if routine == 0 {
        return;
    }
    let r = crate::heap_alloc(core::mem::size_of::<TimerApc>()) as *mut TimerApc;
    if r.is_null() {
        return;
    }
    let mut when = 0u64;
    GetSystemTimeAsFileTime(&mut when);
    unsafe {
        r.write(TimerApc { routine, argument: o.apc_argument.load(Ordering::Relaxed), when });
    }
    if !crate::apc::queue(o.apc_thread.load(Ordering::Relaxed), run_timer_apc as *const () as usize, r as usize) {
        crate::heap_free(r as *mut u8);
    }
}

/// For an alertable wait: fires this thread's timers that have come due
/// and have completion routines, which queues the routines. A timer is
/// otherwise noticed only by a wait on it, and a thread waiting for its
/// timer's routine is usually waiting on nothing but its APCs.
pub fn fire_my_apc_timers() {
    if APC_TIMERS.load(Ordering::Acquire) == 0 {
        return;
    }
    let me = GetCurrentThreadId();
    for o in OBJECTS.iter() {
        if o.apc_thread.load(Ordering::Acquire) == me && is_timer(o.kind.load(Ordering::Acquire)) {
            fire_if_due(o);
        }
    }
}

/// When the first of this thread's timers with a routine is due.
fn next_apc_timer() -> Option<u64> {
    if APC_TIMERS.load(Ordering::Acquire) == 0 {
        return None;
    }
    let me = GetCurrentThreadId();
    OBJECTS.iter()
        .filter(|o| o.apc_thread.load(Ordering::Acquire) == me && is_timer(o.kind.load(Ordering::Acquire)))
        .map(|o| o.due.load(Ordering::Acquire))
        .filter(|&due| due != 0)
        .min()
}

fn set_timer_routine(o: &Object, routine: u64, argument: u64) {
    let had = o.apc_routine.swap(routine, Ordering::AcqRel) != 0;
    o.apc_argument.store(argument, Ordering::Relaxed);
    o.apc_thread.store(if routine == 0 { 0 } else { GetCurrentThreadId() }, Ordering::Release);
    match (had, routine != 0) {
        (false, true) => {
            APC_TIMERS.fetch_add(1, Ordering::AcqRel);
        }
        (true, false) => {
            APC_TIMERS.fetch_sub(1, Ordering::AcqRel);
        }
        _ => {}
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn CreateWaitableTimerExW(
    _security: *mut c_void, name: *const u16, flags: u32, _access: u32,
) -> Handle {
    const MANUAL_RESET: u32 = 1;
    const HIGH_RESOLUTION: u32 = 2;
    if flags & !(MANUAL_RESET | HIGH_RESOLUTION) != 0 {
        set_error(ERROR_INVALID_PARAMETER);
        return core::ptr::null_mut();
    }
    let kind = if flags & MANUAL_RESET != 0 { KIND_TIMER_MANUAL } else { KIND_TIMER_AUTO };
    named(name, is_timer, || make(kind, 0, 0, 0))
}

#[unsafe(no_mangle)]
pub extern "win64" fn CreateWaitableTimerW(security: *mut c_void, manual: i32, name: *const u16) -> Handle {
    CreateWaitableTimerExW(security, name, (manual != 0) as u32, 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CreateWaitableTimerA(security: *mut c_void, manual: i32, name: *const u8) -> Handle {
    let mut wide = [0u16; NAME_MAX];
    let mut p: *const u16 = core::ptr::null();
    if !name.is_null() {
        let mut n = 0;
        unsafe {
            while n < NAME_MAX - 1 && name.add(n).read() != 0 {
                wide[n] = name.add(n).read() as u16;
                n += 1;
            }
        }
        p = wide.as_ptr();
    }
    CreateWaitableTimerW(security, manual, p)
}

/// Sets a timer: a negative due time is that many hundred-nanoseconds
/// from now, a positive one an absolute FILETIME, and the period in
/// milliseconds repeats it. Setting makes it unsignalled until it fires.
///
/// A completion routine is queued as an APC to the thread that set the
/// timer each time it fires, and runs at that thread's next alertable
/// wait (apc.rs). Asking to wake a sleeping system succeeds with
/// ERROR_NOT_SUPPORTED left behind, which is how Windows says the
/// machine cannot do that part.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SetWaitableTimer(
    timer: Handle, due: *const i64, period: i32, routine: *mut c_void, argument: *mut c_void,
    resume: i32,
) -> i32 {
    let Some(o) = object(timer).filter(|o| is_timer(o.kind.load(Ordering::Relaxed))) else {
        set_error(ERROR_INVALID_HANDLE);
        return 0;
    };
    if due.is_null() || period < 0 {
        set_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    set_timer_routine(o, routine as u64, argument as u64);
    let hz = clock_hz() as u128;
    let now = unsafe { call(SYS_UPTIME, 0, 0, 0) };
    let when = unsafe { due.read_unaligned() };
    let from_now_100ns: u128 = if when < 0 {
        (when as i128).unsigned_abs()
    } else {
        let mut wall = 0u64;
        GetSystemTimeAsFileTime(&mut wall);
        (when as u64).saturating_sub(wall) as u128
    };
    let cycles = (from_now_100ns * hz / 10_000_000) as u64;
    o.state.store(0, Ordering::Release);
    o.period.store((period as u128 * hz / 1000) as u64, Ordering::Relaxed);
    o.due.store((now + cycles).max(1), Ordering::Release);
    // Whoever waits for it slept until it was due before.
    wake(o.due.as_ptr() as *const c_void);
    if resume != 0 {
        set_error(ERROR_NOT_SUPPORTED);
    } else {
        set_error(ERROR_SUCCESS);
    }
    1
}

/// Stops a timer from firing; whether it is signalled now is left as it
/// is, as Windows leaves it.
#[unsafe(no_mangle)]
pub extern "win64" fn CancelWaitableTimer(timer: Handle) -> i32 {
    let Some(o) = object(timer).filter(|o| is_timer(o.kind.load(Ordering::Relaxed))) else {
        set_error(ERROR_INVALID_HANDLE);
        return 0;
    };
    o.due.store(0, Ordering::Release);
    wake(o.due.as_ptr() as *const c_void);
    set_timer_routine(o, 0, 0);
    1
}
