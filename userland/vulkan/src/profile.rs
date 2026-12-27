//! One frame's cost on the card, command by command: where a game's
//! frame time goes, so the next fix is chosen by measurement.
//!
//! For a few frames around the `AT`th heavy present - one to a swapchain
//! at least `MIN_WIDTH` wide after at least `HEAVY` draws and dispatches
//! were recorded - every command buffer begun carries a timestamp
//! after each draw, dispatch, copy, clear, barrier and pass boundary
//! (cmd.rs `Profiled`), and one at its start. Each timestamp is the 3D
//! engine's report release with the time (nanoseconds), into a page of
//! host memory; after a dispatch the grids are waited for first, so a
//! grid's time is its own. That waiting, and the releases, make the
//! profiled frames a little slower than the rest - the order of the
//! costs is the finding, not the last microsecond.
//!
//! Some presents later the timestamps are read back. The frame with the
//! most marks is reported: each mark's cost is the time since the mark
//! before it, a command buffer's start marking the time between
//! submissions (the card idle, or work not marked). The log gets the
//! totals by kind, then the most expensive pipelines and operations.
//!
//! HDRPTest drew about 13 frames a second, 73 ms of card time each, with
//! everything large already in VRAM (2026-12-27): this says where.

use crate::{log, Lock};
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};

/// The profile's switch: one frame of a game's, once.
pub const ON: bool = true;

/// The heavy present the profiled frames end at, the frames recorded
/// before it, and the heavy presents after it when the timestamps are
/// read: by then every recorded frame is long done on the card. Counting
/// every present, the 300th was still HDRPTest's splash screen - three
/// draws - once its start took seconds, not minutes (2026-12-27).
const AT: u32 = 60;
const WINDOW: u32 = 4;
const REPORT_AFTER: u32 = 10;

/// The draws and dispatches a frame needs to count: more than any splash
/// or loading screen.
const HEAVY: u32 = 50;

/// The narrowest swapchain whose presents count: the test programs'
/// windows are smaller.
const MIN_WIDTH: u32 = 1280;

/// Timestamps at most, and each one's bytes: the release's payload word,
/// then the 64-bit time at +8.
const SLOTS: usize = 16384;
const SLOT_BYTES: u64 = 16;

/// What a mark follows.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum What {
    Begin,
    Draw,
    Dispatch,
    Copy,
    Clear,
    Barrier,
    PassBegin,
    PassEnd,
    Resolve,
}

impl What {
    fn name(self) -> &'static str {
        match self {
            What::Begin => "between command buffers",
            What::Draw => "draws",
            What::Dispatch => "dispatches",
            What::Copy => "copies and fills",
            What::Clear => "clears",
            What::Barrier => "barriers",
            What::PassBegin => "pass begins",
            What::PassEnd => "pass ends",
            What::Resolve => "resolves",
        }
    }
}

/// A mark: what it follows, numbers that say which (a draw's vertex and
/// fragment shader dumps; a dispatch's dump, where its buffers are - cmd.rs
/// `placement` - and its groups), and the present count when recorded.
#[derive(Clone, Copy)]
struct Label {
    what: What,
    a: u32,
    b: u32,
    c: u32,
    frame: u32,
}

/// Heavy presents so far, and the draws and dispatches recorded since
/// the last present.
static PRESENTS: AtomicU32 = AtomicU32::new(0);
static OPS: AtomicU32 = AtomicU32::new(0);
static DONE: AtomicBool = AtomicBool::new(false);

struct Inner {
    cpu: u64,
    gpu: u64,
    labels: Vec<Label>,
    failed: bool,
}

struct State {
    lock: Lock,
    inner: UnsafeCell<Inner>,
}

unsafe impl Sync for State {}

static STATE: State = State {
    lock: Lock::new(),
    inner: UnsafeCell::new(Inner { cpu: 0, gpu: 0, labels: Vec::new(), failed: false }),
};

/// Whether a command buffer begun now is profiled.
pub fn recording() -> bool {
    if !ON || DONE.load(Relaxed) {
        return false;
    }
    let p = PRESENTS.load(Relaxed);
    p + WINDOW >= AT && p <= AT
}

/// A draw or dispatch recorded, profiled or not: what makes a frame heavy.
pub fn counted() {
    if ON && !DONE.load(Relaxed) {
        OPS.fetch_add(1, Relaxed);
    }
}

/// A mark's slot: the card address its timestamp is released to, or
/// none (no memory, or every slot taken).
pub fn slot(what: What, a: u32, b: u32, c: u32) -> Option<u64> {
    let _held = STATE.lock.hold();
    let inner = unsafe { &mut *STATE.inner.get() };
    if inner.gpu == 0 {
        if inner.failed {
            return None;
        }
        let bytes = SLOTS as u64 * SLOT_BYTES;
        let Some((cpu, gpu)) = crate::device::card_memory(bytes) else {
            inner.failed = true;
            log!("vulkan: profile - no memory for its timestamps");
            return None;
        };
        if inner.labels.try_reserve(SLOTS).is_err() {
            inner.failed = true;
            log!("vulkan: profile - no memory for its labels");
            return None;
        }
        for k in 0..bytes / 8 {
            unsafe { core::ptr::write_volatile((cpu + k * 8) as *mut u64, 0) };
        }
        inner.cpu = cpu;
        inner.gpu = gpu;
        log!("vulkan: profile - recording the frames up to heavy present {AT}");
    }
    let k = inner.labels.len();
    if k >= SLOTS {
        return None;
    }
    inner.labels.push(Label { what, a, b, c, frame: PRESENTS.load(Relaxed) });
    Some(inner.gpu + k as u64 * SLOT_BYTES)
}

