//! Processes and threads as programs know them: by a number, or by a
//! handle that stays good when the thing itself has ended.
//!
//! A `Process` is freed when it ends and a kernel thread's place is used
//! again, so what a handle names is neither. It is a `Body` or a `Strand`:
//! small records that live as long as anybody holds one, and in which an
//! exit code and the times are found afterwards. A wait on either is a
//! wait for `Life::over`.
//!
//! `SYS_PROCESS` is what may be done to them. Each of its operations asks
//! for the right to it in the handle it is given, and `may_open` is the
//! one place that decides who gets a handle.

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::sync::{Arc, Weak};
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicI32, AtomicPtr, AtomicU32, AtomicU64, Ordering};

use crate::handles::Object;
use crate::process::Process;
use crate::thread::{Handle, NoPreempt, Wait};

/// `process(op, handle, a, b, c)`; `vm::FAILED` and Windows' error where
/// it is refused. The handle may be -1, this process, or -2, this thread.
/// By `op`:
///
/// 0. opens the process whose number is `handle`: `a` is what for, `b`
///    whether it is marked for a child;
/// 1. the same for a thread;
/// 2. ends a process, or where `b` is 1 a thread, with the code `a`;
/// 3. writes `About` at `a`;
/// 4. writes the path of a process's file at `a`, which has room for `b`
///    units, and answers its length without the zero; the longer length
///    where there is not the room, and then nothing is written;
/// 5. reads a process's memory: `a` is where a `Copy` is;
/// 6. writes it;
/// 7. suspends a thread, and answers how often it was before;
/// 8. resumes it, the same;
/// 9. a thread's CONTEXT at `b`: read, or if `a` is 1 written
///    (`syscall::context_call`);
/// 10. does to a process's memory what `SYS_VM` does to one's own: `a` is
///    where a `Pages` is;
/// 11. how soon a thread is to run: `a` 0 answers the priority it was
///    given, 1 gives it `b`, and 2 says by `b` whether it is one that
///    plays (`avrt.dll`).
pub const SYS_PROCESS: u64 = 113;

const ERROR_ACCESS_DENIED: u32 = 5;
const ERROR_INVALID_HANDLE: u32 = 6;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
const ERROR_SIGNAL_REFUSED: u32 = 156;
const ERROR_PARTIAL_COPY: u32 = 299;
const ERROR_NOACCESS: u32 = 998;

/// What a handle to either may allow, by Windows' numbers. A wait asks for
/// the last.
pub mod may {
    pub const ALL: u32 = 0x001F_FFFF;
    pub const WAIT: u32 = 0x0010_0000;
    pub mod process {
        pub const TERMINATE: u32 = 0x1;
        pub const VM_OPERATION: u32 = 0x8;
        pub const VM_READ: u32 = 0x10;
        pub const VM_WRITE: u32 = 0x20;
        pub const DUP_HANDLE: u32 = 0x40;
        pub const CREATE_PROCESS: u32 = 0x80;
        pub const SET_QUOTA: u32 = 0x100;
        pub const SUSPEND_RESUME: u32 = 0x800;
        pub const QUERY_INFORMATION: u32 = 0x400;
        pub const QUERY_LIMITED: u32 = 0x1000;
    }
    pub mod thread {
        pub const TERMINATE: u32 = 0x1;
        pub const SUSPEND_RESUME: u32 = 0x2;
        pub const GET_CONTEXT: u32 = 0x8;
        pub const SET_CONTEXT: u32 = 0x10;
        pub const SET_INFORMATION: u32 = 0x20;
        pub const QUERY_INFORMATION: u32 = 0x40;
        pub const SET_LIMITED: u32 = 0x400;
        pub const QUERY_LIMITED: u32 = 0x800;
    }
}

/// STILL_ACTIVE: the exit code of what has not ended.
const STILL_ACTIVE: u32 = 259;

