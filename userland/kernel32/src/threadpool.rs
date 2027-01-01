//! The thread pool: `CreateThreadpool`, work, timers, waits, I/O and
//! simple callbacks, cleanup groups and callback instances.
//!
//! A pool is a queue of callbacks to run and the worker threads that run
//! them. Every object - work, timer, wait, I/O - belongs to a pool, the
//! one its callback environment names or the process's default pool, and
//! is a callback with its context. Submitting work, a timer coming due,
//! a waited-on handle being signalled and an I/O operation finishing all
//! do the same thing: put one entry for the object on its pool's queue.
//! A worker takes the entry and calls the object's callback with a
//! callback instance - a record on the worker's stack of what to do as
//! the callback returns (set an event, release a semaphore or mutex,
//! leave a critical section, unload a library).
//!
//! Each object counts the callbacks it has queued and not started
//! (`pending`) and the ones running (`running`); `WaitFor*Callbacks`
//! waits for both to reach zero, after zeroing `pending` first if asked
//! to cancel. A cancelled entry stays in the queue and is skipped when a
//! worker reaches it - which is why every queued entry holds a reference
//! on its object, and an object closed while entries are queued is freed
//! by whoever drops the last reference. Closing does not cancel: a
//! callback queued before the close still runs, as on Windows.
//!
//! Workers: a pool starts a thread when an entry is queued and none is
//! idle, up to its maximum, and a thread idle for a while above the
//! minimum ends. Windows also starts threads when its callbacks block,
//! which this system cannot see; starting one whenever nobody is idle
//! is the nearest thing, and means a callback that waits for a later one
//! does not wait for ever while the pool is under its maximum. The
//! default pool's maximum is 32 - the kernel's limit is 64 threads in a
//! process, and the program needs some of its own.
//!
//! Timers and waits are watched by one thread for the whole process,
//! started the first time either is set: it queues a timer's callback
//! when it comes due, and a wait's when its handle is signalled (taking
//! the signal, as `WaitForSingleObject` would - an auto-reset event is
//! reset) or its timeout passes. It sleeps until the next timer, or for
//! the kernel's millisecond when there are waits to look at.
//!
//! Memory comes from the process heap; the layouts are this library's
//! own, since programs only ever hold pointers to them.

use super::*;
use core::sync::atomic::{AtomicBool, AtomicU64};

const SYS_ADDRESS: u64 = 60;
const WAIT_TIMEOUT: u32 = 0x102;
const WAIT_OBJECT_0: u32 = 0;

fn now_ms() -> u64 {
    (unsafe { call(SYS_UPTIME, 0, 0, 0) }) / (clock_hz() / 1000).max(1)
}

fn take(word: &AtomicU32) {
    while word.compare_exchange(0, 1, Ordering::Acquire, Ordering::Relaxed).is_err() {
        unsafe { call(SYS_YIELD, 0, 0, 0) };
    }
}

fn give(word: &AtomicU32) {
    word.store(0, Ordering::Release);
}

fn wake(word: &AtomicU32) {
    unsafe { call(SYS_ADDRESS, 0, word.as_ptr() as u64, 0) };
}

/// Sleeps while a word holds `seen`, for at most so many milliseconds. It
/// may end before either.
fn nap(word: &AtomicU32, seen: u32, ms: u32) {
    crate::sync::sleep_while(word.as_ptr() as u64, 4, seen as u64, crate::sync::moment(ms));
}

fn alloc<T>() -> *mut T {
    let p = crate::heap_alloc(core::mem::size_of::<T>()) as *mut T;
    if !p.is_null() {
        unsafe { core::ptr::write_bytes(p as *mut u8, 0, core::mem::size_of::<T>()) };
    }
    p
}

// ---- pools --------------------------------------------------------------

/// One queued callback: the object, and what this firing says (a wait's
/// result; an I/O operation's OVERLAPPED, status and byte count).
#[derive(Clone, Copy)]
struct Entry {
    object: *mut Object,
    a: u64,
    b: u64,
}

#[repr(C)]
pub struct Pool {
    lock: AtomicU32,
    /// Bumped when an entry is queued or the pool closes; idle workers
    /// sleep on it.
    queued: AtomicU32,
    ring: AtomicU64,
    capacity: AtomicU32,
    head: AtomicU32,
    count: AtomicU32,
    threads: AtomicU32,
    idle: AtomicU32,
    minimum: AtomicU32,
    maximum: AtomicU32,
    /// The creator's hold, one per object bound to it and one per
    /// worker. Freed at zero.
    refs: AtomicU32,
    closed: AtomicBool,
    is_default: bool,
}

static DEFAULT_POOL: AtomicU64 = AtomicU64::new(0);
static DEFAULT_LOCK: AtomicU32 = AtomicU32::new(0);

fn default_pool() -> *mut Pool {
    let p = DEFAULT_POOL.load(Ordering::Acquire);
    if p != 0 {
        return p as *mut Pool;
    }
    take(&DEFAULT_LOCK);
    let mut p = DEFAULT_POOL.load(Ordering::Acquire);
    if p == 0 {
        let pool = new_pool(true);
        p = pool as u64;
        DEFAULT_POOL.store(p, Ordering::Release);
    }
    give(&DEFAULT_LOCK);
    p as *mut Pool
}

fn new_pool(is_default: bool) -> *mut Pool {
    let p = alloc::<Pool>();
    if p.is_null() {
        return p;
    }
    unsafe {
        (*p).maximum.store(if is_default { 32 } else { 512 }, Ordering::Relaxed);
        (*p).minimum.store(0, Ordering::Relaxed);
        (*p).refs.store(1, Ordering::Relaxed);
        (*p).is_default = is_default;
    }
    p
}

fn pool_release(p: *mut Pool) {
    unsafe {
        if (*p).refs.fetch_sub(1, Ordering::AcqRel) == 1 && !(*p).is_default {
            let ring = (*p).ring.load(Ordering::Relaxed);
            if ring != 0 {
                crate::heap_free(ring as *mut u8);
            }
            crate::heap_free(p as *mut u8);
        }
    }
}

