//! Whether every core still comes round, and who has waited too long.
//!
//! A kernel that has stopped somewhere does not say so. One core with
//! interrupts off for good, or two threads that each hold what the other
//! wants, and the rest go on, more and more of them ending up behind the
//! same door, until somebody holds down the power button and the log says
//! nothing. So:
//!
//! - every core leaves the time in a place of its own each time its timer
//!   goes, which it does every few milliseconds whatever else the core does,
//!   asleep or not - as long as it lets interrupts in;
//! - whoever has waited a millisecond for a lock says which lock, where in
//!   the source, and since when;
//! - two threads on different cores look at all of it once a second. The
//!   second does nothing but see that the first still does.
//!
//! A core that has been silent for a while is asked where it is by the
//! interrupt nothing puts off (`ending.rs`). All that is changed about it is
//! that it is written down: nobody is stopped for being slow.
//!
//! The cost is one store per timer tick, and nothing at all for a lock that
//! is free.

use crate::percpu::MAX_CPUS;
use core::panic::Location;
use core::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, AtomicU64, AtomicU8, AtomicUsize, Ordering};

/// Silent this long, it is asked where it is, for `watch` to show.
const CURIOUS_MS: u64 = 1_500;
/// This long, and the log says so. Healthy calls of six and a half seconds
/// have been seen, all of them reading or writing a stick.
const NOTE_MS: u64 = 10_000;
/// This long, and it is called stuck.
const STUCK_MS: u64 = 20_000;

// ---- the cores ------------------------------------------------------------

#[repr(align(64))]
struct Core {
    /// When its timer last went.
    beat: AtomicU64,
    /// The longest it was silent between two, and when that ended.
    longest: AtomicU64,
    ended: AtomicU64,
    /// Where it was found while it was silent, and in which silence: the
    /// beat before it.
    rip: AtomicU64,
    found: AtomicU64,
    /// Where it was in its longest.
    longest_rip: AtomicU64,
    /// What has been said about this silence: nothing, a note, stuck.
    said: AtomicU8,
}
static CORES: [Core; MAX_CPUS] = [const {
    Core {
        beat: AtomicU64::new(0), longest: AtomicU64::new(0), ended: AtomicU64::new(0), rip: AtomicU64::new(0),
        found: AtomicU64::new(0), longest_rip: AtomicU64::new(0), said: AtomicU8::new(0),
    }
}; MAX_CPUS];

/// From the timer's handler.
#[inline]
pub fn beat() {
    let c = &CORES[crate::percpu::core_index().min(MAX_CPUS - 1)];
    let now = crate::time::cycles();
    let last = c.beat.load(Ordering::Relaxed);
    c.beat.store(now, Ordering::Relaxed);
    if last != 0 && now.saturating_sub(last) > c.longest.load(Ordering::Relaxed) {
        c.longest.store(now - last, Ordering::Relaxed);
        c.ended.store(now, Ordering::Relaxed);
        c.longest_rip.store(if c.found.load(Ordering::Relaxed) == last { c.rip.load(Ordering::Relaxed) } else { 0 },
            Ordering::Relaxed);
    }
    let block = crate::percpu::block_address();
    if block != 0 && x86_64::registers::model_specific::GsBase::read().as_u64() != block {
        stray(block);
    }
}

/// How often a tick found something else than this core's block in GS.
static STRAY: AtomicU32 = AtomicU32::new(0);
pub fn strays() -> u32 {
    STRAY.load(Ordering::Relaxed)
}

/// The kernel on this core has a program's block for its own: the next
/// system call would take the stack it is to run on out of it, which is the
/// top of a program's. Nothing may ever let it come to this, a check fails
/// if it has, and it is put right all the same.
#[cold]
fn stray(block: u64) {
    x86_64::registers::model_specific::GsBase::write(x86_64::VirtAddr::new(block));
    STRAY.fetch_add(1, Ordering::Relaxed);
}

/// Forgets the longest silences, to measure from here.
pub fn from_here() {
    for c in &CORES {
        c.longest.store(0, Ordering::Relaxed);
        c.longest_rip.store(0, Ordering::Relaxed);
    }
    for w in &WORST {
        w.at.store(core::ptr::null_mut(), Ordering::Relaxed);
        w.times.store(0, Ordering::Relaxed);
        w.longest.store(0, Ordering::Relaxed);
        w.total.store(0, Ordering::Relaxed);
    }
}

/// (Core, longest silence in cycles, when it ended, where it was found in
/// it or 0.)
pub fn silences() -> impl Iterator<Item = (usize, u64, u64, u64)> {
    (0..MAX_CPUS).filter(|&i| CORES[i].beat.load(Ordering::Relaxed) != 0).map(|i| {
        let c = &CORES[i];
        (i, c.longest.load(Ordering::Relaxed), c.ended.load(Ordering::Relaxed), c.longest_rip.load(Ordering::Relaxed))
    })
}

// ---- the locks ------------------------------------------------------------