/// Now, as a FILETIME.
fn now() -> u64 {
    const FROM_1601_TO_1970: u64 = 116_444_736_000_000_000;
    let (boot, then) = (crate::clock::at_boot(0), crate::clock::at_boot(1));
    let boot = if boot == u64::MAX { 0 } else { boot };
    FROM_1601_TO_1970 + boot * 10_000_000 + hundreds_of_ns(crate::time::cycles().saturating_sub(then))
}

pub fn hundreds_of_ns(cycles: u64) -> u64 {
    (cycles as u128 * 10_000_000 / crate::time::hz().max(1) as u128) as u64
}

// ---- what both have ----------------------------------------------------------

pub struct Life {
    began: u64,
    ended: AtomicU64,
    /// Cycles its threads held a core, once it has ended.
    spent: AtomicU64,
    code: AtomicU32,
    over: AtomicBool,
}

impl Life {
    fn new() -> Life {
        Life {
            began: now(),
            ended: AtomicU64::new(0),
            spent: AtomicU64::new(0),
            code: AtomicU32::new(STILL_ACTIVE),
            over: AtomicBool::new(false),
        }
    }

    pub fn over(&self) -> bool {
        self.over.load(Ordering::Acquire)
    }

    /// It has ended, with this code. Whoever waits for it is woken. The
    /// first to say so is believed.
    pub fn end(&self, code: u32, spent: u64) {
        if self.over() {
            return;
        }
        self.code.store(code, Ordering::Relaxed);
        self.spent.store(spent, Ordering::Relaxed);
        self.ended.store(now(), Ordering::Relaxed);
        self.over.store(true, Ordering::Release);
        crate::thread::wake(self.reason());
    }

    /// What a thread waiting for its end sleeps on.
    pub fn reason(&self) -> Wait {
        Wait::Object(self as *const Life as u64)
    }
}

/// A process.
pub struct Body {
    pub pid: u32,
    /// The number of the one that started it, zero for the kernel.
    pub parent: AtomicU32,
    /// Its file, as the kernel spells paths.
    pub image: crate::lock::Mutex<String>,
    pub life: Life,
    /// The jobs it is in, the innermost last. It stays in them when it is over.
    pub(crate) jobs: crate::lock::Mutex<Vec<Arc<crate::job::Job>>>,
    /// The process, from when it can be found until it is taken apart.
    /// Read and written with the list of them locked (process.rs).
    pub(crate) running: AtomicPtr<Process>,
}

/// A thread.
pub struct Strand {
    /// Its number, once it has been placed: its kernel thread's plus one.
    tid: AtomicU32,
    /// The priority a program gave it, Windows' number. Windows tells it of
    /// one that is over too, so it is kept here. The highest makes the
    /// thread urgent; what the others would mean, nothing does yet.
    priority: AtomicI32,
    pub body: Arc<Body>,
    pub life: Life,
    /// The mutexes of the kernel's that it has (signals.rs), or None once
    /// it is over and can have none.
    pub(crate) holds: crate::lock::Mutex<Option<Vec<Weak<crate::signals::Signal>>>>,
}

/// A process's number, from the kernel's own for it. Windows' are
/// multiples of four, and 4 is Windows itself.
pub fn pid_of(id: u64) -> u32 {
    (id as u32).wrapping_add(1).wrapping_mul(4)
}

impl Body {
    pub fn new(id: u64) -> Arc<Body> {
        let body = Arc::new(Body {
            pid: pid_of(id),
            parent: AtomicU32::new(crate::process::current().map_or(0, |p| p.body.pid)),
            image: crate::lock::Mutex::new(String::new()),
            life: Life::new(),
            jobs: crate::lock::Mutex::new(Vec::new()),
            running: AtomicPtr::new(core::ptr::null_mut()),
        });
        with_known(|k| {
            k.bodies.retain(|_, b| b.strong_count() != 0);
            k.bodies.insert(body.pid, Arc::downgrade(&body));
        });
        body
    }

