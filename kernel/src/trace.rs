//! A ring of recent events, for the bugs that do not survive a print.
//!
//! This exists because of how the last few bugs were actually found, and
//! how expensive that was. The method was: guess at the mechanism, add
//! `serial_println!` where the guess says to look, rebuild, boot, read,
//! delete the prints, repeat. Each turn of that costs a build and a boot,
//! and the prints are thrown away afterwards - so the next bug in the
//! same area starts from nothing again.
//!
//! Worse, printing changes what it measures. A `serial_println!` inside a
//! thread switch takes a lock, and a lock in the scheduler is the one
//! place a lock must not be; printing inside a system call reorders the
//! timing that the bug depends on. Several of the hypotheses that "did
//! not reproduce" may simply have been printed away.
//!
//! So: a fixed ring of plain records for each core, written without locks
//! or formatting, costing a timestamp and five stores to memory no other
//! core writes. It was one ring with one counter, which every core wrote to
//! twice for every system call. Nothing here
//! allocates, nothing takes a lock, nothing can block. It is always on,
//! because a trace that has to be switched on is a trace that is off
//! when the thing happens.
//!
//! Read it with `trace` at the prompt, or find it under `---- trace ----`
//! in BOOT.LOG after a fault, which is the case this was built for: a
//! machine that has already stopped cannot be asked anything, so what it
//! knew has to have been written down before it got there.

use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

/// What happened. Kept narrow on purpose - an event nobody reads is a
/// line of noise in front of the one that matters.
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u64)]
pub enum Event {
    /// Thread switch: from, to, and the switch count.
    Switch = 1,
    /// A system call arriving: number, the return address, the thread.
    CallIn = 2,
    /// A system call leaving: number, the return address, the result.
    CallOut = 3,
    /// Ring 3 entered: entry point, stack, process id.
    Enter = 4,
    /// Ring 3 left, by exit or by fault: status, process id.
    Leave = 5,
    /// The page tables changed: the new table, the process id.
    Tables = 6,
    /// A fault, in either ring: the address, the instruction pointer.
    Fault = 7,
    /// A program's thread block moved: the new base, which register.
    Block = 8,
    /// Whatever is being chased this week.
    Mark = 9,
    /// Something the kernel began that no system call says: 0 a disk, 1
    /// the network, 2 a command. For `song.rs`.
    Deed = 10,
}

impl Event {
    fn from(n: u64) -> Option<Event> {
        [Event::Switch, Event::CallIn, Event::CallOut, Event::Enter, Event::Leave, Event::Tables, Event::Fault,
         Event::Block, Event::Mark, Event::Deed].into_iter().find(|e| *e as u64 == n)
    }
}

/// One event. Four words, written in a fixed order, no formatting.
///
/// `when` is a raw timestamp count rather than a time: converting it
/// needs the calibration, and the calibration is itself something worth
/// tracing. Differences between raw counts are the useful part anyway.
struct Record {
    when: AtomicU64,
    kind: AtomicU64,
    a: AtomicU64,
    b: AtomicU64,
    c: AtomicU64,
}

impl Record {
    #[allow(clippy::declare_interior_mutable_const)]
    const EMPTY: Self = Self {
        when: AtomicU64::new(0),
        kind: AtomicU64::new(0),
        a: AtomicU64::new(0),
        b: AtomicU64::new(0),
        c: AtomicU64::new(0),
    };
}

/// A power of two, so the wrap is a mask rather than a division. For each
/// core: sixteen of them keep four times what the one ring did.
const SIZE: usize = 256;
const MASK: usize = SIZE - 1;

/// One core's. On lines of its own, and written by nobody else.
#[repr(align(64))]
struct Ring {
    next: AtomicUsize,
    /// System calls that came in, which is counted here because the line is
    /// this core's already.
    calls: AtomicU64,
    events: [Record; SIZE],
}

static RINGS: [Ring; crate::percpu::MAX_CPUS] =
    [const { Ring { next: AtomicUsize::new(0), calls: AtomicU64::new(0), events: [Record::EMPTY; SIZE] } }; crate::percpu::MAX_CPUS];
static ON: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(true);

