//! Asynchronous procedure calls: `QueueUserAPC`, and the alertable
//! waits that run them.
//!
//! An APC is a function and an argument queued to one thread, run by
//! that thread - not by whoever queued it - the next time it enters an
//! alertable wait: `SleepEx`, `WaitForSingleObjectEx`,
//! `WaitForMultipleObjectsEx`, `SignalObjectAndWait`,
//! `GetQueuedCompletionStatusEx` or `MsgWaitForMultipleObjectsEx` with
//! their alertable flag set. Every queued call is run, oldest first, and
//! the wait then returns WAIT_IO_COMPLETION instead of waiting on. A
//! thread that never waits alertably never runs one; a thread already
//! asleep in an alertable wait is woken to run it. That is how Winsock's
//! and ReadFileEx's completion routines reach the thread that started
//! the operation, and one of the ways a garbage collector makes every
//! thread stop at a known point.
//!
//! The waits are this library's own (sync.rs) - the kernel only puts a
//! thread to sleep on a word of memory - so the queues are here too, a
//! fixed table keyed by thread id, and nothing about them needs the
//! kernel. A thread's queue is claimed the first time anything is
//! queued to it, and taken back from a thread that has finished when
//! the table needs the room.
//!
//! Waking a sleeper: every alertable wait sleeps on its thread's count of
//! waiting calls besides what it waits for (`sync::Sleep`), and queuing a
//! call changes that and wakes it. The kernel does not begin a sleep on a
//! word that has changed, so whichever is first the call is seen.

use super::*;
use core::sync::atomic::AtomicU64;

/// WAIT_IO_COMPLETION: an alertable wait that ran APCs.
pub const WAIT_IO_COMPLETION: u32 = 0xC0;

/// `PAPCFUNC`.
type ApcFunction = unsafe extern "win64" fn(usize);

/// Threads with a queue at once - the kernel runs at most 64 threads in
/// a process, so this many queues outlast every thread there can be.
const QUEUES: usize = 64;
/// Calls one thread can have waiting. Windows' limit is memory; a
/// program that queues more than this to a thread that is not running
/// them is told no rather than having the oldest dropped.
const DEPTH: usize = 64;

struct Queue {
    /// The thread's id, or 0 when the slot is free.
    owner: AtomicU32,
    /// Taken to change `head`/`tail`/`items`.
    lock: AtomicU32,
    head: AtomicU32,
    tail: AtomicU32,
    /// How many calls are waiting; also the word an alertable wait sleeps
    /// on, so a queued call wakes it.
    waiting: AtomicU32,
    /// Places promised to I/O completion routines that have not been
    /// queued yet (`reserve`): `ReadFileEx` makes sure its routine will
    /// fit before it moves any bytes, because a read that has happened
    /// cannot be taken back when the queue turns out to be full.
    reserved: AtomicU32,
    items: [(AtomicU64, AtomicU64); DEPTH],
}

/// The top bit of a queued function marks an I/O completion routine
/// (`LPOVERLAPPED_COMPLETION_ROUTINE`), whose argument is the
/// OVERLAPPED. No user address has it set.
const IO_ROUTINE: u64 = 1 << 63;

/// `LPOVERLAPPED_COMPLETION_ROUTINE`.
type IoRoutine = unsafe extern "win64" fn(u32, u32, usize);

static TABLE: [Queue; QUEUES] = [const {
    Queue {
        owner: AtomicU32::new(0),
        lock: AtomicU32::new(0),
        head: AtomicU32::new(0),
        tail: AtomicU32::new(0),
        waiting: AtomicU32::new(0),
        reserved: AtomicU32::new(0),
        items: [const { (AtomicU64::new(0), AtomicU64::new(0)) }; DEPTH],
    }
}; QUEUES];

fn lock(q: &Queue) {
    while q.lock.compare_exchange(0, 1, Ordering::Acquire, Ordering::Relaxed).is_err() {
        unsafe { call(SYS_YIELD, 0, 0, 0) };
    }
}

fn unlock(q: &Queue) {
    q.lock.store(0, Ordering::Release);
}

/// Whether the thread with this id has finished (ids are the kernel's
/// thread handle plus one).
fn finished(id: u32) -> bool {
    id == 0 || unsafe { call(SYS_JOINED, id as u64 - 1, 0, 0) } != 0
}

/// A thread's queue, if it has one.
fn queue_of(id: u32) -> Option<&'static Queue> {
    TABLE.iter().find(|q| q.owner.load(Ordering::Acquire) == id)
}