    /// It is over, with this code.
    pub fn end(&self, code: u32, spent: u64) {
        crate::job::process_over(self, spent);
        self.life.end(code, spent);
    }

    pub fn image(&self) -> String {
        let _pinned = NoPreempt::new();
        self.image.lock().clone()
    }

    pub fn set_image(&self, path: String) {
        let _pinned = NoPreempt::new();
        *self.image.lock() = path;
    }
}

impl Strand {
    pub fn new(body: Arc<Body>) -> Arc<Strand> {
        let holds = crate::lock::Mutex::new(Some(Vec::new()));
        Arc::new(Strand { tid: AtomicU32::new(0), priority: AtomicI32::new(0), body, life: Life::new(), holds })
    }

    /// It is over, with this code.
    pub fn end(&self, code: u32, spent: u64) {
        crate::signals::thread_over(self);
        self.life.end(code, spent);
    }

    /// Which kernel thread it is. Said by whoever placed it and by the
    /// thread itself, whichever is first.
    pub fn placed(self: &Arc<Strand>, on: Handle) {
        let tid = on.as_u64() as u32 + 1;
        if self.tid.swap(tid, Ordering::AcqRel) != tid {
            with_known(|k| {
                k.strands.retain(|_, s| s.strong_count() != 0);
                k.strands.insert(tid, Arc::downgrade(self));
            });
        }
    }

    pub fn tid(&self) -> u32 {
        self.tid.load(Ordering::Acquire)
    }

    /// The kernel thread. None where it has ended: the place is another's.
    fn thread(&self) -> Option<Handle> {
        let tid = self.tid();
        (tid != 0 && !self.life.over()).then(|| Handle::from_u64(tid as u64 - 1))
    }
}

/// By number, those that somebody still holds.
struct Known {
    bodies: BTreeMap<u32, Weak<Body>>,
    strands: BTreeMap<u32, Weak<Strand>>,
}

static KNOWN: crate::lock::Mutex<Known> =
    crate::lock::Mutex::new(Known { bodies: BTreeMap::new(), strands: BTreeMap::new() });

fn with_known<T>(f: impl FnOnce(&mut Known) -> T) -> T {
    let _pinned = NoPreempt::new();
    f(&mut KNOWN.lock())
}

pub fn body(pid: u32) -> Option<Arc<Body>> {
    with_known(|k| k.bodies.get(&pid)?.upgrade())
}

pub fn strand(tid: u32) -> Option<Arc<Strand>> {
    with_known(|k| k.strands.get(&tid)?.upgrade())
}

/// The running thread's.
pub fn this_strand() -> Option<Arc<Strand>> {
    strand(crate::thread::current_handle().as_u64() as u32 + 1)
}

// ---- who may open what ---------------------------------------------------------

/// Whether a program may have a handle to a process, or to a thread,
/// that allows this much. Everything is one user's, so it may, which is
/// what Windows says between one user's programs. A sandbox is to say no
/// here.
///
/// One that is kept off the network may only look at one that is not. With
/// more it could have that one ask the network for it.
pub fn may_open(opener: &Process, object: &Object, access: u32) -> bool {
    use may::{process, thread, WAIT};
    const READ_CONTROL: u32 = 0x0002_0000;
    // The same bit is another right for each.
    let (target, looking) = match object {
        Object::Process(b) => (b, process::QUERY_INFORMATION | process::QUERY_LIMITED),
        Object::Thread(s) => (&s.body, thread::QUERY_INFORMATION | thread::QUERY_LIMITED),
        _ => return true,
    };
    !opener.offline || target.pid == opener.body.pid || access & !(looking | WAIT | READ_CONTROL) == 0
        || crate::process::pin(target).is_none_or(|t| t.offline)
}