/// A present, to a swapchain `width` wide.
pub fn presented(width: u32) {
    if !ON || width < MIN_WIDTH || DONE.load(Relaxed) {
        return;
    }
    if OPS.swap(0, Relaxed) < HEAVY {
        return;
    }
    let p = PRESENTS.fetch_add(1, Relaxed) + 1;
    if p == AT + REPORT_AFTER {
        DONE.store(true, Relaxed);
        report();
    }
}

fn us(ns: u64) -> u64 {
    ns / 1000
}

fn report() {
    let _held = STATE.lock.hold();
    let inner = unsafe { &mut *STATE.inner.get() };
    if inner.gpu == 0 {
        log!("vulkan: profile - nothing was recorded");
        return;
    }
    // Every mark the card reached: (time, label index).
    let mut marks: Vec<(u64, usize)> = Vec::new();
    for k in 0..inner.labels.len() {
        let t = unsafe { core::ptr::read_volatile((inner.cpu + k as u64 * SLOT_BYTES + 8) as *const u64) };
        if t != 0 {
            marks.push((t, k));
        }
    }
    // The frame with the most marks reached.
    let mut frames: Vec<(u32, u32)> = Vec::new();
    for &(_, k) in &marks {
        let f = inner.labels[k].frame;
        match frames.iter_mut().find(|e| e.0 == f) {
            Some(e) => e.1 += 1,
            None => frames.push((f, 1)),
        }
    }
    let Some(&(frame, _)) = frames.iter().max_by_key(|e| e.1) else {
        log!("vulkan: profile - {} marks recorded, none reached by the card", inner.labels.len());
        return;
    };
    let mut ours: Vec<(u64, usize)> = marks.iter().copied().filter(|&(_, k)| inner.labels[k].frame == frame).collect();
    ours.sort_unstable();
    if ours.len() < 2 {
        log!("vulkan: profile - frame {frame} has {} mark(s), too few to say", ours.len());
        return;
    }
    let span = ours[ours.len() - 1].0 - ours[0].0;
    // Each mark's cost: the time since the one before it.
    let mut costs: Vec<(u64, usize)> = Vec::with_capacity(ours.len());
    for w in ours.windows(2) {
        costs.push((w[1].0 - w[0].0, w[1].1));
    }
    log!("vulkan: profile - frame {frame} (heavy presents counted): {} marks, {} us on the card from first to last",
         ours.len(), us(span));
    // By kind.
    let kinds = [What::Begin, What::Draw, What::Dispatch, What::Copy, What::Clear, What::Barrier,
                 What::PassBegin, What::PassEnd, What::Resolve];
    for what in kinds {
        let (mut ns, mut n) = (0u64, 0u32);
        for &(c, k) in &costs {
            if inner.labels[k].what == what {
                ns += c;
                n += 1;
            }
        }
        if n > 0 {
            log!("  {:>7} us {:>3}%  {:>4} x  {}", us(ns), ns * 100 / span.max(1), n, what.name());
        }
    }
    // By pipeline or operation.
    let mut keys: Vec<((What, u32, u32, u32), u64, u32)> = Vec::new();
    for &(c, k) in &costs {
        let l = inner.labels[k];
        let key = (l.what, l.a, l.b, l.c);
        match keys.iter_mut().find(|e| e.0 == key) {
            Some(e) => {
                e.1 += c;
                e.2 += 1;
            }
            None => keys.push((key, c, 1)),
        }
    }
    keys.sort_unstable_by(|x, y| y.1.cmp(&x.1));
    log!("vulkan: profile - the most expensive, by pipeline (shader dump numbers) or operation:");
    for &((what, a, b, c), ns, n) in keys.iter().take(30) {
        let which = describe(what, a, b, c);
        log!("  {:>7} us {:>3}%  {:>4} x  {which}", us(ns), ns * 100 / span.max(1), n);
    }
    // The single most expensive marks, in the frame's order.
    let mut single = costs.clone();
    single.sort_unstable_by(|x, y| y.0.cmp(&x.0));
    single.truncate(15);
    single.sort_unstable_by_key(|e| e.1);
    log!("vulkan: profile - the fifteen most expensive single commands, in order:");
    for &(ns, k) in &single {
        let l = inner.labels[k];
        let which = describe(l.what, l.a, l.b, l.c);
        log!("  mark {k}: {:>7} us  {which}", us(ns));
    }
}

fn describe(what: What, a: u32, b: u32, c: u32) -> alloc::string::String {
    match what {
        What::Draw => alloc::format!("draw p{}/{}", dump(a), dump(b)),
        What::Dispatch => alloc::format!("dispatch p{} ({c} groups; constant buffers {} system, {} VRAM; \
                                          buffers its sets name {} system, {} VRAM)",
                                         dump(a), b & 0xff, b >> 8 & 0xff, b >> 16 & 0xff, b >> 24),
        other => alloc::string::String::from(other.name()),
    }
}

fn dump(n: u32) -> alloc::string::String {
    if n == u32::MAX { alloc::string::String::from("-") } else { alloc::format!("{n}") }
}
