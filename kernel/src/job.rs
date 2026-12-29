//! Jobs: programs taken together. They are counted, held to limits, and
//! ended at one stroke.
//!
//! A program that starts others puts them in a job and says
//! KILL_ON_JOB_CLOSE, so that when it ends, however it ends, they do too:
//! the job's last handle goes with it. What a program in a job starts is in
//! it as well, so none gets away.
//!
//! A program may be in several, one inside another. Here it is simply in
//! each of them, and is held to what every one says.

use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

use crate::handles::Object;
use crate::life::{may, Body};
use crate::lock::Mutex;
use crate::thread::{NoPreempt, Wait};

/// `job(op, job, a, b)`; `vm::FAILED` and Windows' error where it is
/// refused. By `op`:
///
/// 0. makes one, or finds the one with its name: `job` is where a `Make` is.
///    The new handle, and `EXISTED`;
/// 1. puts a process in it, by its handle `a`;
/// 2. sets its limits, a JOBOBJECT_EXTENDED_LIMIT_INFORMATION at `a`. Of
///    the flags those in `b`, and where that is not all, only what the
///    basic structure has;
/// 3. sets what it may do on the screen, `a`, which is only kept;
/// 4. writes `About` at `a`;
/// 5. writes the numbers of its processes at `a`, four bytes each, as many
///    as `b` and there are, and answers how many there are;
/// 6. ends them all with the code `a`;
/// 7. whether the process `a` is in it, or for no job in any.
///
/// For `job` zero, 4 and 5 are about the one the caller is in.
pub const SYS_JOB: u64 = 116;

const ERROR_ACCESS_DENIED: u32 = 5;
const ERROR_INVALID_HANDLE: u32 = 6;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_NOT_ENOUGH_QUOTA: u32 = 1816;
const EXISTED: u64 = 1 << 32;

/// What a handle to one may allow.
const ASSIGN: u32 = 1;
const SET: u32 = 2;
const QUERY: u32 = 4;
const TERMINATE: u32 = 8;
/// To read, to write, to use, and all of it.
pub const GENERAL: [u32; 4] = [0x0002_0004, 0x0002_000B, 0x0012_0000, 0x001F_003F];

/// JOBOBJECT_EXTENDED_LIMIT_INFORMATION, as words, and the ones that are
/// known here: LimitFlags and ActiveProcessLimit. The rest is kept and told.
pub const LIMITS: usize = 36;
const BASIC: usize = 16;
const FLAGS: usize = 4;
const MOST_ACTIVE: usize = 10;
/// PriorityClass and SchedulingClass, and what they are until they are set.
const CLASSES: core::ops::Range<usize> = 14..16;
const USUAL: [u32; 2] = [0x20, 5];
const ACTIVE_PROCESS: u32 = 0x8;
const BREAKAWAY_OK: u32 = 0x800;
const SILENT_BREAKAWAY_OK: u32 = 0x1000;
const KILL_ON_JOB_CLOSE: u32 = 0x2000;

pub struct Job {
    state: Mutex<State>,
    /// It was ended, which is what a wait on it waits for.
    over: AtomicBool,
}

struct State {
    limits: [u32; LIMITS],
    screen: u32,
    /// Those that have not ended.
    members: Vec<Weak<Body>>,
    /// How many there ever were, and cycles that those that have ended ran.
    ever: u32,
    spent: u64,
    /// Its last handle has gone, and with KILL_ON_JOB_CLOSE all of them did.
    shut: bool,
}

/// What handles are on. The job itself is there for as long as a process is
/// in it; this goes with the last handle.
pub struct Holder {
    pub job: Arc<Job>,
    name: Vec<u16>,
}

impl Drop for Holder {
    fn drop(&mut self) {
        if !self.name.is_empty() {
            crate::names::gone(&self.name, self as *const Holder as *const ());
        }
        let shut = self.job.with(|s| {
            s.shut = s.limits[FLAGS] & KILL_ON_JOB_CLOSE != 0;
            s.shut
        });
        if shut {
            self.job.end(0);
        }
    }
}

impl Job {
    fn with<T>(&self, f: impl FnOnce(&mut State) -> T) -> T {
        let _pinned = NoPreempt::new();
        f(&mut self.state.lock())
    }

    fn flags(&self) -> u32 {
        self.with(|s| s.limits[FLAGS])
    }

    pub fn waited(&self) -> (bool, Wait) {
        (self.over.load(Ordering::Acquire), Wait::Object(self as *const Job as u64))
    }

    /// Those in it that have not ended.
    fn members(&self) -> Vec<Arc<Body>> {
        self.with(|s| s.members.iter().filter_map(Weak::upgrade).collect())
    }