/// One waiter.
#[repr(align(64))]
struct Slot {
    /// Which lock; zero is a free slot.
    lock: AtomicUsize,
    at: AtomicPtr<Location<'static>>,
    since: AtomicU64,
    core: AtomicU32,
    thread: AtomicU32,
    said: AtomicU8,
}
static WAITING: [Slot; 64] = [const {
    Slot {
        lock: AtomicUsize::new(0), at: AtomicPtr::new(core::ptr::null_mut()), since: AtomicU64::new(0),
        core: AtomicU32::new(0), thread: AtomicU32::new(0), said: AtomicU8::new(0),
    }
}; 64];

/// The places that have waited, each once.
struct Worst {
    at: AtomicPtr<Location<'static>>,
    times: AtomicU32,
    longest: AtomicU64,
    total: AtomicU64,
}
static WORST: [Worst; 32] = [const {
    Worst { at: AtomicPtr::new(core::ptr::null_mut()), times: AtomicU32::new(0), longest: AtomicU64::new(0), total: AtomicU64::new(0) }
}; 32];

/// Somebody waiting for a lock, from the first time it was not to be had
/// until it is.
pub struct Wait {
    lock: usize,
    at: &'static Location<'static>,
    began: u64,
    slot: usize,
}
const NONE: usize = usize::MAX;
/// All were taken when it looked.
const FULL: usize = usize::MAX - 1;

impl Wait {
    pub fn new(lock: usize, at: &'static Location<'static>) -> Self {
        Self { lock, at, began: crate::time::cycles(), slot: NONE }
    }

    /// Still waiting, and for how many milliseconds. After one it is written
    /// down.
    #[inline]
    pub fn still(&mut self) -> u64 {
        let ms = crate::time::ms_since(self.began);
        if ms > 0 && self.slot == NONE {
            self.write_down();
        }
        ms
    }

    #[cold]
    fn write_down(&mut self) {
        self.slot = FULL;
        for (i, s) in WAITING.iter().enumerate() {
            if s.lock.load(Ordering::Relaxed) == 0
                && s.lock.compare_exchange(0, self.lock, Ordering::AcqRel, Ordering::Relaxed).is_ok()
            {
                s.said.store(0, Ordering::Relaxed);
                s.core.store(crate::percpu::core_index() as u32, Ordering::Relaxed);
                s.thread.store(crate::thread::current_slot() as u32, Ordering::Relaxed);
                s.at.store(self.at as *const _ as *mut _, Ordering::Relaxed);
                // Last, and what says that the rest is there.
                s.since.store(self.began, Ordering::Release);
                self.slot = i;
                return;
            }
        }
    }
}

impl Drop for Wait {
    fn drop(&mut self) {
        if self.slot == NONE {
            return;
        }
        if let Some(s) = WAITING.get(self.slot) {
            s.since.store(0, Ordering::Release);
            s.lock.store(0, Ordering::Release);
        }
        let took = crate::time::cycles().saturating_sub(self.began);
        let me = self.at as *const _ as *mut Location<'static>;
        for w in &WORST {
            let there = w.at.load(Ordering::Relaxed);
            if there == me || there.is_null()
                && w.at.compare_exchange(there, me, Ordering::AcqRel, Ordering::Acquire).map_or_else(|now| now == me, |_| true)
            {
                w.times.fetch_add(1, Ordering::Relaxed);
                w.longest.fetch_max(took, Ordering::Relaxed);
                w.total.fetch_add(took, Ordering::Relaxed);
                return;
            }
        }
    }
}

/// Places in the source that have waited more than a millisecond for a
/// lock: times, longest, and altogether, in cycles.
pub fn waits() -> impl Iterator<Item = (&'static Location<'static>, u32, u64, u64)> {
    WORST.iter().filter_map(|w| {
        let at = unsafe { w.at.load(Ordering::Acquire).as_ref()? };
        Some((at, w.times.load(Ordering::Relaxed), w.longest.load(Ordering::Relaxed), w.total.load(Ordering::Relaxed)))
    })
}

/// Where somebody who waits for this lock asked for it.
pub fn waiting_at(lock: usize) -> Option<&'static Location<'static>> {
    WAITING.iter().find(|s| s.lock.load(Ordering::Acquire) == lock && s.since.load(Ordering::Acquire) != 0)
        .and_then(|s| unsafe { s.at.load(Ordering::Relaxed).as_ref() })
}

// ---- those who look -----------------------------------------------------------

/// When somebody last did.
static LOOKED: AtomicU64 = AtomicU64::new(0);
static LOOKS: AtomicU64 = AtomicU64::new(0);
/// Silences and waits that were called stuck, and those that ended after all.
static STUCK: AtomicU32 = AtomicU32::new(0);

/// (Looks, how long since the last one in cycles, things found stuck.)
pub fn state() -> (u64, u64, u32) {
    (LOOKS.load(Ordering::Relaxed), crate::time::cycles().saturating_sub(LOOKED.load(Ordering::Relaxed)), STUCK.load(Ordering::Relaxed))
}

