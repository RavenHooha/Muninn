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
//! Alertable waits run the calling thread's APCs (apc.rs) and return
//! WAIT_IO_COMPLETION.

use super::*;
use core::sync::atomic::{AtomicU64, AtomicI32};

const SYS_ADDRESS: u64 = 60;

const ERROR_TIMEOUT: u32 = 1460;
const ERROR_PATH_NOT_FOUND: u32 = 3;
const ERROR_ACCESS_DENIED: u32 = 5;
const ERROR_INVALID_NAME: u32 = 123;
const ERROR_BAD_PATHNAME: u32 = 161;
const ERROR_NOT_OWNER: u32 = 288;
const ERROR_TOO_MANY_POSTS: u32 = 298;
const INFINITE: u32 = 0xFFFF_FFFF;
const WAIT_TIMEOUT: u32 = 0x102;
const WAIT_FAILED: u32 = 0xFFFF_FFFF;

// ---- the primitive ---------------------------------------------------

/// Sleeps while the word of `size` bytes at `at` holds `seen`, or until a
/// `moment`. It may come back before either, so whoever calls looks again.
///
/// One sleep for as long as it takes: the kernel has the moment. It used to
/// be a millisecond at a time, and a program with sixty threads that waited
/// for nothing woke sixty thousand times a second to find it.
pub fn sleep_while(at: u64, size: usize, seen: u64, until: u64) {
    let item = Item { what: size as u64, at, seen };
    let r = unsafe { call(SYS_WAIT, &raw const item as u64, 1, until) };
    if r & FAILED == FAILED {
        // Refused - unaligned or unmapped, either of which is the
        // caller's bug. Yield rather than spin, so the loop still
        // terminates when the word changes.
        unsafe { call(SYS_YIELD, 0, 0, 0) };
    }
}

/// Whether a `moment` has passed.
fn past(until: u64) -> bool {
    until != u64::MAX && cycles_now() >= until
}