fn open(object: Object, access: u32, inherit: bool) -> Result<u64, u32> {
    let p = crate::process::current().ok_or(ERROR_INVALID_HANDLE)?;
    let access = object.rights(access);
    if access == 0 || !may_open(p, &object, access) {
        return Err(ERROR_ACCESS_DENIED);
    }
    crate::handles::add(p, object, access, inherit).map(|h| h as u64)
}

// ---- the operations --------------------------------------------------------------

/// What `SYS_PROCESS` 3 writes. Times are FILETIMEs and hundreds of
/// nanoseconds.
#[repr(C)]
struct About {
    pid: u32,
    /// Zero for a process.
    tid: u32,
    parent: u32,
    code: u32,
    over: u32,
    /// What the handle allows.
    access: u32,
    began: u64,
    ended: u64,
    spent: u64,
    /// The same in cycles.
    cycles: u64,
}

fn about(object: &Object, access: u32) -> Result<About, u32> {
    let (body, tid, life) = match object {
        Object::Process(b) => (b, 0, &b.life),
        Object::Thread(s) => (&s.body, s.tid(), &s.life),
        _ => return Err(ERROR_INVALID_HANDLE),
    };
    // Asked first: one that ends meanwhile has its last word below.
    let so_far = match object {
        Object::Process(b) => crate::process::pin(b).and_then(|p| crate::process::spent_in(&*p)),
        Object::Thread(s) => s.thread().and_then(crate::thread::ran),
        _ => None,
    };
    let over = life.over();
    let cycles = if over { life.spent.load(Ordering::Relaxed) } else { so_far.unwrap_or(0) };
    Ok(About {
        pid: body.pid,
        tid,
        parent: body.parent.load(Ordering::Relaxed),
        code: if over { life.code.load(Ordering::Relaxed) } else { STILL_ACTIVE },
        over: over as u32,
        access,
        began: life.began,
        ended: life.ended.load(Ordering::Relaxed),
        spent: hundreds_of_ns(cycles),
        cycles,
    })
}

fn terminate(object: &Object, code: u32) -> Result<(), u32> {
    match object {
        Object::Process(body) => {
            let p = crate::process::pin(body).ok_or(ERROR_ACCESS_DENIED)?;
            if p.ending.load(Ordering::Acquire) {
                return Err(ERROR_ACCESS_DENIED);
            }
            p.end(code as u64);
        }
        // One that has ended has its own code, and that is no error.
        Object::Thread(s) => {
            if let Some(thread) = s.thread() {
                crate::thread::terminate(thread, code);
            }
        }
        _ => return Err(ERROR_INVALID_HANDLE),
    }
    Ok(())
}

fn suspend(s: &Strand, more: bool) -> Result<u64, u32> {
    // One that has ended cannot be stopped, but may be told to go on.
    let ended = if more { Err(ERROR_ACCESS_DENIED) } else { Ok(0) };
    let Some(thread) = s.thread() else { return ended };
    match crate::thread::suspend(thread, more) {
        None => ended,
        Some(crate::thread::Suspended::TooMany) => Err(ERROR_SIGNAL_REFUSED),
        Some(crate::thread::Suspended::Was(was)) => {
            // Not back until it has stopped - unless it is this thread,
            // which stops on this call's own way out.
            if more && thread != crate::thread::current_handle() {
                crate::thread::wait_until_stopped(thread);
            }
            Ok(was as u64)
        }
    }
}

/// Operations 13 and 14: every thread of a process stops, or goes on, one
/// that asks for itself among them. Each has a count, as if they had been
/// stopped one by one.
fn suspend_all(body: &Body, more: bool) -> Result<u64, u32> {
    let target = crate::process::pin(body).ok_or(ERROR_ACCESS_DENIED)?;
    let me = crate::thread::current_handle();
    let mut done: Vec<crate::thread::Handle> = Vec::new();
    // One of them may make another before it is stopped.
    loop {
        let new: Vec<_> = crate::thread::threads_of(&*target).iter().map(|t| t.handle)
            .filter(|h| *h != me && !done.contains(h)).collect();
        for h in &new {
            crate::thread::suspend(*h, more);
        }
        if more {
            new.iter().for_each(|h| { crate::thread::wait_until_stopped(*h); });
        }
        done.extend(&new);
        if new.is_empty() || !more {
            break;
        }
    }
    // This one last: it stops on its way out of the call.
    if crate::thread::threads_of(&*target).iter().any(|t| t.handle == me) {
        crate::thread::suspend(me, more);
    }
    Ok(0)
}