/// Puts an entry on a pool's queue, and starts a worker if none is idle
/// and the pool may have another.
fn enqueue(p: *mut Pool, entry: Entry) -> bool {
    let pool = unsafe { &*p };
    take(&pool.lock);
    let count = pool.count.load(Ordering::Relaxed);
    let mut capacity = pool.capacity.load(Ordering::Relaxed);
    let mut ring = pool.ring.load(Ordering::Relaxed) as *mut Entry;
    if count == capacity {
        let grown = if capacity == 0 { 32 } else { capacity * 2 };
        let fresh = crate::heap_alloc(grown as usize * core::mem::size_of::<Entry>()) as *mut Entry;
        if fresh.is_null() {
            give(&pool.lock);
            return false;
        }
        let head = pool.head.load(Ordering::Relaxed);
        for k in 0..count {
            unsafe { fresh.add(k as usize).write(ring.add(((head + k) % capacity) as usize).read()) };
        }
        if !ring.is_null() {
            crate::heap_free(ring as *mut u8);
        }
        ring = fresh;
        capacity = grown;
        pool.ring.store(ring as u64, Ordering::Relaxed);
        pool.capacity.store(capacity, Ordering::Relaxed);
        pool.head.store(0, Ordering::Relaxed);
    }
    let head = pool.head.load(Ordering::Relaxed);
    unsafe { ring.add(((head + count) % capacity) as usize).write(entry) };
    pool.count.store(count + 1, Ordering::Relaxed);
    let start = pool.idle.load(Ordering::Relaxed) == 0
        && pool.threads.load(Ordering::Relaxed) < pool.maximum.load(Ordering::Relaxed);
    if start {
        pool.threads.fetch_add(1, Ordering::Relaxed);
    }
    pool.queued.fetch_add(1, Ordering::AcqRel);
    give(&pool.lock);
    wake(&pool.queued);
    if start {
        start_worker(p);
    }
    true
}

fn dequeue(pool: &Pool) -> Option<Entry> {
    take(&pool.lock);
    let count = pool.count.load(Ordering::Relaxed);
    if count == 0 {
        give(&pool.lock);
        return None;
    }
    let capacity = pool.capacity.load(Ordering::Relaxed);
    let head = pool.head.load(Ordering::Relaxed);
    let e = unsafe { (pool.ring.load(Ordering::Relaxed) as *const Entry).add(head as usize).read() };
    pool.head.store((head + 1) % capacity, Ordering::Relaxed);
    pool.count.store(count - 1, Ordering::Relaxed);
    give(&pool.lock);
    Some(e)
}

/// Starts one worker; the caller has already counted it in `threads`.
fn start_worker(p: *mut Pool) -> bool {
    unsafe { (*p).refs.fetch_add(1, Ordering::AcqRel) };
    let h = unsafe {
        CreateThread(core::ptr::null_mut(), 0, worker as *mut c_void, p as *mut c_void, 0, core::ptr::null_mut())
    };
    if h.is_null() {
        unsafe { (*p).threads.fetch_sub(1, Ordering::AcqRel) };
        pool_release(p);
        return false;
    }
    // Nothing waits on a worker by its handle, which is a place in a
    // table and would otherwise be held for good.
    crate::CloseHandle(h);
    true
}

/// How long a worker above the pool's minimum stays without work.
const IDLE_MS: u64 = 10_000;

unsafe extern "win64" fn worker(parameter: *mut c_void) -> u32 {
    let p = parameter as *mut Pool;
    let pool = unsafe { &*p };
    let mut idle_since = now_ms();
    loop {
        if let Some(e) = dequeue(pool) {
            run(e);
            idle_since = now_ms();
            continue;
        }
        // Nothing queued. A closed pool with nothing bound to it is
        // finished; a thread above the minimum that has waited long
        // enough goes.
        let seen = pool.queued.load(Ordering::Acquire);
        if pool.count.load(Ordering::Acquire) != 0 {
            continue;
        }
        let threads = pool.threads.load(Ordering::Acquire);
        let done = pool.closed.load(Ordering::Acquire) && pool.refs.load(Ordering::Acquire) <= threads;
        let surplus = threads > pool.minimum.load(Ordering::Acquire) && now_ms() - idle_since >= IDLE_MS;
        if done || surplus {
            take(&pool.lock);
            // Looked at again under the lock, so an entry queued just
            // now - whose queuer saw this thread as running - is not
            // left with nobody to run it.
            if pool.count.load(Ordering::Relaxed) == 0 {
                pool.threads.fetch_sub(1, Ordering::AcqRel);
                give(&pool.lock);
                pool_release(p);
                return 0;
            }
            give(&pool.lock);
            continue;
        }
        pool.idle.fetch_add(1, Ordering::AcqRel);
        // Now and then besides: that the pool was closed, or that this
        // thread is one too many, is looked at here and not told.
        nap(&pool.queued, seen, 100);
        pool.idle.fetch_sub(1, Ordering::AcqRel);
    }
}

// ---- objects ------------------------------------------------------------

const KIND_WORK: u32 = 1;
const KIND_TIMER: u32 = 2;
const KIND_WAIT: u32 = 3;
const KIND_IO: u32 = 4;
const KIND_SIMPLE: u32 = 5;

#[repr(C)]
pub struct Object {
    kind: u32,
    refs: AtomicU32,
    pool: *mut Pool,
    callback: usize,
    context: usize,
    /// Queued and not started.
    pending: AtomicU32,
    running: AtomicU32,
    /// Bumped whenever `pending` or `running` falls; `WaitFor*Callbacks`
    /// sleeps on it.
    quiet: AtomicU32,
    closed: AtomicBool,
    group: AtomicU64,
    cancel_callback: usize,
    /// A timer's due time and period in milliseconds (0 due = not set);
    /// a wait's handle and deadline (u64::MAX = none). Under the watch
    /// lock.
    due: AtomicU64,
    period: AtomicU64,
    handle: AtomicU64,
    armed: AtomicBool,
    /// An I/O object's handle, and how many operations it was told to
    /// expect (`StartThreadpoolIo`).
    expected: AtomicU32,
    /// What to call, with the context, as the object is freed - after
    /// its last callback has returned. A timer-queue timer's record goes
    /// then. Nought for none.
    at_the_end: usize,
}

/// The parts of a `TP_CALLBACK_ENVIRON` this reads (x64 offsets): the
/// pool at 8, the cleanup group at 16, its cancel callback at 24.
struct Environment {
    pool: *mut Pool,
    group: *mut Group,
    cancel_callback: usize,
}

fn environment(env: *const u8) -> Environment {
    if env.is_null() {
        return Environment { pool: default_pool(), group: core::ptr::null_mut(), cancel_callback: 0 };
    }
    unsafe {
        let pool = (env.add(8) as *const u64).read_unaligned() as *mut Pool;
        Environment {
            pool: if pool.is_null() { default_pool() } else { pool },
            group: (env.add(16) as *const u64).read_unaligned() as *mut Group,
            cancel_callback: (env.add(24) as *const u64).read_unaligned() as usize,
        }
    }
}