/// Sleeps while the 32-bit word at `at` holds `seen`, until it changes or
/// the moment comes. Returns false only for the moment.
fn wait_while(at: *const u32, seen: u32, until: u64) -> bool {
    loop {
        if unsafe { (*(at as *const AtomicU32)).load(Ordering::Acquire) } != seen {
            return true;
        }
        if past(until) {
            return false;
        }
        sleep_while(at as u64, 4, seen as u64, until);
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
/// kernel until somebody calls `WakeByAddress*` on the address. The kernel
/// looks again every tenth of a second, so a program that changes the value
/// and never calls wake is still noticed.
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
    let until = moment(ms);
    loop {
        if read(address) != want {
            return 1;
        }
        if past(until) {
            set_error(ERROR_TIMEOUT);
            return 0;
        }
        sleep_while(address as u64, size, want, until);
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

/// Takes the mutex, or gives up at a `moment`. True if it was taken.
pub(crate) fn mutex_lock(word: &AtomicU32, until: u64) -> bool {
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
        mutex_lock(cs_word(cs), u64::MAX);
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
    wait_while(word.as_ptr(), marked, u64::MAX);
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
    let until = moment(if ms == INFINITE { RECHECK_MS } else { ms });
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
// `WaitForSingleObject`. The program's own are slots of a table in its own
// memory, so that setting one or finding it set is a few instructions, and
// a handle is a place in a second table, of handles, which names a slot in
// the first - with a mark in its high byte. Each handle is its own place,
// so two on one object can be closed independently (MISTAKES.md,
// 2026-12-24); an object counts them and goes with the last.
//
// The kernel put both tables there and knows their layout
// (kernel/src/signals.rs), because an object that another program is given
// a handle on moves there, and one with a name is there from the start.
// `MOVED` in its state says so, for good. It may be written at any moment,
// by another program's `DuplicateHandle`, so nothing here may store over a
// state: every change is made to the state it was worked out from, or not
// at all.
//
// Each slot's `state` is the word waiters sleep on:
//   an event      - 1 set, 0 not;
//   a semaphore   - the count;
//   a mutex       - the thread that has it in the upper half, and in the
//                   lower how often; or `LEFT_BEHIND`.

const SYNC_MARK: usize = 0x5900_0000;
/// The kernel's own, which this library knows only by the number.
const SHARED_MARK: usize = 0x5A00_0000;

/// The first four as the kernel numbers them too (`signals::What`).
const KIND_FREE: u32 = 0;
pub const KIND_EVENT_MANUAL: u32 = 1;
pub const KIND_EVENT_AUTO: u32 = 2;
pub const KIND_SEMAPHORE: u32 = 3;
pub const KIND_MUTEX: u32 = 4;
/// Claimed and not yet filled in: no other creator can take it, and no
/// waiter treats it as an object yet.
const KIND_CLAIMED: u32 = 5;
/// Waitable timers: signalled when their due time passes, which is
/// noticed by whoever looks - a wait, or the next look after a nap -
/// rather than by a clock interrupt of their own. They do not move.
const KIND_TIMER_MANUAL: u32 = 6;
const KIND_TIMER_AUTO: u32 = 7;

/// In the kernel's hands.
const MOVED: u64 = u64::MAX;
/// A mutex nobody has, and whose last owner ended with it. The kernel says
/// so when a thread is over.
const LEFT_BEHIND: u64 = 1 << 31;

#[repr(C, align(64))]
struct Object {
    kind: AtomicU32,
    /// Handles open on it: a name opened twice is one object with two
    /// handles, and it ends when the last is closed.
    refs: AtomicU32,
    state: AtomicU64,
    /// The most a semaphore may have.
    most: AtomicU32,
    /// The thread that set a timer with a completion routine - the one the
    /// routine is queued to as an APC - and the routine and its argument.
    apc_thread: AtomicU32,
    apc_routine: AtomicU64,
    apc_argument: AtomicU64,
    /// A timer's due time in the processor's clock, 0 when it is not
    /// set, and the period that moves it on each time it fires.
    due: AtomicU64,
    period: AtomicU64,
}

const SLOTS: usize = 2048;
/// Handles open at once, on any of the objects.
const PLACES: usize = 4096;

/// The kernel's `user::PE_SIGNALS` and `signals::Tables`.
struct Tables {
    /// The first is no object: its `refs` is how many slots have ever been
    /// used.
    objects: [Object; SLOTS],
    /// By handle: the object's slot, 0 for a free place, and the flags
    /// below. In the upper half, what it allows.
    handles: [AtomicU64; PLACES],
}

fn tables() -> &'static Tables {
    unsafe { &*(0x0000_0800_0580_0000 as *const Tables) }
}

const SLOT: u64 = 0xFFFF;
/// HANDLE_FLAG_INHERIT and _PROTECT_FROM_CLOSE are at bit 16.
const FLAGS_AT: u32 = 16;
/// The kernel has this handle, given to this program by its parent, and
/// the place is only kept for it.
const KERNELS: u64 = 1 << 18;

/// To wait for it; and to set an event or add to a semaphore.
const MAY_WAIT: u32 = 0x0010_0000;
const MAY_CHANGE: u32 = 2;

fn all_access(kind: u32) -> u32 {
    if kind == KIND_MUTEX { 0x001F_0001 } else { 0x001F_0003 }
}

/// What asking for `access` comes to: general rights in the object's own.
fn rights(kind: u32, access: u32) -> u32 {
    const ALL: u32 = 0x1000_0000;
    const MAXIMUM: u32 = 0x0200_0000;
    if access & (ALL | MAXIMUM) != 0 {
        return all_access(kind);
    }
    let write = if kind == KIND_MUTEX { 0x0002_0000 } else { 0x0002_0002 };
    [(31, 0x0002_0001), (30, write), (29, 0x0012_0000)].iter()
        .fold(access & all_access(kind), |own, &(bit, means)| if access >> bit & 1 != 0 { own | means } else { own })
}

fn place_of(handle: Handle) -> Option<&'static AtomicU64> {
    let h = handle as usize;
    if h & !0x00FF_FFFF != SYNC_MARK {
        return None;
    }
    tables().handles.get((h & 0x00FF_FFFF) >> 2)
}

/// Whether a handle is one of the program's own of these, open or not: one
/// that is closed here.
pub fn is_sync_handle(handle: Handle) -> bool {
    place_of(handle).is_some_and(|p| p.load(Ordering::Acquire) & KERNELS == 0)
}

/// Whether it is one that the kernel keeps, open or not.
pub fn is_kernels(handle: Handle) -> bool {
    handle as usize & !0x00FF_FFFF == SHARED_MARK
        || place_of(handle).is_some_and(|p| p.load(Ordering::Acquire) & KERNELS != 0)
}

/// In a handle's number: it names a slot and not a place in the table of
/// handles. `wait_on` has these, for what it is going to sleep on.
const BY_SLOT: usize = 0x0080_0000;

/// An open handle of the program's own: its word, and the object.
fn own(handle: Handle) -> Option<(u64, &'static Object)> {
    let word = if handle as usize & !0x007F_FFFF == SYNC_MARK | BY_SLOT {
        (handle as u64 & 0x007F_FFFF) >> 2 | (u32::MAX as u64) << 32
    } else {
        place_of(handle)?.load(Ordering::Acquire)
    };
    let slot = (word & SLOT) as usize;
    if slot == 0 || slot >= SLOTS {
        return None;
    }
    let o = &tables().objects[slot];
    match o.kind.load(Ordering::Acquire) {
        KIND_FREE | KIND_CLAIMED => None,
        _ => Some((word, o)),
    }
}

fn object(handle: Handle) -> Option<&'static Object> {
    own(handle).map(|(_, o)| o)
}

/// Whether a handle is an open one of the program's own of these.
pub fn is_open(handle: Handle) -> bool {
    object(handle).is_some()
}

/// Whether it is a timer's, which stays with this program.
pub fn is_timers(handle: Handle) -> bool {
    object(handle).is_some_and(|o| is_timer(o.kind.load(Ordering::Relaxed)))
}

/// What one of the program's own is, and what the handle allows.
pub fn about(handle: Handle) -> Option<(u32, u32)> {
    let kind = object(handle)?.kind.load(Ordering::Relaxed);
    Some((kind, (own(handle)?.0 >> 32) as u32))
}

/// Whether two of the program's own are on one thing; None if either is not
/// one of them.
pub fn same(a: Handle, b: Handle) -> Option<bool> {
    Some(own(a)?.0 & SLOT == own(b)?.0 & SLOT)
}

/// The object by a handle that allows `need`.
fn allowed(handle: Handle, need: u32) -> Result<&'static Object, u32> {
    let (word, o) = own(handle).ok_or(ERROR_INVALID_HANDLE)?;
    if (word >> 32) as u32 & need == need { Ok(o) } else { Err(ERROR_ACCESS_DENIED) }
}

/// The handle's two flags.
pub fn flags(handle: Handle) -> u32 {
    own(handle).map_or(0, |(word, _)| (word >> FLAGS_AT) as u32 & 3)
}

pub fn set_flags(handle: Handle, flags: u32) -> bool {
    let Some(place) = place_of(handle) else { return false };
    place.fetch_update(Ordering::AcqRel, Ordering::Acquire, |word| {
        (word & SLOT != 0).then_some(word & !(3 << FLAGS_AT) | (flags as u64 & 3) << FLAGS_AT)
    }).is_ok()
}

/// Every handle on a timer that is marked for a child.
pub fn marked_timers() -> impl Iterator<Item = Handle> {
    (0..PLACES).map(|i| (SYNC_MARK | i << 2) as Handle).filter(|&h| flags(h) & 1 != 0 && is_timers(h))
}