/// Operation 11.
fn how_soon(s: &Strand, what: u64, value: u64) -> Result<u64, u32> {
    use crate::thread::{PRO_AUDIO, TIME_CRITICAL};
    let (why, on) = match what {
        0 => return Ok(s.priority.load(Ordering::Relaxed) as u32 as u64),
        1 => {
            let priority = value as i32;
            s.priority.store(priority, Ordering::Relaxed);
            (TIME_CRITICAL, priority >= 15)
        }
        2 => (PRO_AUDIO, value != 0),
        _ => return Err(ERROR_INVALID_PARAMETER),
    };
    if let Some(thread) = s.thread() {
        crate::thread::set_urgent(thread, why, on);
    }
    Ok(0)
}

/// Memory to be moved between the caller and another process.
#[repr(C)]
#[derive(Clone, Copy)]
struct Copy {
    /// In the other process.
    at: u64,
    /// In this one.
    here: u64,
    size: u64,
    /// Written: how much went.
    done: u64,
}

/// A `T` out of the caller's memory.
pub fn record<T: core::marker::Copy>(at: u64) -> Result<T, u32> {
    let mut r = core::mem::MaybeUninit::<T>::zeroed();
    let bytes = unsafe { core::slice::from_raw_parts_mut(r.as_mut_ptr() as *mut u8, core::mem::size_of::<T>()) };
    if !crate::vm::copy_from_user(bytes, at) {
        return Err(ERROR_NOACCESS);
    }
    Ok(unsafe { r.assume_init() })
}

pub fn give<T>(at: u64, what: &T) -> Result<(), u32> {
    let bytes = unsafe { core::slice::from_raw_parts(what as *const T as *const u8, core::mem::size_of::<T>()) };
    if crate::vm::copy_to_user(at, bytes) { Ok(()) } else { Err(ERROR_NOACCESS) }
}

/// Moves memory by way of the kernel's own, some at a time: only one
/// process's can be reached at once. It stops at what is not there.
fn copy(body: &Body, at: u64, write: bool) -> Result<u64, u32> {
    const AT_ONCE: u64 = 64 * 1024;
    let mut ask: Copy = record(at)?;
    let target = crate::process::pin(body).ok_or(ERROR_PARTIAL_COPY)?;
    let mut room = vec![0u8; ask.size.min(AT_ONCE) as usize];
    let mut why = Ok(0);
    ask.done = 0;
    while ask.done < ask.size {
        // To the end of a page over there, or of several: what can be
        // reached is all of a page or none of it.
        let there = ask.at.wrapping_add(ask.done);
        let here = ask.here.wrapping_add(ask.done);
        let n = (ask.size - ask.done).min(AT_ONCE - there % 4096).min(room.len() as u64);
        let part = &mut room[..n as usize];
        let moved = if write {
            if !crate::vm::copy_from_user(part, here) {
                why = Err(ERROR_NOACCESS);
                break;
            }
            put(&target, there, part, ask.done == 0)
        } else {
            let got = take(&target, there, part);
            if !crate::vm::copy_to_user(here, &part[..got]) {
                why = Err(ERROR_NOACCESS);
                break;
            }
            got
        };
        ask.done += moved as u64;
        if moved < n as usize {
            why = Err(ERROR_PARTIAL_COPY);
            break;
        }
    }
    drop(target);
    give(at, &ask)?;
    why
}