/// Records one event.
///
/// Safe to call from an interrupt handler, from inside a lock, and from
/// the scheduler, which is the whole point: one instruction to claim a
/// slot, five relaxed stores, no lock and no allocation. A handler that
/// comes in between gets the next slot.
///
/// A reader can catch a slot half-written. That is accepted rather than
/// guarded, because guarding it means a lock, and a lock here means this
/// cannot be called from the places worth calling it from.
#[inline]
pub fn put(kind: Event, a: u64, b: u64, c: u64) {
    put_at(crate::time::cycles(), kind, a, b, c)
}

/// The same for somebody who has just looked at the clock.
#[inline]
pub fn put_at(now: u64, kind: Event, a: u64, b: u64, c: u64) {
    if !ON.load(Ordering::Relaxed) {
        return;
    }
    let ring = &RINGS[crate::percpu::core_index() % crate::percpu::MAX_CPUS];
    // Not `lock`ed: only this core adds to it, and an interrupt cannot come
    // into the middle of one instruction.
    let mut i = 1usize;
    unsafe {
        core::arch::asm!("xadd qword ptr [{}], {}", in(reg) ring.next.as_ptr(), inout(reg) i, options(nostack));
    }
    let r = &ring.events[i & MASK];
    r.when.store(now, Ordering::Relaxed);
    r.a.store(a, Ordering::Relaxed);
    r.b.store(b, Ordering::Relaxed);
    r.c.store(c, Ordering::Relaxed);
    // Last, so a reader that sees a kind has probably seen the rest.
    r.kind.store(kind as u64, Ordering::Relaxed);
}

/// A system call arriving.
#[inline]
pub fn call_in(now: u64, number: u64, from: u64, thread: u64) {
    let calls = &RINGS[crate::percpu::core_index() % crate::percpu::MAX_CPUS].calls;
    // Interrupts are off, and nobody else writes it.
    calls.store(calls.load(Ordering::Relaxed) + 1, Ordering::Relaxed);
    put_at(now, Event::CallIn, number, from, thread);
}

/// How many calls have come across the boundary.
pub fn calls() -> u64 {
    RINGS.iter().map(|r| r.calls.load(Ordering::Relaxed)).sum()
}

/// Stops recording, so that reading the ring does not scroll the thing
/// being read off the end of it.
pub fn freeze() {
    ON.store(false, Ordering::Relaxed);
}

pub fn thaw() {
    ON.store(true, Ordering::Relaxed);
}

/// How many events have been recorded since boot, wrapping included.
pub fn count() -> usize {
    RINGS.iter().map(|r| r.next.load(Ordering::Relaxed)).sum()
}

/// One event as it is read: when, on which core, what.
#[derive(Clone, Copy)]
pub struct Seen {
    pub when: u64,
    pub core: usize,
    pub kind: Event,
    pub a: u64,
    pub b: u64,
    pub c: u64,
}

/// The events there are, newest first, everybody's in the order they
/// happened, for as long as `more` says yes. Reads while others write, so
/// one may be half of two; a core that writes a whole ring meanwhile hands
/// over newer ones, never something else's memory.
pub fn back(mut more: impl FnMut(&Seen) -> bool) {
    // How far back each core's has been read.
    let mut at = [0usize; crate::percpu::MAX_CPUS];
    let mut left = [0usize; crate::percpu::MAX_CPUS];
    let mut heads: [Option<Seen>; crate::percpu::MAX_CPUS] = [None; crate::percpu::MAX_CPUS];
    let step = |core: usize, at: &mut usize, left: &mut usize| -> Option<Seen> {
        while *left > 0 {
            *left -= 1;
            *at = at.wrapping_sub(1);
            let r = &RINGS[core].events[*at & MASK];
            if let Some(kind) = Event::from(r.kind.load(Ordering::Relaxed)) {
                return Some(Seen {
                    when: r.when.load(Ordering::Relaxed), core, kind,
                    a: r.a.load(Ordering::Relaxed), b: r.b.load(Ordering::Relaxed), c: r.c.load(Ordering::Relaxed),
                });
            }
        }
        None
    };
    let mut cores = 0;
    for (core, ring) in RINGS.iter().enumerate() {
        at[core] = ring.next.load(Ordering::Relaxed);
        left[core] = at[core].min(SIZE);
        heads[core] = step(core, &mut at[core], &mut left[core]);
        if heads[core].is_some() {
            cores = core + 1;
        }
    }
    while let Some(core) = (0..cores).filter(|c| heads[*c].is_some()).max_by_key(|c| heads[*c].map_or(0, |h| h.when)) {
        let Some(e) = heads[core] else { return };
        if !more(&e) {
            return;
        }
        heads[core] = step(core, &mut at[core], &mut left[core]);
    }
}