fn new_object(kind: u32, callback: usize, context: usize, env: *const u8) -> *mut Object {
    if callback == 0 {
        set_error(ERROR_INVALID_PARAMETER);
        return core::ptr::null_mut();
    }
    let e = environment(env);
    if e.pool.is_null() {
        set_error(ERROR_NOT_ENOUGH_MEMORY);
        return core::ptr::null_mut();
    }
    let o = alloc::<Object>();
    if o.is_null() {
        set_error(ERROR_NOT_ENOUGH_MEMORY);
        return o;
    }
    unsafe {
        (*o).kind = kind;
        (*o).refs.store(1, Ordering::Relaxed);
        (*o).pool = e.pool;
        (*o).callback = callback;
        (*o).context = context;
        (*o).cancel_callback = e.cancel_callback;
        (*e.pool).refs.fetch_add(1, Ordering::AcqRel);
        if !e.group.is_null() {
            group_add(e.group, o);
        }
    }
    o
}

fn release(o: *mut Object) {
    unsafe {
        if (*o).refs.fetch_sub(1, Ordering::AcqRel) == 1 {
            let pool = (*o).pool;
            let (at_the_end, context) = ((*o).at_the_end, (*o).context);
            crate::heap_free(o as *mut u8);
            pool_release(pool);
            if at_the_end != 0 {
                let f: fn(usize) = core::mem::transmute(at_the_end);
                f(context);
            }
        }
    }
}

/// Queues one callback for an object.
fn submit(o: *mut Object, a: u64, b: u64) -> bool {
    unsafe {
        (*o).refs.fetch_add(1, Ordering::AcqRel);
        (*o).pending.fetch_add(1, Ordering::AcqRel);
        if !enqueue((*o).pool, Entry { object: o, a, b }) {
            (*o).pending.fetch_sub(1, Ordering::AcqRel);
            release(o);
            return false;
        }
    }
    true
}

/// `TP_CALLBACK_INSTANCE`: what a callback asked to have done as it
/// returns, and whether it has said it is done early.
#[repr(C)]
pub struct Instance {
    object: *mut Object,
    event: Handle,
    semaphore: Handle,
    semaphore_count: u32,
    mutex: Handle,
    section: *mut CriticalSection,
    library: Handle,
    disassociated: bool,
    long: bool,
}

type WorkCallback = unsafe extern "win64" fn(*mut Instance, usize, *mut Object);
type WaitCallback = unsafe extern "win64" fn(*mut Instance, usize, *mut Object, u32);
type IoCallback = unsafe extern "win64" fn(*mut Instance, usize, u64, u32, usize, *mut Object);
type SimpleCallback = unsafe extern "win64" fn(*mut Instance, usize);

fn quieten(o: &Object) {
    o.quiet.fetch_add(1, Ordering::AcqRel);
    wake(&o.quiet);
}

/// Runs one queued entry on a worker.
fn run(e: Entry) {
    let o = e.object;
    let obj = unsafe { &*o };
    // Counted as running before it stops being counted as queued: there
    // is then no moment at which somebody waiting for the object to be
    // idle sees neither, with this callback still to come.
    obj.running.fetch_add(1, Ordering::AcqRel);
    let mut n = obj.pending.load(Ordering::Acquire);
    loop {
        if n == 0 {
            // Cancelled since it was queued: nothing to run.
            obj.running.fetch_sub(1, Ordering::AcqRel);
            quieten(obj);
            // A simple callback's object exists only for its one call,
            // so a cancelled one goes now.
            if obj.kind == KIND_SIMPLE {
                group_remove(o);
                release(o);
            }
            release(o);
            return;
        }
        match obj.pending.compare_exchange_weak(n, n - 1, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => break,
            Err(now) => n = now,
        }
    }
    let mut instance = Instance {
        object: o,
        event: core::ptr::null_mut(),
        semaphore: core::ptr::null_mut(),
        semaphore_count: 0,
        mutex: core::ptr::null_mut(),
        section: core::ptr::null_mut(),
        library: core::ptr::null_mut(),
        disassociated: false,
        long: false,
    };
    let i = &mut instance as *mut Instance;
    unsafe {
        match obj.kind {
            KIND_WORK | KIND_TIMER => {
                let f: WorkCallback = core::mem::transmute(obj.callback);
                f(i, obj.context, o);
            }
            KIND_WAIT => {
                let f: WaitCallback = core::mem::transmute(obj.callback);
                f(i, obj.context, o, e.a as u32);
            }
            KIND_IO => {
                let f: IoCallback = core::mem::transmute(obj.callback);
                f(i, obj.context, e.a, (e.b >> 32) as u32, (e.b & 0xFFFF_FFFF) as usize, o);
            }
            _ => {
                let f: SimpleCallback = core::mem::transmute(obj.callback);
                f(i, obj.context);
            }
        }
    }
    finish(&mut instance);
    if !instance.disassociated {
        obj.running.fetch_sub(1, Ordering::AcqRel);
        quieten(obj);
    }
    if obj.kind == KIND_SIMPLE {
        group_remove(o);
        release(o);
    }
    release(o);
}

/// What the callback asked for, in the order Windows documents doing it.
fn finish(i: &mut Instance) {
    unsafe {
        if !i.section.is_null() {
            LeaveCriticalSection(i.section);
        }
        if !i.mutex.is_null() {
            ReleaseMutex(i.mutex);
        }
        if !i.semaphore.is_null() {
            ReleaseSemaphore(i.semaphore, i.semaphore_count as i32, core::ptr::null_mut());
        }
        if !i.event.is_null() {
            SetEvent(i.event);
        }
        if !i.library.is_null() {
            crate::wanted_by_putty::FreeLibrary(i.library);
        }
    }
}

/// Waits until an object has nothing queued or running, cancelling what
/// is queued first if asked.
fn wait_callbacks(o: *mut Object, cancel: bool) {
    if o.is_null() {
        return;
    }
    let obj = unsafe { &*o };
    if cancel && obj.pending.swap(0, Ordering::AcqRel) != 0 {
        quieten(obj);
    }
    loop {
        let seen = obj.quiet.load(Ordering::Acquire);
        if obj.pending.load(Ordering::Acquire) == 0 && obj.running.load(Ordering::Acquire) == 0 {
            return;
        }
        nap(&obj.quiet, seen, u32::MAX);
    }
}

fn close_object(o: *mut Object) {
    if o.is_null() {
        return;
    }
    unsafe {
        if (*o).closed.swap(true, Ordering::AcqRel) {
            return;
        }
    }
    group_remove(o);
    release(o);
}

// ---- cleanup groups ------------------------------------------------------

#[repr(C)]
pub struct Group {
    lock: AtomicU32,
    members: AtomicU64,
    count: AtomicU32,
    capacity: AtomicU32,
}