/// Pages of a stretch that begins anywhere, one after another: how far
/// along, and how much is in it.
fn pages(at: u64, size: usize) -> impl Iterator<Item = (usize, usize)> {
    let mut done = 0;
    core::iter::from_fn(move || {
        if done >= size {
            return None;
        }
        let n = (4096 - (at as usize + done) % 4096).min(size - done);
        done += n;
        Some((done - n, n))
    })
}

fn take(from: &Process, at: u64, into: &mut [u8]) -> usize {
    let mut got = 0;
    unsafe {
        crate::user::borrow_space(from as *const Process as *mut Process, || {
            for (i, n) in pages(at, into.len()) {
                if !crate::vm::copy_from_user(&mut into[i..i + n], at.wrapping_add(i as u64)) {
                    break;
                }
                got += n;
            }
        })
    }
    got
}

/// Windows writes over code that may not be written to, by letting it be
/// for as long as that takes, if the write begins there. A program that
/// patches another relies on it.
fn put(to: &Process, at: u64, from: &[u8], first: bool) -> usize {
    const CODE: u32 = 0x10 | 0x20;
    const EXECUTE_READWRITE: u32 = 0x40;
    let mut put = 0;
    unsafe {
        crate::user::borrow_space(to as *const Process as *mut Process, || {
            let was = match crate::vm::query(to, at) {
                Ok(q) if first && q.protect & CODE != 0 => {
                    let size = from.len() as u64;
                    crate::vm::protect(to, at, size.min(q.base + q.size - at), EXECUTE_READWRITE).ok()
                }
                _ => None,
            };
            for (i, n) in pages(at, from.len()) {
                if !crate::vm::copy_to_user(at.wrapping_add(i as u64), &from[i..i + n]) {
                    break;
                }
                put += n;
            }
            if let Some(was) = was {
                let _ = crate::vm::protect(to, at, (put as u64).max(1), was);
            }
        })
    }
    put
}

/// Something of `SYS_VM`'s, for another process.
#[repr(C)]
#[derive(Clone, Copy)]
struct Pages {
    op: u64,
    a: u64,
    b: u64,
    c: u64,
    d: u64,
}

fn vm_there(object: &Object, access: u32, at: u64) -> Result<u64, u32> {
    use may::process::*;
    let ask: Pages = record(at)?;
    let need = if ask.op == crate::vm::OP_QUERY { QUERY_INFORMATION } else { VM_OPERATION };
    let Object::Process(body) = object else { return Err(ERROR_INVALID_HANDLE) };
    if access & need == 0 {
        return Err(ERROR_ACCESS_DENIED);
    }
    let target = crate::process::pin(body).ok_or(ERROR_ACCESS_DENIED)?;
    let raw = &*target as *const Process as *mut Process;
    // In its own space: what is asked of the page tables is asked of the
    // ones that are loaded.
    let there = |f: &dyn Fn() -> Result<u64, u32>| unsafe { crate::user::borrow_space(raw, f) };
    match ask.op {
        crate::vm::OP_ALLOC => there(&|| crate::vm::allocate(&target, ask.a, ask.b, ask.c as u32, ask.d as u32)),
        crate::vm::OP_FREE => there(&|| crate::vm::free(&target, ask.a, ask.b, ask.c as u32).map(|_| 0)),
        crate::vm::OP_PROTECT => there(&|| crate::vm::protect(&target, ask.a, ask.b, ask.c as u32).map(|v| v as u64)),
        crate::vm::OP_QUERY => {
            let info = unsafe { crate::user::borrow_space(raw, || crate::vm::query(&target, ask.a)) }?;
            give(ask.b, &info.as_windows()).map(|_| 0)
        }
        _ => Err(ERROR_INVALID_PARAMETER),
    }
}