/// Prints the last `n` events, oldest first.
///
/// Oldest first because the question is almost always "what led to
/// this", and reading a cause backwards is harder than it sounds.
/// Timestamps are shown as the gap since the previous event, because an
/// absolute cycle count says nothing and a gap says which step was slow.
pub fn dump(n: usize) {
    freeze();
    let mut last_ones: alloc::vec::Vec<Seen> = alloc::vec::Vec::new();
    back(|e| {
        last_ones.push(*e);
        last_ones.len() < n
    });
    crate::serial_println!("  ---- trace ---- ({} events, showing {})", count(), last_ones.len());
    let mut last = 0u64;
    for e in last_ones.iter().rev() {
        let gap = if last == 0 { 0 } else { e.when.saturating_sub(last) };
        last = e.when;
        crate::serial_println!("    {}", Told(e, gap));
    }
    thaw();
}

/// The last `n` into the log alone, newest first, by a thread that has
/// found something wrong and lets everybody go on.
pub fn dump_to_log(n: usize) {
    let (mut left, mut last) = (n, 0u64);
    back(|e| {
        let gap = if last == 0 { 0 } else { last.saturating_sub(e.when) };
        last = e.when;
        crate::log_println!("    {}", Told(e, gap));
        left = left.saturating_sub(1);
        left > 0
    });
}

/// An event in words, with the gap before it.
pub struct Told<'a>(pub &'a Seen, pub u64);

impl core::fmt::Display for Told<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        let Told(e, gap) = self;
        let (a, b, c) = (e.a, e.b, e.c);
        write!(f, "+{:<9} {:>2}  ", gap, e.core)?;
        match e.kind {
            Event::Switch => write!(f, "switch   t{} -> t{}   (switch {})", a, b, c),
            Event::CallIn => write!(f, "call in  {} ({}) from {:#x}   t{}", a, crate::syscall::call_name(a), b, c),
            Event::CallOut => write!(f, "call out {} to {:#x}   = {:#x}", a, b, c),
            Event::Enter => write!(f, "ring 3   entry {:#x} stack {:#x}   process {}", a, b, c),
            Event::Leave => write!(f, "left     status {:#x}   process {}", a, b),
            Event::Tables => write!(f, "tables   {:#x}   process {}", a, b),
            Event::Fault => write!(f, "FAULT    at {:#x} rip {:#x} ring {}", a, b, c),
            Event::Block => write!(f, "gs       {:#x} -> {}   t{}", a, if b == 0 { "active" } else { "kernel" }, c),
            Event::Mark => write!(f, "mark     {:#x} {:#x} {:#x}", a, b, c),
            Event::Deed => write!(f, "deed     {}", ["a disk", "the network", "a command"].get(a as usize).unwrap_or(&"?")),
        }
    }
}

/// Shorthand, so that adding one is cheap enough to actually do.
#[macro_export]
macro_rules! trace {
    ($kind:ident) => {
        $crate::trace::put($crate::trace::Event::$kind, 0, 0, 0)
    };
    ($kind:ident, $a:expr) => {
        $crate::trace::put($crate::trace::Event::$kind, $a as u64, 0, 0)
    };
    ($kind:ident, $a:expr, $b:expr) => {
        $crate::trace::put($crate::trace::Event::$kind, $a as u64, $b as u64, 0)
    };
    ($kind:ident, $a:expr, $b:expr, $c:expr) => {
        $crate::trace::put($crate::trace::Event::$kind, $a as u64, $b as u64, $c as u64)
    };
}