/// A thread's queue, claimed if it has none - from a free slot, or from
/// a thread that has finished. None only when 64 live threads all have
/// one, which cannot happen while the kernel's limit is 64.
fn claim(id: u32) -> Option<&'static Queue> {
    if let Some(q) = queue_of(id) {
        return Some(q);
    }
    for pass in 0..2 {
        for q in TABLE.iter() {
            let was = q.owner.load(Ordering::Acquire);
            let free = was == 0 || (pass == 1 && finished(was));
            if free && q.owner.compare_exchange(was, id, Ordering::AcqRel, Ordering::Relaxed).is_ok() {
                // A finished thread's calls go with it: on Windows they
                // are discarded when it ends.
                lock(q);
                q.head.store(0, Ordering::Relaxed);
                q.tail.store(0, Ordering::Relaxed);
                q.waiting.store(0, Ordering::Release);
                q.reserved.store(0, Ordering::Relaxed);
                unlock(q);
                return Some(q);
            }
        }
    }
    None
}

/// The calling thread's queue, if anything has been queued to it.
fn mine() -> Option<&'static Queue> {
    queue_of(GetCurrentThreadId())
}

/// Runs every call waiting for the calling thread, oldest first, and
/// says whether there were any. The ones queued while these run - by
/// another thread, or by one of these - are run too, which is what
/// Windows does: the wait returns once the queue is empty.
pub fn deliver() -> bool {
    // A timer of this thread's with a completion routine that has come
    // due queues the routine now (sync.rs).
    crate::sync::fire_my_apc_timers();
    let Some(q) = mine() else { return false };
    let mut ran = false;
    loop {
        lock(q);
        let head = q.head.load(Ordering::Relaxed);
        if head == q.tail.load(Ordering::Relaxed) {
            unlock(q);
            return ran;
        }
        let slot = &q.items[head as usize % DEPTH];
        let function = slot.0.load(Ordering::Relaxed);
        let argument = slot.1.load(Ordering::Relaxed);
        q.head.store(head.wrapping_add(1), Ordering::Relaxed);
        q.waiting.fetch_sub(1, Ordering::AcqRel);
        unlock(q);
        // Outside the lock: the call may queue another.
        if function & IO_ROUTINE != 0 {
            // What kernel32's own adapter does on Windows: the status
            // and count are read out of the OVERLAPPED now, when the
            // routine runs, and the status is handed over as the Win32
            // error it means.
            let overlapped = argument as *const usize;
            let (status, bytes) = unsafe {
                (overlapped.read_volatile() as u32, overlapped.add(1).read_volatile() as u32)
            };
            let f: IoRoutine = unsafe { core::mem::transmute((function & !IO_ROUTINE) as usize) };
            unsafe { f(crate::iocp::dos_error(status), bytes, argument as usize) };
        } else {
            let f: ApcFunction = unsafe { core::mem::transmute(function as usize) };
            unsafe { f(argument as usize) };
        }
        ran = true;
    }
}

/// The calling thread's waiting-count word, which every alertable wait
/// sleeps on besides what it waits for.
pub fn my_word() -> Option<&'static AtomicU32> {
    claim(GetCurrentThreadId()).map(|q| &q.waiting)
}

/// Queues a call to a thread by id. False with an error set when the
/// thread has finished or its queue is full.
pub fn queue(id: u32, function: usize, argument: usize) -> bool {
    if finished(id) {
        set_error(ERROR_INVALID_HANDLE);
        return false;
    }
    let Some(q) = claim(id) else {
        set_error(ERROR_NOT_ENOUGH_MEMORY);
        return false;
    };
    lock(q);
    let head = q.head.load(Ordering::Relaxed);
    let tail = q.tail.load(Ordering::Relaxed);
    let promised = q.reserved.load(Ordering::Relaxed) as usize;
    if tail.wrapping_sub(head) as usize + promised >= DEPTH {
        unlock(q);
        set_error(ERROR_NOT_ENOUGH_MEMORY);
        return false;
    }
    push(q, function as u64, argument as u64);
    true
}

/// Puts a call in a queue whose lock the caller holds and which has
/// room, then wakes the thread wherever it sleeps.
fn push(q: &Queue, function: u64, argument: u64) {
    let tail = q.tail.load(Ordering::Relaxed);
    let slot = &q.items[tail as usize % DEPTH];
    slot.0.store(function, Ordering::Relaxed);
    slot.1.store(argument, Ordering::Relaxed);
    q.tail.store(tail.wrapping_add(1), Ordering::Relaxed);
    q.waiting.fetch_add(1, Ordering::SeqCst);
    unlock(q);
    unsafe { call(SYS_ADDRESS, 0, q.waiting.as_ptr() as u64, 0) };
}