/// A new handle on a slot whose count already includes it. Null when
/// every place is taken.
fn new_handle(slot: usize, access: u32, inherit: bool) -> Handle {
    let word = slot as u64 | (inherit as u64) << FLAGS_AT | (access as u64) << 32;
    for (i, h) in tables().handles.iter().enumerate() {
        if h.load(Ordering::Relaxed) == 0 && h.compare_exchange(0, word, Ordering::AcqRel, Ordering::Relaxed).is_ok() {
            return (SYNC_MARK | i << 2) as Handle;
        }
    }
    core::ptr::null_mut()
}

/// `DuplicateHandle` for one of the program's own, within it: one more
/// handle on the object, that allows `access` or what the first does.
pub fn duplicate(handle: Handle, access: Option<u32>, inherit: bool) -> Result<Handle, u32> {
    let (word, o) = own(handle).ok_or(ERROR_INVALID_HANDLE)?;
    // More than the first allows is had for the asking: it is this
    // program's own.
    let access = access.map_or((word >> 32) as u32, |a| rights(o.kind.load(Ordering::Relaxed), a));
    o.refs.fetch_add(1, Ordering::AcqRel);
    let h = new_handle((word & SLOT) as usize, access, inherit);
    if h.is_null() {
        o.refs.fetch_sub(1, Ordering::AcqRel);
        return Err(ERROR_NOT_ENOUGH_MEMORY);
    }
    Ok(h)
}

/// A new object of the program's own. None where there is no room.
fn make(kind: u32, state: u64, most: u32, access: u32, inherit: bool) -> Option<Handle> {
    let (used, objects) = (&tables().objects[0].refs, &tables().objects[1..]);
    for (i, o) in objects.iter().enumerate() {
        if o.kind.load(Ordering::Relaxed) != KIND_FREE
            || o.kind.compare_exchange(KIND_FREE, KIND_CLAIMED, Ordering::Acquire, Ordering::Relaxed).is_err()
        {
            continue;
        }
        used.fetch_max(i as u32 + 1, Ordering::AcqRel);
        o.state.store(state, Ordering::Relaxed);
        o.most.store(most, Ordering::Relaxed);
        o.refs.store(1, Ordering::Relaxed);
        o.due.store(0, Ordering::Relaxed);
        o.period.store(0, Ordering::Relaxed);
        o.apc_routine.store(0, Ordering::Relaxed);
        o.apc_thread.store(0, Ordering::Relaxed);
        o.kind.store(kind, Ordering::Release);
        let h = new_handle(i + 1, access, inherit);
        if h.is_null() {
            o.kind.store(KIND_FREE, Ordering::Release);
            break;
        }
        return Some(h);
    }
    None
}

/// `CloseHandle` for one of the program's own: the handle goes, and the
/// object with its last handle. A thread that sleeps on it has a count of
/// its own (`Holds`).
pub fn close(handle: Handle) -> i32 {
    let slot = match place_of(handle).map(|p| p.swap(0, Ordering::AcqRel) & SLOT) {
        Some(s) if s != 0 && (s as usize) < SLOTS => s as usize,
        _ => {
            set_error(ERROR_INVALID_HANDLE);
            return 0;
        }
    };
    one_less(slot);
    1
}

/// A handle on a slot is gone, or whatever else was counted on it.
fn one_less(slot: usize) {
    let o = &tables().objects[slot];
    if o.refs.fetch_sub(1, Ordering::AcqRel) == 1 {
        if is_timer(o.kind.load(Ordering::Relaxed)) {
            // A closed timer fires no more routines.
            set_timer_routine(o, 0, 0);
            forget_name(slot);
        } else if o.state.load(Ordering::Acquire) == MOVED {
            let _ = kernel(OVER, slot as u64, 0);
        }
        o.kind.store(KIND_FREE, Ordering::Release);
    }
}

/// What a wait sleeps on, by names of its own: one of the program's own is
/// counted and named by its slot, so that closing the handle meanwhile, as
/// another program may, does not take it away.
struct Holds {
    list: [Handle; 64],
    n: usize,
}

impl Holds {
    fn new(list: &[Handle]) -> Holds {
        let mut held = Holds { list: [core::ptr::null_mut(); 64], n: list.len() };
        for (h, &given) in held.list.iter_mut().zip(list) {
            *h = given;
            if let Some((word, o)) = own(given) {
                // None left is closed since it was looked at.
                let counted = o.refs.fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| (n != 0).then(|| n + 1));
                if counted.is_ok() {
                    *h = (SYNC_MARK | BY_SLOT | ((word & SLOT) as usize) << 2) as Handle;
                }
            }
        }
        held
    }

    fn list(&self) -> &[Handle] {
        &self.list[..self.n]
    }
}

impl Drop for Holds {
    fn drop(&mut self) {
        for &h in self.list() {
            if h as usize & !0x007F_FFFF == SYNC_MARK | BY_SLOT {
                one_less((h as usize & 0x007F_FFFF) >> 2);
            }
        }
    }
}

// ---- those in the kernel's hands -------------------------------------------

/// Its part of these (kernel/src/signals.rs), and of a wait on anything of
/// its own.
const SYS_SYNC: u64 = 114;
const TAKE: u64 = 0;
const WAITABLE: u64 = 1;
const SET: u64 = 2;
const RESET: u64 = 3;
const RELEASE: u64 = 4;
const LET_GO: u64 = 5;
const MAKE: u64 = 6;
const OPEN: u64 = 7;
const TAKE_ALL: u64 = 8;
const PUT_BACK: u64 = 9;
const OVER: u64 = 10;
const FAILED: u64 = 0xFFFF_FFFF_0000_0000;

fn kernel(op: u64, a: u64, b: u64) -> Result<u64, u32> {
    let answer = unsafe { call(SYS_SYNC, op, a, b) };
    if answer & FAILED == FAILED { Err(answer as u32) } else { Ok(answer) }
}