fn group_add(g: *mut Group, o: *mut Object) {
    let group = unsafe { &*g };
    take(&group.lock);
    let count = group.count.load(Ordering::Relaxed);
    let mut capacity = group.capacity.load(Ordering::Relaxed);
    let mut list = group.members.load(Ordering::Relaxed) as *mut u64;
    if count == capacity {
        let grown = if capacity == 0 { 16 } else { capacity * 2 };
        let fresh = crate::heap_alloc(grown as usize * 8) as *mut u64;
        if fresh.is_null() {
            give(&group.lock);
            return;
        }
        for k in 0..count as usize {
            unsafe { fresh.add(k).write(list.add(k).read()) };
        }
        if !list.is_null() {
            crate::heap_free(list as *mut u8);
        }
        list = fresh;
        capacity = grown;
        group.members.store(list as u64, Ordering::Relaxed);
        group.capacity.store(capacity, Ordering::Relaxed);
    }
    unsafe { list.add(count as usize).write(o as u64) };
    group.count.store(count + 1, Ordering::Relaxed);
    unsafe { (*o).group.store(g as u64, Ordering::Release) };
    give(&group.lock);
}

fn group_remove(o: *mut Object) {
    let g = unsafe { (*o).group.swap(0, Ordering::AcqRel) } as *mut Group;
    if g.is_null() {
        return;
    }
    let group = unsafe { &*g };
    take(&group.lock);
    let count = group.count.load(Ordering::Relaxed) as usize;
    let list = group.members.load(Ordering::Relaxed) as *mut u64;
    for k in 0..count {
        unsafe {
            if list.add(k).read() == o as u64 {
                list.add(k).write(list.add(count - 1).read());
                group.count.store(count as u32 - 1, Ordering::Relaxed);
                break;
            }
        }
    }
    give(&group.lock);
}

#[unsafe(no_mangle)]
pub extern "win64" fn CreateThreadpoolCleanupGroup() -> *mut Group {
    let g = alloc::<Group>();
    if g.is_null() {
        set_error(ERROR_NOT_ENOUGH_MEMORY);
    }
    g
}

type CancelCallback = unsafe extern "win64" fn(usize, usize);