    /// Ends every process in it. Not called with anything locked: finding a
    /// process waits for others doing so.
    ///
    /// Until a look finds none that has not been told: one of them may have
    /// been starting another. One that is told by then starts no more
    /// (`put_in_with_parent`).
    fn end(&self, code: u32) {
        loop {
            let mut more = false;
            for body in self.members() {
                if let Some(p) = crate::process::pin(&body).filter(|p| !p.ending.load(Ordering::Acquire)) {
                    p.end(code as u64);
                    more = true;
                }
            }
            if !more {
                return;
            }
        }
    }

    /// Room for one more, taken. False where its limit is reached, or where
    /// nothing is to be in it any more.
    fn admit(&self, body: &Arc<Body>) -> bool {
        self.with(|s| {
            if s.shut || s.limits[FLAGS] & ACTIVE_PROCESS != 0 && s.members.len() >= s.limits[MOST_ACTIVE] as usize {
                return false;
            }
            s.members.push(Arc::downgrade(body));
            s.ever += 1;
            true
        })
    }

    fn remove(&self, body: &Body, admitted: bool, spent: u64) {
        self.with(|s| {
            s.members.retain(|m| !core::ptr::eq(m.as_ptr(), body));
            s.spent += spent;
            if !admitted {
                s.ever -= 1;
            }
        });
    }
}

/// The jobs a process is in.
pub fn of(body: &Body) -> Vec<Arc<Job>> {
    let _pinned = NoPreempt::new();
    body.jobs.lock().clone()
}

/// Puts a process in these, and in none where one of them has no room.
pub fn put_in(jobs: &[Arc<Job>], body: &Arc<Body>) -> Result<(), u32> {
    let is_in = of(body);
    let mut done: Vec<&Arc<Job>> = Vec::new();
    for job in jobs {
        if is_in.iter().chain(done.iter().copied()).any(|j| Arc::ptr_eq(j, job)) {
            continue;
        }
        if !job.admit(body) {
            done.iter().for_each(|j| j.remove(body, false, 0));
            return Err(ERROR_NOT_ENOUGH_QUOTA);
        }
        done.push(job);
    }
    let _pinned = NoPreempt::new();
    body.jobs.lock().extend(done.into_iter().cloned());
    Ok(())
}

/// Puts a process that is being started in these, unless who starts it has
/// been told to end: its job may be ending with it.
pub fn put_in_with_parent(jobs: &[Arc<Job>], body: &Arc<Body>, parent: Option<&crate::process::Process>) -> Result<(), u32> {
    put_in(jobs, body)?;
    if parent.is_some_and(|p| p.ending.load(Ordering::SeqCst)) {
        return Err(ERROR_ACCESS_DENIED);
    }
    Ok(())
}

/// The ones a child of `parent` is in from the start. It leaves those that
/// let it, if it asks to or they send it; error 5 where it asks and one of
/// them does not let it.
pub fn inherited(parent: &Body, breaks_away: bool) -> Result<Vec<Arc<Job>>, u32> {
    let mut stays = Vec::new();
    for job in of(parent) {
        let flags = job.flags();
        if flags & SILENT_BREAKAWAY_OK != 0 {
            continue;
        }
        if !breaks_away {
            stays.push(job);
        } else if flags & BREAKAWAY_OK == 0 {
            return Err(ERROR_ACCESS_DENIED);
        }
    }
    Ok(stays)
}

/// A process is over. It was in its jobs, and still says so.
pub fn process_over(body: &Body, spent: u64) {
    of(body).iter().for_each(|job| job.remove(body, true, spent));
}

/// A job by its handle, for this.
pub fn by_handle(h: u64, need: u32) -> Result<Arc<Job>, u32> {
    match crate::handles::named(h)? {
        (Object::Job(_), access) if access & need != need => Err(ERROR_ACCESS_DENIED),
        (Object::Job(holder), _) => Ok(holder.job.clone()),
        _ => Err(ERROR_INVALID_HANDLE),
    }
}