/// What came of trying to take something.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Took {
    Yes,
    No,
    /// A mutex whose last owner ended with it.
    LeftBehind,
}

impl Took {
    fn from(answer: u64) -> Took {
        match answer {
            0 => Took::Yes,
            2 => Took::LeftBehind,
            _ => Took::No,
        }
    }
}

/// Tries to take one of the program's own without waiting: consumes an
/// auto-reset event's signal or one unit of a semaphore, or takes a mutex.
/// None where it is the kernel's.
fn try_take(o: &Object, me: u32) -> Option<Took> {
    let kind = o.kind.load(Ordering::Acquire);
    let had = |had: bool| Some(if had { Took::Yes } else { Took::No });
    match kind {
        KIND_TIMER_MANUAL => {
            fire_if_due(o);
            return had(o.state.load(Ordering::Acquire) != 0);
        }
        KIND_TIMER_AUTO => {
            fire_if_due(o);
            return had(o.state.compare_exchange(1, 0, Ordering::Acquire, Ordering::Relaxed).is_ok());
        }
        _ => {}
    }
    let mut state = o.state.load(Ordering::Acquire);
    loop {
        if state == MOVED {
            return None;
        }
        let next = match kind {
            KIND_EVENT_MANUAL => return had(state != 0),
            KIND_EVENT_AUTO if state != 0 => 0,
            KIND_SEMAPHORE if state != 0 => state - 1,
            KIND_MUTEX if (state >> 32) as u32 == me => state + 1,
            KIND_MUTEX if state >> 32 == 0 => (me as u64) << 32 | 1,
            _ => return Some(Took::No),
        };
        match o.state.compare_exchange_weak(state, next, Ordering::AcqRel, Ordering::Acquire) {
            Ok(LEFT_BEHIND) if kind == KIND_MUTEX => return Some(Took::LeftBehind),
            Ok(_) => return Some(Took::Yes),
            Err(now) => state = now,
        }
    }
}

fn wake_waiters(o: &Object) {
    wake(o.state.as_ptr() as *const c_void);
}

/// Gives back what `try_take` took, for a wait-for-all that got some of
/// its objects and not the rest.
fn give_back(handle: Handle, o: &Object, took: Took) {
    let left = took == Took::LeftBehind;
    let kind = o.kind.load(Ordering::Acquire);
    let back = |state: u64| match kind {
        _ if state == MOVED => None,
        KIND_EVENT_AUTO | KIND_TIMER_AUTO => Some(1),
        KIND_SEMAPHORE => Some(state + 1),
        KIND_MUTEX if state as u32 > 1 => Some(state - 1),
        KIND_MUTEX => Some(if left { LEFT_BEHIND } else { 0 }),
        _ => Some(state),
    };
    if o.state.fetch_update(Ordering::AcqRel, Ordering::Acquire, back).is_err() {
        // It moved since.
        let _ = kernel(PUT_BACK, handle as u64, left as u64);
    } else if kind == KIND_TIMER_AUTO {
        wake(o.due.as_ptr() as *const c_void);
    } else {
        wake_waiters(o);
    }
}

// ---- waiting ---------------------------------------------------------------

const SYS_WAIT: u64 = 115;

/// One thing a sleep ends by, as the kernel has it: a handle of its own, or
/// a word that no longer holds what it did.
#[repr(C)]
#[derive(Clone, Copy)]
struct Item {
    /// `LOOK` or `TAKE_IT` for a handle, or how many bytes the word has.
    what: u64,
    at: u64,
    seen: u64,
}

/// A handle of the kernel's to end the sleep by, and one to take as well.
const LOOK: u64 = 0;
const TAKE_IT: u64 = 16;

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
    /// now. The kernel does with one of its own what is said.
    fn handle(&mut self, handle: Handle, kernels: u64) -> bool {
        let Some(o) = object(handle) else {
            self.on(kernels, handle as u64, 0);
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
        if seen == MOVED {
            self.on(kernels, handle as u64, 0);
            return true;
        }
        self.on(8, o.state.as_ptr() as u64, seen);
        // Owned is what a mutex is waited for in; the others are at zero.
        if kind == KIND_MUTEX { seen >> 32 != 0 } else { seen == 0 }
    }

    /// A handle, only looked at. False where it is ready by now.
    pub fn look(&mut self, handle: Handle) -> bool {
        self.handle(handle, LOOK)
    }

    /// Sleeps. Afterwards it is worth looking again, whatever ended it.
    pub fn now(self) {
        self.sleep();
    }

    /// The same. What the kernel took, if it was told to take: its place
    /// among the handles.
    fn sleep(self) -> Option<(usize, Took)> {
        const TOOK: u64 = 0x100;
        const TOOK_LEFT_BEHIND: u64 = 0x200;
        let answer = unsafe { call(SYS_WAIT, self.items.as_ptr() as u64, self.n as u64, self.until) };
        if self.n == 0 || answer & FAILED == FAILED {
            // A handle closed meanwhile, which whoever looks again finds
            // out. Not a spin until then.
            unsafe { call(SYS_REST, 1, 1, 0) };
            return None;
        }
        let i = (answer & 0xFF) as usize;
        match answer & !0xFF {
            TOOK => Some((i, Took::Yes)),
            TOOK_LEFT_BEHIND => Some((i, Took::LeftBehind)),
            _ => None,
        }
    }
}

fn cycles_now() -> u64 {
    unsafe { call(SYS_UPTIME, 0, 0, 0) }
}

/// The moment the clock shows so many milliseconds; `u64::MAX` for never.
pub fn moment_of(ms: u64) -> u64 {
    ms.checked_mul((clock_hz() / 1000).max(1)).unwrap_or(u64::MAX)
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
        allowed(handle, MAY_WAIT).map(|_| ())
    } else if is_the_kernels(handle) {
        kernel(WAITABLE, handle as u64, 0).map(|_| ())
    } else {
        crate::handles::kind_of(handle).map(|_| ()).ok_or(ERROR_INVALID_HANDLE)
    }
}

