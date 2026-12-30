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
//! So: a fixed ring of plain records, written without locks or
//! formatting, costing a timestamp and four stores. Nothing here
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

/// A power of two, so the wrap is a mask rather than a division. Large
/// enough to hold the whole of a program's life - the C runtime binary
/// makes a few dozen calls and takes a few dozen switches, so 1024
/// covers it several times over.
const SIZE: usize = 1024;
const MASK: usize = SIZE - 1;

static RING: [Record; SIZE] = [Record::EMPTY; SIZE];
static NEXT: AtomicUsize = AtomicUsize::new(0);
static ON: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(true);

/// Records one event.
///
/// Safe to call from an interrupt handler, from inside a lock, and from
/// the scheduler, which is the whole point: `fetch_add` to claim a slot,
/// five relaxed stores, no lock and no allocation. Two writers can
/// interleave their stores into different slots and neither waits.
///
/// A reader can catch a slot half-written. That is accepted rather than
/// guarded, because guarding it means a lock, and a lock here means this
/// cannot be called from the places worth calling it from.
#[inline]
pub fn put(kind: Event, a: u64, b: u64, c: u64) {
    if !ON.load(Ordering::Relaxed) {
        return;
    }
    let i = NEXT.fetch_add(1, Ordering::Relaxed) & MASK;
    let r = &RING[i];
    r.when.store(crate::time::cycles(), Ordering::Relaxed);
    r.a.store(a, Ordering::Relaxed);
    r.b.store(b, Ordering::Relaxed);
    r.c.store(c, Ordering::Relaxed);
    // Last, so a reader that sees a kind has probably seen the rest.
    r.kind.store(kind as u64, Ordering::Relaxed);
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
    NEXT.load(Ordering::Relaxed)
}

/// The events there are, newest first, for as long as `more` says yes.
/// Reads while others write, so one may be half of two.
pub fn back(mut more: impl FnMut(Event, u64) -> bool) {
    let at = NEXT.load(Ordering::Relaxed);
    for k in 1..=at.min(SIZE) {
        let r = &RING[(at - k) & MASK];
        if let Some(kind) = Event::from(r.kind.load(Ordering::Relaxed)) {
            if !more(kind, r.a.load(Ordering::Relaxed)) {
                return;
            }
        }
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
    let at = NEXT.load(Ordering::Relaxed);
    let have = at.min(SIZE);
    let show = n.min(have);
    crate::serial_println!("  ---- trace ---- ({} events, showing {})", at, show);
    let mut last = 0u64;
    for k in 0..show {
        let i = (at - show + k) & MASK;
        let r = &RING[i];
        let kind = r.kind.load(Ordering::Relaxed);
        if kind == 0 {
            continue;
        }
        let when = r.when.load(Ordering::Relaxed);
        let (a, b, c) = (
            r.a.load(Ordering::Relaxed),
            r.b.load(Ordering::Relaxed),
            r.c.load(Ordering::Relaxed),
        );
        let gap = if last == 0 || when < last { 0 } else { when - last };
        last = when;
        match kind {
            x if x == Event::Switch as u64 => crate::serial_println!(
                "    +{:<10} switch   t{} -> t{}   (switch {})", gap, a, b, c),
            x if x == Event::CallIn as u64 => crate::serial_println!(
                "    +{:<10} call in  {} from {:#x}   t{}", gap, a, b, c),
            x if x == Event::CallOut as u64 => crate::serial_println!(
                "    +{:<10} call out {} to {:#x}   = {:#x}", gap, a, b, c),
            x if x == Event::Enter as u64 => crate::serial_println!(
                "    +{:<10} ring 3   entry {:#x} stack {:#x}   process {}", gap, a, b, c),
            x if x == Event::Leave as u64 => crate::serial_println!(
                "    +{:<10} left     status {:#x}   process {}", gap, a, b),
            x if x == Event::Tables as u64 => crate::serial_println!(
                "    +{:<10} tables   {:#x}   process {}", gap, a, b),
            x if x == Event::Fault as u64 => crate::serial_println!(
                "    +{:<10} FAULT    at {:#x} rip {:#x} ring {}", gap, a, b, c),
            x if x == Event::Block as u64 => crate::serial_println!(
                "    +{:<10} gs       {:#x} -> {}   t{}", gap, a,
                if b == 0 { "active" } else { "kernel" }, c),
            x if x == Event::Mark as u64 => crate::serial_println!(
                "    +{:<10} mark     {:#x} {:#x} {:#x}", gap, a, b, c),
            x if x == Event::Deed as u64 => crate::serial_println!(
                "    +{:<10} deed     {}", gap, ["a disk", "the network", "a command"].get(a as usize).unwrap_or(&"?")),
            _ => {}
        }
    }
    thaw();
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