/// Promises the calling thread one place in its queue for an I/O
/// completion routine, to be filled by `queue_io` or handed back by
/// `unreserve`. False, with ERROR_NOT_ENOUGH_MEMORY set - one of the two
/// errors Windows documents for "too many outstanding asynchronous I/O
/// requests" - when the queue is full.
pub fn reserve() -> bool {
    let Some(q) = claim(GetCurrentThreadId()) else {
        set_error(ERROR_NOT_ENOUGH_MEMORY);
        return false;
    };
    lock(q);
    let used = q.tail.load(Ordering::Relaxed).wrapping_sub(q.head.load(Ordering::Relaxed)) as usize;
    let promised = q.reserved.load(Ordering::Relaxed) as usize;
    let ok = used + promised < DEPTH;
    if ok {
        q.reserved.store(promised as u32 + 1, Ordering::Relaxed);
    } else {
        set_error(ERROR_NOT_ENOUGH_MEMORY);
    }
    unlock(q);
    ok
}

/// Gives back a place `reserve` promised, for an operation that failed
/// before it was started and so has no routine to run.
pub fn unreserve() {
    if let Some(q) = mine() {
        lock(q);
        let promised = q.reserved.load(Ordering::Relaxed);
        q.reserved.store(promised.saturating_sub(1), Ordering::Relaxed);
        unlock(q);
    }
}

/// Queues an I/O completion routine to the calling thread, in the place
/// `reserve` promised: `routine(error, bytes, overlapped)` with the two
/// numbers read from the OVERLAPPED when it runs, at this thread's next
/// alertable wait.
pub fn queue_io(routine: usize, overlapped: usize) {
    queue_io_to(GetCurrentThreadId(), routine, overlapped)
}

/// The same to the thread that reserved the place, from another.
pub fn queue_io_to(id: u32, routine: usize, overlapped: usize) {
    let Some(q) = queue_of(id) else { return };
    lock(q);
    let promised = q.reserved.load(Ordering::Relaxed);
    q.reserved.store(promised.saturating_sub(1), Ordering::Relaxed);
    push(q, routine as u64 | IO_ROUTINE, overlapped as u64);
}

const SYS_ADDRESS: u64 = 60;

/// `QueueUserAPC`. The thread may be this one (the pseudo-handle) or any
/// thread of this process by handle. The call runs at that thread's next
/// alertable wait, never before; if the thread never waits alertably it
/// never runs, exactly as on Windows.
#[unsafe(no_mangle)]
pub extern "win64" fn QueueUserAPC(function: usize, thread: Handle, data: usize) -> u32 {
    if function == 0 {
        set_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    match crate::tasks::own_thread(thread) {
        Ok(id) => queue(id, function, data) as u32,
        Err(code) => {
            set_error(code);
            0
        }
    }
}

/// `QueueUserAPC2` (Windows 11): the same, with flags. Only the plain
/// kind exists here; a special user APC - one that interrupts the thread
/// wherever it is - would need the kernel to stop a thread in ring 3 and
/// call into it, which it does not do, so that flag is refused.
#[unsafe(no_mangle)]
pub extern "win64" fn QueueUserAPC2(function: usize, thread: Handle, data: usize, flags: u32) -> i32 {
    if flags != 0 {
        set_error(ERROR_NOT_SUPPORTED);
        return 0;
    }
    QueueUserAPC(function, thread, data) as i32
}

/// `SleepEx`. Not alertable, it is `Sleep`. Alertable, it runs whatever
/// is queued for this thread and returns WAIT_IO_COMPLETION - at once if
/// something was already waiting, otherwise as soon as something is
/// queued - or 0 once the time is up.
#[unsafe(no_mangle)]
pub extern "win64" fn SleepEx(ms: u32, alertable: i32) -> u32 {
    if alertable == 0 {
        Sleep(ms);
        return 0;
    }
    let until = crate::sync::moment(ms);
    loop {
        if deliver() {
            return WAIT_IO_COMPLETION;
        }
        if crate::sync::is_past(until) {
            if ms == 0 {
                // "Let somebody else go now", as for `Sleep(0)`.
                unsafe { call(SYS_YIELD, 0, 0, 0) };
            }
            return 0;
        }
        let mut sleep = crate::sync::Sleep::until(until);
        if sleep.apcs() {
            sleep.now();
        }
    }
}