/// Whether the kernel is to be asked about a handle that is not one of the
/// program's own.
fn is_the_kernels(handle: Handle) -> bool {
    crate::handles::is_waited_there(handle) || is_kernels(handle)
}

/// Takes what a wait on a handle takes, if it can be had now.
fn take(handle: Handle, me: u32) -> Result<Took, u32> {
    if let Some(o) = object(handle) {
        if let Some(took) = try_take(o, me) {
            return Ok(took);
        }
    } else if is_sync_handle(handle) {
        return Err(ERROR_INVALID_HANDLE);
    } else if !is_the_kernels(handle) {
        // A file, a pipe or the console is always signalled here.
        return Ok(Took::Yes);
    }
    kernel(TAKE, handle as u64, 0).map(Took::from)
}

/// Takes all of them or none. Where it is none, the place of one that could
/// not be had.
///
/// The program's own are taken one by one and given back if a later one
/// cannot be had - so no thread ever holds part of a set while sleeping for
/// the rest, which is the deadlock taking them in turn would otherwise
/// build. Then the kernel takes its own at one stroke, or none of them.
fn take_all(list: &[Handle], me: u32) -> Result<Result<Took, usize>, u32> {
    let mut mine = [(0u8, Took::No); 64];
    let mut theirs = [core::ptr::null_mut::<c_void>(); 64];
    let mut whose = [0u8; 64];
    let (mut n, mut k) = (0, 0);
    let mut missing = None;
    let mut error = None;
    let mut all = Took::Yes;
    for (i, &h) in list.iter().enumerate() {
        match object(h).map(|o| try_take(o, me)) {
            Some(Some(Took::No)) => {
                missing = Some(i);
                break;
            }
            Some(Some(took)) => {
                if took == Took::LeftBehind {
                    all = took;
                }
                mine[n] = (i as u8, took);
                n += 1;
            }
            None if is_sync_handle(h) => {
                error = Some(ERROR_INVALID_HANDLE);
                break;
            }
            // Always there, as in `take`.
            None if !is_the_kernels(h) => {}
            _ => {
                theirs[k] = h;
                whose[k] = i as u8;
                k += 1;
            }
        }
    }
    if missing.is_none() && error.is_none() && k != 0 {
        const MISSING: u64 = 0x100;
        match kernel(TAKE_ALL, theirs.as_ptr() as u64, k as u64) {
            Err(code) => error = Some(code),
            Ok(answer) if answer & MISSING != 0 => missing = Some(whose[(answer & 0x3F) as usize] as usize),
            Ok(answer) => {
                if Took::from(answer) == Took::LeftBehind {
                    all = Took::LeftBehind;
                }
            }
        }
    }
    if missing.is_none() && error.is_none() {
        return Ok(Ok(all));
    }
    for &(i, took) in &mine[..n] {
        let h = list[i as usize];
        if let Some(o) = object(h) {
            give_back(h, o, took);
        }
    }
    match error {
        Some(code) => Err(code),
        None => Ok(Err(missing.unwrap_or(0))),
    }
}

/// Whether two of them are one thing, which "all" does not allow. The
/// kernel looks among its own.
fn has_one_twice(list: &[Handle]) -> bool {
    let slot = |h: Handle| own(h).map(|(word, _)| word & SLOT);
    list.iter().enumerate().any(|(i, &a)| {
        list[..i].iter().any(|&b| a == b || slot(a).is_some_and(|s| slot(b) == Some(s)))
    })
}