/// To start a process in it.
pub fn to_start_in(h: u64) -> Result<Arc<Job>, u32> {
    by_handle(h, ASSIGN)
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Make {
    name: u64,
    /// In units, and zero for none.
    name_length: u32,
    /// What the handle is to allow.
    access: u32,
    /// Marked for a child.
    inherit: u32,
    only_open: u32,
}

fn make(at: u64) -> Result<u64, u32> {
    let p = crate::process::current().ok_or(ERROR_INVALID_HANDLE)?;
    let ask: Make = crate::life::record(at)?;
    let name = crate::names::from_user(ask.name, ask.name_length)?;
    let fresh = |name: &[u16]| {
        let mut limits = [0; LIMITS];
        limits[CLASSES].copy_from_slice(&USUAL);
        let state = State { limits, screen: 0, members: Vec::new(), ever: 0, spent: 0, shut: false };
        let job = Arc::new(Job { state: Mutex::new(state), over: AtomicBool::new(false) });
        Object::Job(Arc::new(Holder { job, name: name.to_vec() }))
    };
    let (object, existed) = match (name.is_empty(), ask.only_open != 0) {
        (true, true) => return Err(ERROR_INVALID_PARAMETER),
        (true, false) => (fresh(&[]), false),
        (false, only_open) => crate::names::find_or(&name, (!only_open).then_some(|| fresh(&name)))?,
    };
    if !matches!(object, Object::Job(_)) {
        return Err(ERROR_INVALID_HANDLE);
    }
    let access = object.rights(ask.access);
    if access == 0 {
        return Err(ERROR_ACCESS_DENIED);
    }
    let h = crate::handles::add(p, object, access, ask.inherit != 0)?;
    Ok(h as u64 | if existed { EXISTED } else { 0 })
}

/// What 4 writes.
#[repr(C)]
struct About {
    limits: [u32; LIMITS],
    screen: u32,
    ever: u32,
    active: u32,
    _pad: u32,
    /// Hundreds of nanoseconds that its processes have run.
    spent: u64,
}

fn process(h: u64, need: u32) -> Result<Arc<Body>, u32> {
    match crate::handles::named(h)? {
        (Object::Process(_), access) if access & need != need => Err(ERROR_ACCESS_DENIED),
        (Object::Process(body), _) => Ok(body),
        _ => Err(ERROR_INVALID_HANDLE),
    }
}

/// `SYS_JOB`.
pub fn call(op: u64, h: u64, a: u64, b: u64) -> Result<u64, u32> {
    let me = crate::process::current().ok_or(ERROR_INVALID_HANDLE)?;
    let asked = || match h {
        // The one it was put in last, which is the innermost.
        0 => of(&me.body).pop().ok_or(ERROR_ACCESS_DENIED),
        h => by_handle(h, QUERY),
    };
    match op {
        0 => make(h),
        1 => {
            let job = by_handle(h, ASSIGN)?;
            let body = process(a, may::process::SET_QUOTA | may::process::TERMINATE)?;
            // Not to be taken apart meanwhile, which takes it out of its jobs.
            let p = crate::process::pin(&body).ok_or(ERROR_ACCESS_DENIED)?;
            if p.ending.load(Ordering::Acquire) {
                return Err(ERROR_ACCESS_DENIED);
            }
            put_in(&[job], &body).map(|_| 0)
        }
        2 => {
            let job = by_handle(h, SET)?;
            let limits: [u32; LIMITS] = crate::life::record(a)?;
            let mask = b as u32;
            let words = if mask == u32::MAX { LIMITS } else { BASIC };
            job.with(|s| {
                let kept = s.limits[FLAGS] & !mask;
                s.limits[..words].copy_from_slice(&limits[..words]);
                s.limits[FLAGS] = limits[FLAGS] & mask | kept;
            });
            Ok(0)
        }
        3 => {
            by_handle(h, SET)?.with(|s| s.screen = a as u32);
            Ok(0)
        }
        4 => {
            let job = asked()?;
            let so_far: u64 = job.members().iter()
                .filter_map(|b| crate::process::pin(b).and_then(|p| crate::process::spent_in(&*p)))
                .sum();
            let about = job.with(|s| About {
                limits: s.limits, screen: s.screen, ever: s.ever, active: s.members.len() as u32, _pad: 0,
                spent: crate::life::hundreds_of_ns(s.spent + so_far),
            });
            crate::life::give(a, &about).map(|_| 0)
        }
        5 => {
            let pids: Vec<u32> = asked()?.members().iter().map(|b| b.pid).collect();
            for (i, pid) in pids.iter().enumerate().take(b as usize) {
                crate::life::give(a + 4 * i as u64, pid)?;
            }
            Ok(pids.len() as u64)
        }
        6 => {
            let job = by_handle(h, TERMINATE)?;
            job.end(a as u32);
            job.over.store(true, Ordering::Release);
            crate::thread::wake(job.waited().1);
            Ok(0)
        }
        7 => {
            let asked = process(a, may::process::QUERY_LIMITED)?;
            let jobs = of(&asked);
            Ok(match h {
                0 => !jobs.is_empty(),
                h => {
                    let job = by_handle(h, QUERY)?;
                    jobs.iter().any(|j| Arc::ptr_eq(j, &job))
                }
            } as u64)
        }
        _ => Err(ERROR_INVALID_PARAMETER),
    }
}