/// Closes every object in the group: cancels what is queued if asked
/// (calling the group's cancel callback for each object, with the
/// object's context and the one given here), stops timers and waits,
/// waits for running callbacks, and frees them.
#[unsafe(no_mangle)]
pub extern "win64" fn CloseThreadpoolCleanupGroupMembers(g: *mut Group, cancel: i32, context: usize) {
    if g.is_null() {
        return;
    }
    let group = unsafe { &*g };
    loop {
        take(&group.lock);
        let count = group.count.load(Ordering::Relaxed);
        if count == 0 {
            give(&group.lock);
            return;
        }
        let list = group.members.load(Ordering::Relaxed) as *mut u64;
        let o = unsafe { list.add(count as usize - 1).read() } as *mut Object;
        group.count.store(count - 1, Ordering::Relaxed);
        unsafe {
            (*o).group.store(0, Ordering::Release);
            // Held while this looks at it: a cancelled simple callback
            // frees itself on the worker that skips it.
            (*o).refs.fetch_add(1, Ordering::AcqRel);
        }
        give(&group.lock);
        let obj = unsafe { &*o };
        disarm(o);
        wait_callbacks(o, cancel != 0);
        if cancel != 0 && obj.cancel_callback != 0 {
            let f: CancelCallback = unsafe { core::mem::transmute(obj.cancel_callback) };
            unsafe { f(obj.context, context) };
        }
        if obj.kind == KIND_IO {
            iocp_unbind(o);
        }
        // A simple callback's own reference is dropped by the worker
        // that runs or skips it; anything else is closed now.
        unsafe {
            if obj.kind != KIND_SIMPLE && !(*o).closed.swap(true, Ordering::AcqRel) {
                release(o);
            }
        }
        release(o);
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn CloseThreadpoolCleanupGroup(g: *mut Group) {
    if g.is_null() {
        return;
    }
    unsafe {
        let list = (*g).members.load(Ordering::Relaxed);
        if list != 0 {
            crate::heap_free(list as *mut u8);
        }
        crate::heap_free(g as *mut u8);
    }
}

// ---- the pool calls --------------------------------------------------------

#[unsafe(no_mangle)]
pub extern "win64" fn CreateThreadpool(_reserved: *mut c_void) -> *mut Pool {
    let p = new_pool(false);
    if p.is_null() {
        set_error(ERROR_NOT_ENOUGH_MEMORY);
    }
    p
}

/// The pool goes once nothing is bound to it; its threads leave when
/// they find it closed and empty.
#[unsafe(no_mangle)]
pub extern "win64" fn CloseThreadpool(p: *mut Pool) {
    if p.is_null() || unsafe { (*p).is_default } {
        return;
    }
    unsafe {
        (*p).closed.store(true, Ordering::Release);
        (*p).queued.fetch_add(1, Ordering::AcqRel);
        wake(&(*p).queued);
    }
    pool_release(p);
}

#[unsafe(no_mangle)]
pub extern "win64" fn SetThreadpoolThreadMaximum(p: *mut Pool, most: u32) {
    if p.is_null() {
        return;
    }
    let pool = unsafe { &*p };
    let most = most.max(1);
    pool.maximum.store(most, Ordering::Release);
    if pool.minimum.load(Ordering::Acquire) > most {
        pool.minimum.store(most, Ordering::Release);
    }
}

/// Raises the floor and starts threads up to it. FALSE if they could not
/// all be started.
#[unsafe(no_mangle)]
pub extern "win64" fn SetThreadpoolThreadMinimum(p: *mut Pool, least: u32) -> i32 {
    if p.is_null() {
        set_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let pool = unsafe { &*p };
    pool.minimum.store(least, Ordering::Release);
    if pool.maximum.load(Ordering::Acquire) < least {
        pool.maximum.store(least, Ordering::Release);
    }
    loop {
        take(&pool.lock);
        let threads = pool.threads.load(Ordering::Relaxed);
        if threads >= least {
            give(&pool.lock);
            return 1;
        }
        pool.threads.fetch_add(1, Ordering::Relaxed);
        give(&pool.lock);
        if !start_worker(p) {
            set_error(ERROR_NOT_ENOUGH_MEMORY);
            return 0;
        }
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn SetThreadpoolStackInformation(p: *mut Pool, _info: *const c_void) -> i32 {
    // Accepted: this system gives every thread the image's default stack
    // and commits all of it, which is at least what was asked for.
    (!p.is_null()) as i32
}

// ---- work ----------------------------------------------------------------

#[unsafe(no_mangle)]
pub extern "win64" fn CreateThreadpoolWork(callback: usize, context: usize, env: *const u8) -> *mut Object {
    new_object(KIND_WORK, callback, context, env)
}

#[unsafe(no_mangle)]
pub extern "win64" fn SubmitThreadpoolWork(work: *mut Object) {
    if !work.is_null() {
        submit(work, 0, 0);
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn WaitForThreadpoolWorkCallbacks(work: *mut Object, cancel: i32) {
    wait_callbacks(work, cancel != 0);
}

#[unsafe(no_mangle)]
pub extern "win64" fn CloseThreadpoolWork(work: *mut Object) {
    close_object(work);
}

/// `TrySubmitThreadpoolCallback`: one call, with no object to keep.
#[unsafe(no_mangle)]
pub extern "win64" fn TrySubmitThreadpoolCallback(callback: usize, context: usize, env: *const u8) -> i32 {
    let o = new_object(KIND_SIMPLE, callback, context, env);
    if o.is_null() {
        return 0;
    }
    // The object's own reference is dropped after it has run.
    unsafe { (*o).closed.store(true, Ordering::Release) };
    if !submit(o, 0, 0) {
        group_remove(o);
        release(o);
        set_error(ERROR_NOT_ENOUGH_MEMORY);
        return 0;
    }
    1
}

/// `QueueUserWorkItem`, the older way to say the same: `LPTHREAD_START_ROUTINE`
/// on the default pool. The flags only describe the callback; all of
/// them are fine to ignore on a pool that starts threads as needed.
#[unsafe(no_mangle)]
pub extern "win64" fn QueueUserWorkItem(routine: usize, context: usize, _flags: u32) -> i32 {
    if routine == 0 {
        set_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    // Through a simple callback whose context is a two-word record.
    let record = crate::heap_alloc(16) as *mut usize;
    if record.is_null() {
        set_error(ERROR_NOT_ENOUGH_MEMORY);
        return 0;
    }
    unsafe {
        record.write(routine);
        record.add(1).write(context);
    }
    let ok = TrySubmitThreadpoolCallback(legacy_item as *const () as usize, record as usize, core::ptr::null());
    if ok == 0 {
        crate::heap_free(record as *mut u8);
    }
    ok
}

unsafe extern "win64" fn legacy_item(_instance: *mut Instance, record: usize) {
    let r = record as *mut usize;
    let (routine, context) = unsafe { (r.read(), r.add(1).read()) };
    crate::heap_free(r as *mut u8);
    let f: unsafe extern "win64" fn(usize) -> u32 = unsafe { core::mem::transmute(routine) };
    unsafe { f(context) };
}

// ---- callback instances --------------------------------------------------

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SetEventWhenCallbackReturns(i: *mut Instance, event: Handle) {
    if !i.is_null() {
        unsafe { (*i).event = event };
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn ReleaseSemaphoreWhenCallbackReturns(i: *mut Instance, semaphore: Handle, count: u32) {
    if !i.is_null() {
        unsafe {
            (*i).semaphore = semaphore;
            (*i).semaphore_count = count;
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn ReleaseMutexWhenCallbackReturns(i: *mut Instance, mutex: Handle) {
    if !i.is_null() {
        unsafe { (*i).mutex = mutex };
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn LeaveCriticalSectionWhenCallbackReturns(i: *mut Instance, section: *mut CriticalSection) {
    if !i.is_null() {
        unsafe { (*i).section = section };
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn FreeLibraryWhenCallbackReturns(i: *mut Instance, library: Handle) {
    if !i.is_null() {
        unsafe { (*i).library = library };
    }
}

/// Says the callback may take a while. TRUE when the pool has a thread
/// for the rest of its queue meanwhile - an idle one, or room to start
/// one, which is started now - and FALSE when it is at its maximum with
/// every thread busy. Once per callback, as Windows allows.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CallbackMayRunLong(i: *mut Instance) -> i32 {
    if i.is_null() {
        return 0;
    }
    unsafe {
        if (*i).long {
            return 0;
        }
        (*i).long = true;
        let p = (*(*i).object).pool;
        let pool = &*p;
        take(&pool.lock);
        if pool.idle.load(Ordering::Relaxed) > 0 {
            give(&pool.lock);
            return 1;
        }
        if pool.threads.load(Ordering::Relaxed) >= pool.maximum.load(Ordering::Relaxed) {
            give(&pool.lock);
            return 0;
        }
        pool.threads.fetch_add(1, Ordering::Relaxed);
        give(&pool.lock);
        start_worker(p) as i32
    }
}

/// Counts this callback as finished for `WaitFor*Callbacks` and cleanup
/// groups, although it goes on running.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn DisassociateCurrentThreadFromCallback(i: *mut Instance) {
    if i.is_null() {
        return;
    }
    unsafe {
        if (*i).disassociated {
            return;
        }
        (*i).disassociated = true;
        let obj = &*(*i).object;
        obj.running.fetch_sub(1, Ordering::AcqRel);
        quieten(obj);
    }
}

// ---- timers and waits: the watcher ------------------------------------------

static WATCH_LOCK: AtomicU32 = AtomicU32::new(0);
/// Bumped when a timer or wait is set or cleared; the watcher sleeps on it.
static WATCH_CHANGED: AtomicU32 = AtomicU32::new(0);
static WATCHER: AtomicU32 = AtomicU32::new(0);
/// The armed objects, a list in the heap.
static WATCHED: AtomicU64 = AtomicU64::new(0);
static WATCHED_COUNT: AtomicU32 = AtomicU32::new(0);
static WATCHED_ROOM: AtomicU32 = AtomicU32::new(0);

/// Adds an object to the watch list (it holds a reference while there).
/// Called with `WATCH_LOCK` held.
fn watch(o: *mut Object) -> bool {
    let count = WATCHED_COUNT.load(Ordering::Relaxed);
    let mut room = WATCHED_ROOM.load(Ordering::Relaxed);
    let mut list = WATCHED.load(Ordering::Relaxed) as *mut u64;
    if count == room {
        let grown = if room == 0 { 32 } else { room * 2 };
        let fresh = crate::heap_alloc(grown as usize * 8) as *mut u64;
        if fresh.is_null() {
            return false;
        }
        for k in 0..count as usize {
            unsafe { fresh.add(k).write(list.add(k).read()) };
        }
        if !list.is_null() {
            crate::heap_free(list as *mut u8);
        }
        list = fresh;
        room = grown;
        WATCHED.store(list as u64, Ordering::Relaxed);
        WATCHED_ROOM.store(room, Ordering::Relaxed);
    }
    unsafe {
        list.add(count as usize).write(o as u64);
        (*o).refs.fetch_add(1, Ordering::AcqRel);
        (*o).armed.store(true, Ordering::Release);
    }
    WATCHED_COUNT.store(count + 1, Ordering::Relaxed);
    true
}

/// Takes an object off the watch list. Called with `WATCH_LOCK` held;
/// the caller releases the reference afterwards, outside the lock.
fn unwatch(o: *mut Object) -> bool {
    let count = WATCHED_COUNT.load(Ordering::Relaxed) as usize;
    let list = WATCHED.load(Ordering::Relaxed) as *mut u64;
    for k in 0..count {
        unsafe {
            if list.add(k).read() == o as u64 {
                list.add(k).write(list.add(count - 1).read());
                WATCHED_COUNT.store(count as u32 - 1, Ordering::Relaxed);
                (*o).armed.store(false, Ordering::Release);
                return true;
            }
        }
    }
    false
}

/// Stops a timer or wait from firing again; what it already queued
/// still runs.
fn disarm(o: *mut Object) -> bool {
    take(&WATCH_LOCK);
    let was = unwatch(o);
    give(&WATCH_LOCK);
    if was {
        release(o);
    }
    was
}

fn changed() {
    WATCH_CHANGED.fetch_add(1, Ordering::AcqRel);
    wake(&WATCH_CHANGED);
}

fn ensure_watcher() {
    if WATCHER.compare_exchange(0, 1, Ordering::AcqRel, Ordering::Relaxed).is_ok() {
        let h = unsafe {
            CreateThread(core::ptr::null_mut(), 0, watcher as *mut c_void, core::ptr::null_mut(), 0, core::ptr::null_mut())
        };
        if h.is_null() {
            WATCHER.store(0, Ordering::Release);
        } else {
            crate::CloseHandle(h);
        }
    }
}

/// How many handles go in one sleep beside the word.
const MOST_WAITS: usize = 63;

unsafe extern "win64" fn watcher(_: *mut c_void) -> u32 {
    let mut due_now: [u64; 64] = [0; 64];
    loop {
        let seen = WATCH_CHANGED.load(Ordering::Acquire);
        let now = now_ms();
        let mut next = u64::MAX;
        // Those waited for, which end the sleep below as well.
        let mut waits = [core::ptr::null_mut(); MOST_WAITS];
        let mut waiting = 0;
        let mut fired = 0usize;
        take(&WATCH_LOCK);
        let mut k = 0usize;
        while k < WATCHED_COUNT.load(Ordering::Relaxed) as usize && fired < due_now.len() {
            let list = WATCHED.load(Ordering::Relaxed) as *mut u64;
            let o = unsafe { list.add(k).read() } as *mut Object;
            let obj = unsafe { &*o };
            let mut fire: Option<u32> = None;
            if obj.kind == KIND_TIMER {
                let due = obj.due.load(Ordering::Relaxed);
                if due <= now {
                    fire = Some(0);
                    let period = obj.period.load(Ordering::Relaxed);
                    if period != 0 {
                        // Periodic: the next due time, skipping any
                        // periods missed rather than firing them all.
                        let mut d = due + period;
                        if d <= now {
                            d = now + period;
                        }
                        obj.due.store(d, Ordering::Relaxed);
                        next = next.min(d);
                    }
                } else {
                    next = next.min(due);
                }
            } else if obj.kind == KIND_WAIT {
                let h = obj.handle.load(Ordering::Relaxed) as Handle;
                if WaitForSingleObject(h, 0) == WAIT_OBJECT_0 {
                    fire = Some(WAIT_OBJECT_0);
                } else {
                    let deadline = obj.due.load(Ordering::Relaxed);
                    if deadline <= now {
                        fire = Some(WAIT_TIMEOUT);
                    } else {
                        next = next.min(deadline);
                        if waiting < MOST_WAITS {
                            waits[waiting] = h;
                        }
                        waiting += 1;
                    }
                }
            }
            match fire {
                Some(result) => {
                    let one_shot = obj.kind == KIND_WAIT || obj.period.load(Ordering::Relaxed) == 0;
                    // Queued now; a one-shot leaves the list and its
                    // reference is handed to the release below.
                    submit(o, result as u64, 0);
                    if one_shot {
                        unwatch(o);
                        due_now[fired] = o as u64;
                        fired += 1;
                        continue;
                    }
                }
                None => {}
            }
            k += 1;
        }
        give(&WATCH_LOCK);
        for &o in &due_now[..fired] {
            release(o as *mut Object);
        }
        // Until the next timer, one of the handles, or a change. More of
        // them than go in one sleep are looked at each millisecond.
        if WATCH_CHANGED.load(Ordering::Acquire) != seen {
            continue;
        }
        if waiting > MOST_WAITS {
            next = next.min(now + 1);
        }
        let mut sleep = crate::sync::Sleep::until(crate::sync::moment_of(next));
        sleep.word(&WATCH_CHANGED, seen);
        if waits[..waiting.min(MOST_WAITS)].iter().all(|&h| sleep.look(h)) {
            sleep.now();
        }
    }
}

/// A FILETIME due time as milliseconds of uptime: negative is relative
/// (100 ns units), positive is absolute UTC.
fn due_from(filetime: i64) -> u64 {
    let now = now_ms();
    if filetime < 0 {
        now.saturating_add((filetime.unsigned_abs()) / 10_000)
    } else if filetime == 0 {
        now
    } else {
        let mut utc = 0u64;
        GetSystemTimeAsFileTime(&mut utc);
        let ahead = (filetime as u64).saturating_sub(utc) / 10_000;
        now.saturating_add(ahead)
    }
}

// ---- timers ----------------------------------------------------------------

#[unsafe(no_mangle)]
pub extern "win64" fn CreateThreadpoolTimer(callback: usize, context: usize, env: *const u8) -> *mut Object {
    new_object(KIND_TIMER, callback, context, env)
}

/// Sets or stops a timer, and says whether it was set before. A null due
/// time stops it; zero fires it now; the period, in milliseconds, makes
/// it fire again until it is stopped. The window is a permission to be
/// late, and nothing here is early.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SetThreadpoolTimerEx(
    timer: *mut Object, due: *const i64, period: u32, _window: u32,
) -> i32 {
    if timer.is_null() {
        return 0;
    }
    let was = disarm(timer);
    if due.is_null() {
        changed();
        return was as i32;
    }
    let when = due_from(unsafe { due.read_unaligned() });
    unsafe {
        (*timer).due.store(when, Ordering::Relaxed);
        (*timer).period.store(period as u64, Ordering::Relaxed);
    }
    take(&WATCH_LOCK);
    watch(timer);
    give(&WATCH_LOCK);
    ensure_watcher();
    changed();
    was as i32
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SetThreadpoolTimer(timer: *mut Object, due: *const i64, period: u32, window: u32) {
    unsafe { SetThreadpoolTimerEx(timer, due, period, window) };
}

#[unsafe(no_mangle)]
pub extern "win64" fn IsThreadpoolTimerSet(timer: *mut Object) -> i32 {
    (!timer.is_null() && unsafe { (*timer).armed.load(Ordering::Acquire) }) as i32
}

#[unsafe(no_mangle)]
pub extern "win64" fn WaitForThreadpoolTimerCallbacks(timer: *mut Object, cancel: i32) {
    wait_callbacks(timer, cancel != 0);
}

#[unsafe(no_mangle)]
pub extern "win64" fn CloseThreadpoolTimer(timer: *mut Object) {
    if !timer.is_null() {
        disarm(timer);
        close_object(timer);
    }
}

// ---- waits -----------------------------------------------------------------

#[unsafe(no_mangle)]
pub extern "win64" fn CreateThreadpoolWait(callback: usize, context: usize, env: *const u8) -> *mut Object {
    new_object(KIND_WAIT, callback, context, env)
}

/// Sets or stops a wait, and says whether it was set before. Once the
/// handle is signalled or the timeout (a FILETIME as for timers; null
/// for none) passes, the callback is queued with WAIT_OBJECT_0 or
/// WAIT_TIMEOUT, once - setting it again is how a program waits again.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SetThreadpoolWaitEx(
    wait: *mut Object, handle: Handle, timeout: *const i64, _reserved: *mut c_void,
) -> i32 {
    if wait.is_null() {
        return 0;
    }
    let was = disarm(wait);
    if handle.is_null() {
        changed();
        return was as i32;
    }
    let deadline = if timeout.is_null() { u64::MAX } else { due_from(unsafe { timeout.read_unaligned() }) };
    unsafe {
        (*wait).handle.store(handle as u64, Ordering::Relaxed);
        (*wait).due.store(deadline, Ordering::Relaxed);
    }
    take(&WATCH_LOCK);
    watch(wait);
    give(&WATCH_LOCK);
    ensure_watcher();
    changed();
    was as i32
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SetThreadpoolWait(wait: *mut Object, handle: Handle, timeout: *const i64) {
    unsafe { SetThreadpoolWaitEx(wait, handle, timeout, core::ptr::null_mut()) };
}

#[unsafe(no_mangle)]
pub extern "win64" fn WaitForThreadpoolWaitCallbacks(wait: *mut Object, cancel: i32) {
    wait_callbacks(wait, cancel != 0);
}

#[unsafe(no_mangle)]
pub extern "win64" fn CloseThreadpoolWait(wait: *mut Object) {
    if !wait.is_null() {
        disarm(wait);
        close_object(wait);
    }
}

// ---- I/O -------------------------------------------------------------------
//
// An I/O object binds a handle to a callback in place of a completion
// port: an overlapped operation on the handle that finishes calls the
// callback on the pool, with the OVERLAPPED, the result as a Windows
// error, and the byte count. The program says beforehand that an
// operation is coming (`StartThreadpoolIo`) and takes it back if the
// operation failed to start (`CancelThreadpoolIo`); a completion that
// was not expected is dropped, as Windows documents the consequence of
// forgetting to start as undefined and this is the harmless reading.

#[unsafe(no_mangle)]
pub extern "win64" fn CreateThreadpoolIo(file: Handle, callback: usize, context: usize, env: *const u8) -> *mut Object {
    let o = new_object(KIND_IO, callback, context, env);
    if o.is_null() {
        return o;
    }
    unsafe { (*o).handle.store(file as u64, Ordering::Relaxed) };
    if !crate::iocp::bind_pool_io(file, o as u64) {
        group_remove(o);
        release(o);
        set_error(ERROR_INVALID_PARAMETER);
        return core::ptr::null_mut();
    }
    o
}

#[unsafe(no_mangle)]
pub extern "win64" fn StartThreadpoolIo(io: *mut Object) {
    if !io.is_null() {
        unsafe { (*io).expected.fetch_add(1, Ordering::AcqRel) };
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn CancelThreadpoolIo(io: *mut Object) {
    if io.is_null() {
        return;
    }
    let obj = unsafe { &*io };
    let mut n = obj.expected.load(Ordering::Acquire);
    while n > 0 {
        match obj.expected.compare_exchange_weak(n, n - 1, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => break,
            Err(now) => n = now,
        }
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn WaitForThreadpoolIoCallbacks(io: *mut Object, cancel: i32) {
    wait_callbacks(io, cancel != 0);
}

fn iocp_unbind(o: *mut Object) {
    crate::iocp::unbind_pool_io(o as u64);
}

#[unsafe(no_mangle)]
pub extern "win64" fn CloseThreadpoolIo(io: *mut Object) {
    if !io.is_null() {
        iocp_unbind(io);
        close_object(io);
    }
}

/// From iocp.rs: an operation on a handle bound to an I/O object has
/// finished.
pub fn io_completed(object: u64, overlapped: u64, status: u32, bytes: u32) {
    let o = object as *mut Object;
    let obj = unsafe { &*o };
    let mut n = obj.expected.load(Ordering::Acquire);
    loop {
        if n == 0 {
            return;
        }
        match obj.expected.compare_exchange_weak(n, n - 1, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => break,
            Err(now) => n = now,
        }
    }
    let result = match status {
        0 => 0,
        0xC000_0011 => 38,
        0xC000_0120 => 995,
        s => RtlNtStatusToDosError(s as i32),
    };
    submit(o, overlapped, ((result as u64) << 32) | bytes as u64);
}

// ---- timer queues ----------------------------------------------------------
//
// The older interface to the same thing: `CreateTimerQueueTimer` and its
// neighbours. A timer-queue timer is a thread pool timer with a record
// beside it - the program's callback, which has another shape, and the
// queue it belongs to - and its callbacks run on the default pool's
// threads whatever its flags ask for (Windows runs some on the timer
// thread itself; a program cannot tell which).
//
// What each call answers is what this machine's Windows answered: a
// timer deleted while its callback runs, by a caller who will not wait,
// is FALSE and ERROR_IO_PENDING and goes when the callback returns; an
// event handed to the deletion is set once it has; a one-shot timer that
// has fired is not started again by `ChangeTimerQueueTimer`, which says
// TRUE all the same.

const ERROR_IO_PENDING: u32 = 997;
const INVALID_HANDLE: Handle = -1isize as Handle;
const WT_EXECUTEONLYONCE: u32 = 0x8;

#[repr(C)]
pub struct TimerQueue {
    lock: AtomicU32,
    /// The queue's timers, a list through `QueueTimer::next`.
    first: AtomicU64,
}

#[repr(C)]
pub struct QueueTimer {
    timer: *mut Object,
    callback: usize,
    parameter: usize,
    queue: *mut TimerQueue,
    next: AtomicU64,
    /// Never to fire again once it has: a period of nought, or
    /// WT_EXECUTEONLYONCE.
    once: bool,
    fired: AtomicBool,
    /// Set when the timer is gone for good, if the deleter gave one.
    event: AtomicU64,
}

/// The queue a timer made with no queue belongs to.
static DEFAULT_QUEUE: TimerQueue = TimerQueue { lock: AtomicU32::new(0), first: AtomicU64::new(0) };

fn queue_of(queue: Handle) -> *mut TimerQueue {
    if queue.is_null() { &raw const DEFAULT_QUEUE as *mut TimerQueue } else { queue as *mut TimerQueue }
}

/// A timer-queue timer came due: the program's callback, which is told
/// TRUE - it was a timer and not a wait.
unsafe extern "win64" fn queue_timer_fired(_i: *mut Instance, context: usize, _o: *mut Object) {
    let t = context as *const QueueTimer;
    unsafe {
        (*t).fired.store(true, Ordering::Release);
        let f: unsafe extern "win64" fn(usize, u8) = core::mem::transmute((*t).callback);
        f((*t).parameter, 1);
    }
}

/// The thread pool timer behind one has been freed: nothing can call
/// into the record again.
fn queue_timer_gone(context: usize) {
    let t = context as *mut QueueTimer;
    let event = unsafe { (*t).event.load(Ordering::Acquire) } as Handle;
    if !event.is_null() {
        unsafe { SetEvent(event) };
    }
    crate::heap_free(t as *mut u8);
}

fn queue_link(t: *mut QueueTimer) {
    let q = unsafe { &*(*t).queue };
    take(&q.lock);
    unsafe { (*t).next.store(q.first.load(Ordering::Relaxed), Ordering::Relaxed) };
    q.first.store(t as u64, Ordering::Relaxed);
    give(&q.lock);
}

/// Takes a timer off its queue's list; false if it was not on it (it has
/// been deleted already, or never was a timer of this queue).
fn queue_unlink(q: &TimerQueue, t: *mut QueueTimer) -> bool {
    take(&q.lock);
    let mut at = &q.first;
    let mut found = false;
    loop {
        let here = at.load(Ordering::Relaxed) as *mut QueueTimer;
        if here.is_null() {
            break;
        }
        if here == t {
            at.store(unsafe { (*t).next.load(Ordering::Relaxed) }, Ordering::Relaxed);
            found = true;
            break;
        }
        at = unsafe { &(*here).next };
    }
    give(&q.lock);
    found
}

fn start_queue_timer(t: *mut QueueTimer, due_ms: u32, period_ms: u32) {
    let due = -(due_ms as i64 * 10_000);
    unsafe {
        let period = if (*t).once { 0 } else { period_ms };
        (*t).fired.store(false, Ordering::Release);
        SetThreadpoolTimerEx((*t).timer, &due, period, 0);
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn CreateTimerQueue() -> Handle {
    let q = alloc::<TimerQueue>();
    if q.is_null() {
        set_error(ERROR_NOT_ENOUGH_MEMORY);
    }
    q as Handle
}

/// A timer that calls back after `due` milliseconds and then, unless it
/// is to fire once, every `period`.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CreateTimerQueueTimer(
    out: *mut Handle, queue: Handle, callback: usize, parameter: usize, due: u32, period: u32, flags: u32,
) -> i32 {
    let t = alloc::<QueueTimer>();
    if t.is_null() {
        set_error(ERROR_NOT_ENOUGH_MEMORY);
        return 0;
    }
    let timer = new_object(KIND_TIMER, queue_timer_fired as usize, t as usize, core::ptr::null());
    if timer.is_null() {
        crate::heap_free(t as *mut u8);
        return 0;
    }
    unsafe {
        (*timer).at_the_end = queue_timer_gone as usize;
        (*t).timer = timer;
        (*t).callback = callback;
        (*t).parameter = parameter;
        (*t).queue = queue_of(queue);
        (*t).once = period == 0 || flags & WT_EXECUTEONLYONCE != 0;
        queue_link(t);
        // Handed back before it is started: its callback may use it.
        *out = t as Handle;
    }
    start_queue_timer(t, due, period);
    1
}

/// A new due time and period for a timer. A timer that was to fire once
/// and has is left as it is, and the answer is TRUE even so.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn ChangeTimerQueueTimer(_queue: Handle, timer: Handle, due: u32, period: u32) -> i32 {
    let t = timer as *mut QueueTimer;
    if t.is_null() {
        set_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    unsafe {
        if (*t).once && (*t).fired.load(Ordering::Acquire) {
            return 1;
        }
        // The period it is changed to is its own from now on.
        (*t).once = period == 0;
    }
    start_queue_timer(t, due, period);
    1
}

/// Stops one timer and lets it go: at once if nothing of it is running;
/// after waiting for its callbacks, if the caller will wait
/// (INVALID_HANDLE_VALUE); otherwise once they return, with FALSE and
/// ERROR_IO_PENDING now and the event, if there is one, set then.
fn delete_queue_timer(t: *mut QueueTimer, completion: Handle) -> i32 {
    let timer = unsafe { (*t).timer };
    disarm(timer);
    changed();
    if completion == INVALID_HANDLE {
        wait_callbacks(timer, true);
        close_object(timer);
        return 1;
    }
    let obj = unsafe { &*timer };
    if obj.pending.swap(0, Ordering::AcqRel) != 0 {
        quieten(obj);
    }
    let idle = obj.running.load(Ordering::Acquire) == 0;
    unsafe { (*t).event.store(completion as u64, Ordering::Release) };
    close_object(timer);
    if idle {
        1
    } else {
        set_error(ERROR_IO_PENDING);
        0
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn DeleteTimerQueueTimer(queue: Handle, timer: Handle, completion: Handle) -> i32 {
    let t = timer as *mut QueueTimer;
    if t.is_null() {
        set_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let q = unsafe { &*queue_of(queue) };
    if !queue_unlink(q, t) {
        set_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    delete_queue_timer(t, completion)
}

/// Deletes a queue and every timer of it, waiting for their callbacks if
/// asked to. There is no deleting the queue timers belong to when they
/// name none.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn DeleteTimerQueueEx(queue: Handle, completion: Handle) -> i32 {
    const ERROR_INVALID_HANDLE: u32 = 6;
    if queue.is_null() {
        set_error(ERROR_INVALID_HANDLE);
        return 0;
    }
    let q = queue as *mut TimerQueue;
    let mut all_gone = true;
    loop {
        let t = unsafe {
            take(&(*q).lock);
            let first = (*q).first.load(Ordering::Relaxed) as *mut QueueTimer;
            if !first.is_null() {
                (*q).first.store((*first).next.load(Ordering::Relaxed), Ordering::Relaxed);
            }
            give(&(*q).lock);
            first
        };
        if t.is_null() {
            break;
        }
        // Each timer's going is waited for or not as the queue's is; the
        // event is the queue's, and is set below.
        let waited = if completion == INVALID_HANDLE { INVALID_HANDLE } else { core::ptr::null_mut() };
        all_gone &= delete_queue_timer(t, waited) != 0;
    }
    crate::heap_free(q as *mut u8);
    if !completion.is_null() && completion != INVALID_HANDLE {
        unsafe { SetEvent(completion) };
    }
    if all_gone {
        1
    } else {
        set_error(ERROR_IO_PENDING);
        0
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn DeleteTimerQueue(queue: Handle) -> i32 {
    unsafe { DeleteTimerQueueEx(queue, core::ptr::null_mut()) }
}