/// Waiting for any returns the index of the first that is satisfied;
/// waiting for all returns once every one is, having taken all of them
/// together; a timeout returns WAIT_TIMEOUT.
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
    /// A mutex was had, and its last owner ended with it.
    const WAIT_ABANDONED: u32 = 0x80;
    let answer = |i: usize, took: Took| Ok(i as u32 + if took == Took::LeftBehind { WAIT_ABANDONED } else { 0 });
    for &h in list {
        waitable(h)?;
    }
    if all && list.len() > 1 && has_one_twice(list) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let me = GetCurrentThreadId();
    let mut until = None;
    let mut held: Option<Holds> = None;
    loop {
        let list = held.as_ref().map_or(list, Holds::list);
        // The one that could not be had, where it takes all of them.
        let mut missing = 0;
        if all {
            match take_all(list, me)? {
                Ok(took) => return answer(0, took),
                Err(i) => missing = i,
            }
        } else {
            for (i, &h) in list.iter().enumerate() {
                let took = take(h, me)?;
                if took != Took::No {
                    return answer(i, took);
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
        // From here on what is waited for is had by names of this wait's.
        let Some(held) = &held else {
            held = Some(Holds::new(list));
            continue;
        };
        let list = held.list();
        let mut sleep = Sleep::until(until);
        // All of them cannot be had before the one that could not.
        let (missing, kernels) = if all { (&list[missing..=missing], LOOK) } else { (list, TAKE_IT) };
        if missing.iter().all(|&h| sleep.handle(h, kernels)) && (!alertable || sleep.apcs()) {
            if let Some((i, took)) = sleep.sleep() {
                return answer(i, took);
            }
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
    // Of whichever kind it is, only one of these does anything.
    let done = change(signal, SET)
        .or_else(|code| if code == ERROR_INVALID_HANDLE { add(signal, 1).map(|_| ()) } else { Err(code) })
        .or_else(|code| if code == ERROR_INVALID_HANDLE { let_go(signal) } else { Err(code) });
    if let Err(code) = done {
        set_error(code);
        return WAIT_FAILED;
    }
    unsafe { wait_for(1, &wait, 0, ms, alertable != 0) }
}

/// A call's yes, or its no with the error.
fn said(done: Result<(), u32>) -> i32 {
    match done {
        Ok(()) => 1,
        Err(code) => {
            set_error(code);
            0
        }
    }
}

/// Makes one, or with a name in use hands back the one that has it, with
/// ERROR_ALREADY_EXISTS. A new one leaves the last error 0, which is how a
/// caller tells the two apart.
///
/// `first` is what it begins with: a semaphore's count, or 1 for an event
/// that is set and a mutex its maker has. One that is there keeps what it
/// has, and is not taken by asking for it owned.
unsafe fn create(kind: u32, security: *const c_void, name: Option<&[u16]>, first: u32, most: u32, access: u32) -> Handle {
    let inherit = unsafe { crate::handles::inherits(security) };
    let name = match name.map(key) {
        Some(Err(code)) => {
            set_error(code);
            return core::ptr::null_mut();
        }
        Some(Ok(key)) => key,
        None => &[],
    };
    if name.is_empty() {
        let access = rights(kind, access);
        let state = if kind == KIND_MUTEX && first != 0 { (GetCurrentThreadId() as u64) << 32 | 1 } else { first as u64 };
        if let Some(h) = make(kind, state, most, access, inherit) {
            set_error(ERROR_SUCCESS);
            return h;
        }
        // No more room here. The kernel has some.
    }
    from_kernel(MAKE, kind, first, most, access, inherit, name)
}

fn from_kernel(op: u64, kind: u32, first: u32, most: u32, access: u32, inherit: bool, name: &[u16]) -> Handle {
    /// As signals.rs has it.
    #[repr(C)]
    struct Make {
        what: u32,
        most: u32,
        first: u32,
        access: u32,
        inherit: u32,
        name_length: u32,
        name: u64,
    }
    const EXISTED: u64 = 1 << 32;
    let ask = Make {
        what: kind, most, first, access, inherit: inherit as u32,
        name_length: name.len() as u32, name: name.as_ptr() as u64,
    };
    match kernel(op, &raw const ask as u64, 0) {
        Ok(h) => {
            if op == MAKE {
                set_error(if h & EXISTED != 0 { ERROR_ALREADY_EXISTS } else { ERROR_SUCCESS });
            }
            h as u32 as usize as Handle
        }
        Err(code) => {
            set_error(code);
            core::ptr::null_mut()
        }
    }
}

/// An existing one by name: ERROR_FILE_NOT_FOUND when nothing has the
/// name, ERROR_INVALID_HANDLE when something of another kind does.
unsafe fn open(kind: u32, access: u32, inherit: i32, name: *const u16) -> Handle {
    if name.is_null() {
        set_error(ERROR_INVALID_PARAMETER);
        return core::ptr::null_mut();
    }
    match key(unsafe { crate::env::text(name) }) {
        Ok(key) if !key.is_empty() => from_kernel(OPEN, kind, 0, 1, access, inherit != 0, key),
        Ok(_) => {
            set_error(ERROR_INVALID_PARAMETER);
            core::ptr::null_mut()
        }
        Err(code) => {
            set_error(code);
            core::ptr::null_mut()
        }
    }
}

/// What a name is known by: `Local\` is where names go anyway, so it is
/// taken off. `Global\` stays, and is somewhere else. An empty name is none.
pub fn key(name: &[u16]) -> Result<&[u16], u32> {
    const LONGEST: usize = 32_766;
    let after = |prefix: &str| {
        let n = prefix.len();
        (name.len() >= n && name.iter().zip(prefix.bytes()).all(|(&a, b)| a == b as u16)).then(|| &name[n..])
    };
    let (local, global) = (after("Local\\"), after("Global\\"));
    let rest = local.or(global).unwrap_or(name);
    if rest.is_empty() && !name.is_empty() {
        return Err(ERROR_INVALID_NAME);
    }
    match rest.iter().position(|&u| u == b'\\' as u16) {
        Some(0) if rest.len() == name.len() => return Err(ERROR_BAD_PATHNAME),
        Some(_) => return Err(ERROR_PATH_NOT_FOUND),
        None => {}
    }
    let mut name = local.unwrap_or(name);
    // As a UNICODE_STRING has it.
    if name.len() > LONGEST {
        name = &name[..LONGEST];
    }
    Ok(name)
}

/// `create` with a name as the calls are given it.
unsafe fn create_w(kind: u32, security: *const c_void, name: *const u16, first: u32, most: u32, access: u32) -> Handle {
    unsafe { create(kind, security, (!name.is_null()).then(|| crate::env::text(name)), first, most, access) }
}

unsafe fn create_a(kind: u32, security: *const c_void, name: *const u8, first: u32, most: u32, access: u32) -> Handle {
    if name.is_null() {
        return unsafe { create(kind, security, None, first, most, access) };
    }
    match unsafe { crate::env::widened(name) } {
        Some(name) => unsafe { create(kind, security, Some(name.all()), first, most, access) },
        None => {
            set_error(ERROR_NOT_ENOUGH_MEMORY);
            core::ptr::null_mut()
        }
    }
}

// Events.

fn event_kind(manual: i32) -> u32 {
    if manual != 0 { KIND_EVENT_MANUAL } else { KIND_EVENT_AUTO }
}

#[unsafe(no_mangle)]
pub extern "win64" fn CreateEventA(
    security: *mut c_void, manual: i32, initial: i32, name: *const u8,
) -> Handle {
    unsafe { create_a(event_kind(manual), security, name, (initial != 0) as u32, 1, all_access(KIND_EVENT_AUTO)) }
}

#[unsafe(no_mangle)]
pub extern "win64" fn CreateEventW(
    security: *mut c_void, manual: i32, initial: i32, name: *const u16,
) -> Handle {
    unsafe { create_w(event_kind(manual), security, name, (initial != 0) as u32, 1, all_access(KIND_EVENT_AUTO)) }
}

/// CREATE_EVENT_MANUAL_RESET is 1 and CREATE_EVENT_INITIAL_SET is 2.
#[unsafe(no_mangle)]
pub extern "win64" fn CreateEventExW(
    security: *mut c_void, name: *const u16, flags: u32, access: u32,
) -> Handle {
    unsafe { create_w(event_kind((flags & 1) as i32), security, name, flags >> 1 & 1, 1, access) }
}

#[unsafe(no_mangle)]
pub extern "win64" fn OpenEventW(access: u32, inherit: i32, name: *const u16) -> Handle {
    unsafe { open(KIND_EVENT_AUTO, access, inherit, name) }
}

/// Sets an event, or with `RESET` unsets it.
fn change(handle: Handle, op: u64) -> Result<(), u32> {
    if !is_kernels(handle) {
        let o = allowed(handle, MAY_CHANGE)?;
        if !is_event(o.kind.load(Ordering::Relaxed)) {
            return Err(ERROR_INVALID_HANDLE);
        }
        let to = (op == SET) as u64;
        if o.state.fetch_update(Ordering::AcqRel, Ordering::Acquire, |s| (s != MOVED).then_some(to)).is_ok() {
            if op == SET {
                wake_waiters(o);
            }
            return Ok(());
        }
    }
    kernel(op, handle as u64, 0).map(|_| ())
}

#[unsafe(no_mangle)]
pub extern "win64" fn SetEvent(handle: Handle) -> i32 {
    said(change(handle, SET))
}

#[unsafe(no_mangle)]
pub extern "win64" fn ResetEvent(handle: Handle) -> i32 {
    said(change(handle, RESET))
}

// Semaphores.

#[unsafe(no_mangle)]
pub extern "win64" fn CreateSemaphoreA(
    security: *mut c_void, initial: i32, maximum: i32, name: *const u8,
) -> Handle {
    if maximum <= 0 || initial < 0 || initial > maximum {
        set_error(ERROR_INVALID_PARAMETER);
        return core::ptr::null_mut();
    }
    unsafe { create_a(KIND_SEMAPHORE, security, name, initial as u32, maximum as u32, all_access(KIND_SEMAPHORE)) }
}

#[unsafe(no_mangle)]
pub extern "win64" fn CreateSemaphoreW(
    security: *mut c_void, initial: i32, maximum: i32, name: *const u16,
) -> Handle {
    CreateSemaphoreExW(security, initial, maximum, name, 0, all_access(KIND_SEMAPHORE))
}

#[unsafe(no_mangle)]
pub extern "win64" fn CreateSemaphoreExW(
    security: *mut c_void, initial: i32, maximum: i32, name: *const u16,
    _flags: u32, access: u32,
) -> Handle {
    if maximum <= 0 || initial < 0 || initial > maximum {
        set_error(ERROR_INVALID_PARAMETER);
        return core::ptr::null_mut();
    }
    unsafe { create_w(KIND_SEMAPHORE, security, name, initial as u32, maximum as u32, access) }
}

#[unsafe(no_mangle)]
pub extern "win64" fn OpenSemaphoreW(access: u32, inherit: i32, name: *const u16) -> Handle {
    unsafe { open(KIND_SEMAPHORE, access, inherit, name) }
}

/// Adds to the count, all or nothing: a release that would pass the
/// maximum changes nothing and fails, as Windows' does. What there was.
fn add(handle: Handle, n: i32) -> Result<i32, u32> {
    if !is_kernels(handle) {
        let o = allowed(handle, MAY_CHANGE)?;
        if o.kind.load(Ordering::Relaxed) != KIND_SEMAPHORE {
            return Err(ERROR_INVALID_HANDLE);
        }
        if n <= 0 {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let most = o.most.load(Ordering::Relaxed) as u64;
        let had = o.state.fetch_update(Ordering::AcqRel, Ordering::Acquire, |s| {
            (s != MOVED && s + n as u64 <= most).then(|| s + n as u64)
        });
        match had {
            Ok(had) => {
                wake_waiters(o);
                return Ok(had as i32);
            }
            Err(MOVED) => {}
            Err(_) => return Err(ERROR_TOO_MANY_POSTS),
        }
    }
    kernel(RELEASE, handle as u64, n.max(0) as u64).map(|had| had as i32)
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn ReleaseSemaphore(handle: Handle, n: i32, previous: *mut i32) -> i32 {
    said(add(handle, n).map(|had| {
        if !previous.is_null() {
            unsafe { *previous = had };
        }
    }))
}

// Mutexes.

#[unsafe(no_mangle)]
pub extern "win64" fn CreateMutexA(security: *mut c_void, owned: i32, name: *const u8) -> Handle {
    unsafe { create_a(KIND_MUTEX, security, name, (owned != 0) as u32, 1, all_access(KIND_MUTEX)) }
}

#[unsafe(no_mangle)]
pub extern "win64" fn CreateMutexW(security: *mut c_void, owned: i32, name: *const u16) -> Handle {
    unsafe { create_w(KIND_MUTEX, security, name, (owned != 0) as u32, 1, all_access(KIND_MUTEX)) }
}

/// CREATE_MUTEX_INITIAL_OWNER is 1.
#[unsafe(no_mangle)]
pub extern "win64" fn CreateMutexExW(
    security: *mut c_void, name: *const u16, flags: u32, access: u32,
) -> Handle {
    unsafe { create_w(KIND_MUTEX, security, name, flags & 1, 1, access) }
}

#[unsafe(no_mangle)]
pub extern "win64" fn OpenMutexW(access: u32, inherit: i32, name: *const u16) -> Handle {
    unsafe { open(KIND_MUTEX, access, inherit, name) }
}

/// Lets a mutex go, once for each time it was taken. No right is asked for:
/// whoever has it may.
fn let_go(handle: Handle) -> Result<(), u32> {
    if !is_kernels(handle) {
        let o = allowed(handle, 0)?;
        if o.kind.load(Ordering::Relaxed) != KIND_MUTEX {
            return Err(ERROR_INVALID_HANDLE);
        }
        let me = GetCurrentThreadId();
        let had = o.state.fetch_update(Ordering::AcqRel, Ordering::Acquire, |s| {
            (s != MOVED && (s >> 32) as u32 == me).then(|| if s as u32 > 1 { s - 1 } else { 0 })
        });
        match had {
            Ok(had) => {
                if had as u32 == 1 {
                    wake_waiters(o);
                }
                return Ok(());
            }
            Err(MOVED) => {}
            Err(_) => return Err(ERROR_NOT_OWNER),
        }
    }
    kernel(LET_GO, handle as u64, 0).map(|_| ())
}

#[unsafe(no_mangle)]
pub extern "win64" fn ReleaseMutex(handle: Handle) -> i32 {
    said(let_go(handle))
}

// ---- names of timers ----------------------------------------------------
//
// Timers stay in the program, and their names with them: a second `Create`
// of one hands back the first, and no other program finds it. Events,
// semaphores and mutexes have theirs in the kernel, for everybody.
//
// A short table of names and the slot each names, behind a lock - creating
// a named object is rare and quick, and the lock is never held across
// anything that waits.

const NAMES: usize = 32;
const NAME_MAX: usize = 260;

struct Name {
    /// The slot it names; 0 for an unused entry.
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
        if e.slot.load(Ordering::Relaxed) == slot as u32 {
            e.slot.store(0, Ordering::Relaxed);
        }
    }
    unlock_names();
}

fn is_event(kind: u32) -> bool { matches!(kind, KIND_EVENT_MANUAL | KIND_EVENT_AUTO) }
fn is_timer(kind: u32) -> bool { matches!(kind, KIND_TIMER_MANUAL | KIND_TIMER_AUTO) }

/// Makes a timer, or with a name already in use hands back the one that has
/// it, with ERROR_ALREADY_EXISTS. A new one leaves the last error 0.
fn named(name: *const u16, access: u32, make_one: impl FnOnce() -> Option<Handle>) -> Handle {
    let mut buf = [0u16; NAME_MAX];
    let made = |h: Option<Handle>| {
        set_error(if h.is_some() { ERROR_SUCCESS } else { ERROR_NOT_ENOUGH_MEMORY });
        h.unwrap_or(core::ptr::null_mut())
    };
    let key = match unsafe { name_key(name, &mut buf) } {
        None => return made(make_one()),
        Some(Err(())) => {
            set_error(206); // ERROR_FILENAME_EXCED_RANGE
            return core::ptr::null_mut();
        }
        Some(Ok(k)) => k,
    };
    lock_names();
    let h = 'h: {
        if let Some(i) = find_name(key) {
            let slot = NAME_TABLE[i].slot.load(Ordering::Relaxed) as usize;
            let o = &tables().objects[slot];
            o.refs.fetch_add(1, Ordering::AcqRel);
            let h = new_handle(slot, rights(KIND_TIMER_AUTO, access), false);
            if h.is_null() {
                o.refs.fetch_sub(1, Ordering::AcqRel);
                break 'h made(None);
            }
            set_error(ERROR_ALREADY_EXISTS);
            break 'h h;
        }
        // With no room for the name it would exist without the name it was
        // asked to have, so it is not made.
        let Some(e) = NAME_TABLE.iter().find(|e| e.slot.load(Ordering::Relaxed) == 0) else { break 'h made(None) };
        let h = make_one();
        if let Some((word, _)) = h.and_then(own) {
            unsafe { (&mut *e.text.get())[..key.len()].copy_from_slice(key) };
            e.len.store(key.len() as u32, Ordering::Relaxed);
            e.slot.store((word & SLOT) as u32, Ordering::Relaxed);
        }
        made(h)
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
    for o in used() {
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
    used()
        .filter(|o| o.apc_thread.load(Ordering::Acquire) == me && is_timer(o.kind.load(Ordering::Acquire)))
        .map(|o| o.due.load(Ordering::Acquire))
        .filter(|&due| due != 0)
        .min()
}

/// Every slot there has been something in.
fn used() -> impl Iterator<Item = &'static Object> {
    let objects = &tables().objects;
    objects[1..=(objects[0].refs.load(Ordering::Acquire) as usize).min(SLOTS - 1)].iter()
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
    security: *mut c_void, name: *const u16, flags: u32, access: u32,
) -> Handle {
    const MANUAL_RESET: u32 = 1;
    const HIGH_RESOLUTION: u32 = 2;
    if flags & !(MANUAL_RESET | HIGH_RESOLUTION) != 0 {
        set_error(ERROR_INVALID_PARAMETER);
        return core::ptr::null_mut();
    }
    let kind = if flags & MANUAL_RESET != 0 { KIND_TIMER_MANUAL } else { KIND_TIMER_AUTO };
    let inherit = unsafe { crate::handles::inherits(security) };
    named(name, access, || make(kind, 0, 0, rights(kind, access), inherit))
}

#[unsafe(no_mangle)]
pub extern "win64" fn CreateWaitableTimerW(security: *mut c_void, manual: i32, name: *const u16) -> Handle {
    CreateWaitableTimerExW(security, name, (manual != 0) as u32, all_access(KIND_TIMER_AUTO))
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
    let o = match allowed(timer, MAY_CHANGE) {
        Ok(o) if is_timer(o.kind.load(Ordering::Relaxed)) => o,
        other => {
            set_error(other.err().unwrap_or(ERROR_INVALID_HANDLE));
            return 0;
        }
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
    let o = match allowed(timer, MAY_CHANGE) {
        Ok(o) if is_timer(o.kind.load(Ordering::Relaxed)) => o,
        other => {
            set_error(other.err().unwrap_or(ERROR_INVALID_HANDLE));
            return 0;
        }
    };
    o.due.store(0, Ordering::Release);
    wake(o.due.as_ptr() as *const c_void);
    set_timer_routine(o, 0, 0);
    1
}