/// Two threads on two cores, neither the first, which is the busiest.
pub fn start() {
    static STARTED: AtomicBool = AtomicBool::new(false);
    if STARTED.swap(true, Ordering::AcqRel) {
        return;
    }
    LOOKED.store(crate::time::cycles(), Ordering::Relaxed);
    crate::stick::start();
    crate::cooling::start();
    crate::mca::report();
    let cores = crate::thread::cores_ready().max(1);
    if crate::thread::spawn_on(1 % cores, "watcher", first).is_none() {
        crate::thread::spawn("watcher", first);
    }
    if cores > 1 {
        crate::thread::spawn_on(cores - 1, "second watcher", second);
    }
}

extern "C" fn first() -> ! {
    rounds(0)
}

/// In its place when it has not looked for three seconds: it shares a core,
/// and that core may be the one.
extern "C" fn second() -> ! {
    rounds(3_000)
}

fn rounds(late_ms: u64) -> ! {
    // At most eight pieces of the box.
    let mut buffer = crate::heap::filled(crate::blackbox::BUFFER, 0u8);
    loop {
        crate::thread::arm(crate::thread::Wait::Until(crate::time::cycles() + crate::time::ms(1000)));
        crate::thread::sleep();
        crate::thread::disarm();
        if late_ms != 0 && crate::time::ms_since(LOOKED.load(Ordering::Acquire)) < late_ms {
            continue;
        }
        LOOKED.store(crate::time::cycles(), Ordering::Release);
        LOOKS.fetch_add(1, Ordering::Relaxed);
        look();
        crate::fence::tell_later();
        crate::arith::tell();
        crate::own::look();
        if let Some(b) = buffer.as_mut() {
            crate::blackbox::write_now(b);
        }
    }
}

/// What a silence or a wait of this length is to be called, if that has
/// not been said yet.
pub fn verdict(ms: u64, said: u8) -> Option<u8> {
    let is = if ms >= STUCK_MS { 2 } else if ms >= NOTE_MS { 1 } else { 0 };
    (is > said).then_some(is)
}

fn look() {
    let me = crate::percpu::core_index();
    for (i, c) in CORES.iter().enumerate() {
        let beat = c.beat.load(Ordering::Relaxed);
        if beat == 0 || i == me || !crate::smp::listens(i) {
            continue;
        }
        let ms = crate::time::ms_since(beat);
        if ms < CURIOUS_MS {
            if c.said.swap(0, Ordering::Relaxed) != 0 {
                crate::log_println!("  watch: core {} moved again", i);
            }
            continue;
        }
        let found = if c.found.load(Ordering::Relaxed) == beat && verdict(ms, c.said.load(Ordering::Relaxed)).is_none() {
            None
        } else {
            crate::ending::where_is(i)
        };
        if let Some((f, _)) = &found {
            c.rip.store(f.rip, Ordering::Relaxed);
            c.found.store(beat, Ordering::Relaxed);
        }
        if let Some(v) = verdict(ms, c.said.load(Ordering::Relaxed)) {
            c.said.store(v, Ordering::Relaxed);
            match found {
                Some((f, tables)) => crate::log_println!(
                    "  watch: core {} {} for {} s, in {} at {:#x}, stack {:#x}, tables {:#x}{}", i,
                    if v == 2 { "is STUCK: silent" } else { "has been silent" }, ms / 1000,
                    if f.cs & 3 == 3 { "a program" } else { "the kernel" }, f.rip, f.rsp, tables,
                    if f.rflags & 1 << 9 == 0 { ", interrupts off" } else { "" }),
                None => crate::log_println!("  watch: core {} has been silent for {} s and does not say where it is", i, ms / 1000),
            }
            if v == 2 {
                STUCK.fetch_add(1, Ordering::Relaxed);
                crate::trace::dump_to_log(24);
            }
        }
    }
    for s in &WAITING {
        let since = s.since.load(Ordering::Acquire);
        let Some(at) = (unsafe { s.at.load(Ordering::Relaxed).as_ref() }) else { continue };
        if since == 0 {
            continue;
        }
        let ms = crate::time::ms_since(since);
        if let Some(v) = verdict(ms, s.said.load(Ordering::Relaxed)) {
            s.said.store(v, Ordering::Relaxed);
            STUCK.fetch_add((v == 2) as u32, Ordering::Relaxed);
            crate::log_println!("  watch: thread {} on core {} {} {} s for the lock at {:#x}, asked for at {}:{}",
                s.thread.load(Ordering::Relaxed), s.core.load(Ordering::Relaxed),
                if v == 2 { "is STUCK: it has waited" } else { "has waited" }, ms / 1000,
                s.lock.load(Ordering::Relaxed), at.file(), at.line());
        }
    }
    static SAID: AtomicU32 = AtomicU32::new(0);
    let strays = strays();
    if SAID.swap(strays, Ordering::Relaxed) != strays {
        crate::log_println!("  watch: a core had a program's block in GS, {} time(s) so far - put right", strays);
    }
    crate::commands::look_at_the_desktop();
}