/// `SYS_PROCESS`.
pub fn call(op: u64, handle: u64, a: u64, b: u64) -> Result<u64, u32> {
    use crate::handles::named;
    // A process's right, or a thread's: which it is comes with the handle.
    let either = |process: u32, thread: u32| {
        let (object, access) = named(handle)?;
        let need = match object {
            Object::Process(_) => process,
            Object::Thread(_) => thread,
            _ => return Err(ERROR_INVALID_HANDLE),
        };
        if access & need == need { Ok((object, access)) } else { Err(ERROR_ACCESS_DENIED) }
    };
    let process = |need: u32| match either(need, 0)? {
        (Object::Process(b), _) => Ok(b),
        _ => Err(ERROR_INVALID_HANDLE),
    };
    let thread = |need: u32| match either(0, need)? {
        (Object::Thread(s), _) => Ok(s),
        _ => Err(ERROR_INVALID_HANDLE),
    };
    match op {
        0 => {
            // The low two bits of a number are ignored, as Windows does.
            let body = body(handle as u32 & !3).filter(|_| handle <= u32::MAX as u64).ok_or(ERROR_INVALID_PARAMETER)?;
            open(Object::Process(body), a as u32, b != 0)
        }
        1 => {
            let strand = strand(handle as u32).filter(|_| handle <= u32::MAX as u64).ok_or(ERROR_INVALID_PARAMETER)?;
            open(Object::Thread(strand), a as u32, b != 0)
        }
        2 => {
            let object = match b {
                1 => Object::Thread(thread(may::thread::TERMINATE)?),
                _ => Object::Process(process(may::process::TERMINATE)?),
            };
            terminate(&object, a as u32).map(|_| 0)
        }
        3 => {
            // Which it is and whether it has ended may be asked with any
            // right to look; what is told is the same.
            let (object, access) = either(may::process::QUERY_LIMITED, may::thread::QUERY_LIMITED)?;
            give(a, &about(&object, access)?).map(|_| 0)
        }
        4 => {
            let path = process(may::process::QUERY_LIMITED)?.image();
            let units: Vec<u16> = "C:".encode_utf16().chain(path.encode_utf16()).chain([0]).collect();
            if (units.len() as u64) > b {
                return Err(ERROR_INSUFFICIENT_BUFFER);
            }
            let bytes = unsafe { core::slice::from_raw_parts(units.as_ptr() as *const u8, units.len() * 2) };
            if !crate::vm::copy_to_user(a, bytes) {
                return Err(ERROR_NOACCESS);
            }
            Ok(units.len() as u64 - 1)
        }
        5 => copy(&*process(may::process::VM_READ)?, a, false),
        6 => copy(&*process(may::process::VM_WRITE | may::process::VM_OPERATION)?, a, true),
        7 | 8 => suspend(&*thread(may::thread::SUSPEND_RESUME)?, op == 7),
        9 => {
            let s = thread(if a == 1 { may::thread::SET_CONTEXT } else { may::thread::GET_CONTEXT })?;
            crate::syscall::context_call(s.thread().ok_or(ERROR_ACCESS_DENIED)?, a == 1, b).map(|_| 0)
        }
        10 => {
            let (object, access) = either(0, 0)?;
            vm_there(&object, access, a)
        }
        // A token of the process `handle` is on: who it runs as. `a` is
        // what the new handle is to allow, `b` whether a child gets it.
        12 => open(Object::Token(process(may::process::QUERY_LIMITED)?), a as u32, b != 0),
        13 | 14 => suspend_all(&*process(may::process::SUSPEND_RESUME)?, op == 13),
        11 => {
            // Either of the two rights will do.
            let (object, access) = either(0, 0)?;
            let Object::Thread(s) = object else { return Err(ERROR_INVALID_HANDLE) };
            let need = if a == 0 {
                may::thread::QUERY_INFORMATION | may::thread::QUERY_LIMITED
            } else {
                may::thread::SET_INFORMATION | may::thread::SET_LIMITED
            };
            if access & need == 0 {
                return Err(ERROR_ACCESS_DENIED);
            }
            how_soon(&s, a, b)
        }
        _ => Err(ERROR_INVALID_PARAMETER),
    }
}
