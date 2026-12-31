//! The kernel's own code, looked at again and again.
//!
//! On 2026-12-31 the laptop stopped with an invalid opcode in the middle of
//! `Rig::cursor`, at an instruction that is a plain conditional jump in the
//! kernel as it was built, after that same code had run every frame for nine
//! minutes. Twice before, the mixer had gone wrong at one multiplication.
//! Either the processor did something it should not have, or what was in
//! memory at that address was not what was put there - and nothing here
//! could say which, because nobody had kept what was put there.
//!
//! So a copy is kept of everything in the kernel that is never to change:
//! its code, its constants, and the tables that are filled in once when it
//! is loaded. A megabyte of it is compared with memory every second, by the
//! thread that already looks for cores that have stopped (`watch.rs`). A
//! byte that differs is said - where, what it was, what it is, which bits -
//! and put back, so that the machine goes on and says so again if it
//! happens again: where and how often is what will find who writes there.
//! And a fault in the kernel prints the bytes at the instruction beside the
//! bytes that were built there.
//!
//! The cost is one megabyte compared a second, a fifth of a millisecond on
//! one core, and the copy: about as much memory as the kernel is long.

use crate::lock::Mutex;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

/// A stretch of the kernel that does not change, and what it held when the
/// copy was made.
struct Part {
    at: u64,
    was: Vec<u8>,
}

struct Own {
    parts: Vec<Part>,
    /// Where the next look begins: which part, and how far into it.
    next: (usize, usize),
}

static OWN: Mutex<Option<Own>> = Mutex::new(None);

/// Where the loader put the kernel's file, how long it is, and how far the
/// kernel was moved from the addresses in it.
static FILE: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

/// The stretches again, for whoever must not wait for a lock: a fault. Pairs
/// of start and length, written once.
const MOST: usize = 8;
static WHERE: [AtomicU64; MOST * 2] = [const { AtomicU64::new(0) }; MOST * 2];

/// How many bytes are watched, how many looks found something, and how many
/// bytes were found changed in all.
static WATCHED: AtomicU64 = AtomicU64::new(0);
static TIMES: AtomicU64 = AtomicU64::new(0);
static BYTES: AtomicU64 = AtomicU64::new(0);

/// As much as one look compares.
const STEP: usize = 1 << 20;

/// A line of constants nothing reads, for the check to change: the kernel's
/// code itself is not a thing to try this on.
#[used]
static MARK: [u8; 64] = *b"the kernel's own code, watched: this line is here to be changed.";

fn u16_at(p: *const u8, at: usize) -> u64 {
    unsafe { (p.add(at) as *const u16).read_unaligned() as u64 }
}
fn u32_at(p: *const u8, at: usize) -> u64 {
    unsafe { (p.add(at) as *const u32).read_unaligned() as u64 }
}
fn u64_at(p: *const u8, at: usize) -> u64 {
    unsafe { (p.add(at) as *const u64).read_unaligned() }
}

/// Told once, when the machine starts: where the kernel's file is.
pub fn remember(addr: u64, len: u64, offset: u64) {
    FILE[0].store(addr, Ordering::Relaxed);
    FILE[1].store(len, Ordering::Relaxed);
    FILE[2].store(offset, Ordering::Relaxed);
    keep();
}

/// What of the kernel never changes, by its file's own headers: every part
/// loaded without leave to write, and the part made read-only once it has
/// been filled in.
fn stretches() -> Vec<(u64, u64)> {
    let (addr, len, offset) = (FILE[0].load(Ordering::Relaxed), FILE[1].load(Ordering::Relaxed), FILE[2].load(Ordering::Relaxed));
    let phys = crate::memory::phys_offset().as_u64();
    let mut out = Vec::new();
    if addr == 0 || len < 64 || phys == 0 {
        return out;
    }
    let file = (phys + addr) as *const u8;
    if u32_at(file, 0) != 0x464c_457f {
        return out;
    }
    let (headers, size, count) = (u64_at(file, 0x20), u16_at(file, 0x36), u16_at(file, 0x38));
    if size < 56 || headers.saturating_add(size * count) > len {
        return out;
    }
    const LOAD: u64 = 1;
    const RELRO: u64 = 0x6474_e552;
    const WRITE: u64 = 2;
    for i in 0..count {
        let h = unsafe { file.add((headers + i * size) as usize) };
        let (kind, flags) = (u32_at(h, 0), u32_at(h, 4));
        let (vaddr, in_file, in_memory) = (u64_at(h, 0x10), u64_at(h, 0x20), u64_at(h, 0x28));
        let bytes = match kind {
            LOAD if flags & WRITE == 0 => in_file.min(in_memory),
            RELRO => in_memory,
            _ => 0,
        };
        if bytes != 0 && out.len() < MOST {
            out.push((offset.wrapping_add(vaddr), bytes));
        }
    }
    out
}

/// Makes the copy, if there is none and there is memory for one.
fn keep() -> bool {
    let mut own = OWN.lock();
    if own.is_some() {
        return true;
    }
    let found = stretches();
    if found.is_empty() {
        return false;
    }
    let mut parts = Vec::new();
    for &(at, bytes) in &found {
        // As long as the kernel's code is: a few megabytes.
        let Some(mut was) = crate::heap::filled(bytes as usize, 0u8) else { return false };
        unsafe { core::ptr::copy_nonoverlapping(at as *const u8, was.as_mut_ptr(), bytes as usize) };
        parts.push(Part { at, was });
    }
    for (i, &(at, bytes)) in found.iter().enumerate() {
        WHERE[i * 2 + 1].store(bytes, Ordering::Relaxed);
        WHERE[i * 2].store(at, Ordering::Release);
    }
    WATCHED.store(found.iter().map(|f| f.1).sum(), Ordering::Relaxed);
    *own = Some(Own { parts, next: (0, 0) });
    true
}

/// Whether an address is in what is watched.
pub fn holds(at: u64) -> bool {
    (0..MOST).any(|i| {
        let start = WHERE[i * 2].load(Ordering::Acquire);
        start != 0 && at >= start && at - start < WHERE[i * 2 + 1].load(Ordering::Relaxed)
    })
}

/// Writes a byte of the kernel where it is really kept. Its own address is
/// read-only, as it should be; the same memory is reached by its number.
fn put(at: u64, byte: u8) -> bool {
    let Some(frame) = crate::memory::phys_of(x86_64::VirtAddr::new(at)) else { return false };
    let phys = crate::memory::phys_offset().as_u64();
    if phys == 0 {
        return false;
    }
    unsafe { core::ptr::write_volatile((phys + frame) as *mut u8, byte) };
    true
}

/// Compares `most` bytes from where the last look stopped, or everything.
/// How many bytes were not what they were; each is said and put back.
fn compare(own: &mut Own, most: usize, asked_for: bool) -> usize {
    let mut left = most;
    let mut changed = 0usize;
    let mut said = 0;
    while left != 0 && !own.parts.is_empty() {
        let (p, from) = own.next;
        let part = &own.parts[p];
        let n = (part.was.len() - from).min(left);
        let now = unsafe { core::slice::from_raw_parts((part.at + from as u64) as *const u8, n) };
        if now != &part.was[from..from + n] {
            for i in 0..n {
                let (was, is) = (part.was[from + i], unsafe { core::ptr::read_volatile(now.as_ptr().add(i)) });
                if was == is {
                    continue;
                }
                changed += 1;
                let at = part.at + (from + i) as u64;
                let back = put(at, was);
                if said < 8 {
                    said += 1;
                    let frame = crate::memory::phys_of(x86_64::VirtAddr::new(at)).unwrap_or(0);
                    crate::serial_println!(
                        "  own: the kernel is not what it was at {:#x} (the kernel's {:#x}, memory {:#x}): {:#04x} was there and {:#04x} is, bits {:#04x}{}{}",
                        at, at.wrapping_sub(FILE[2].load(Ordering::Relaxed)), frame, was, is, was ^ is,
                        if back { "; put back" } else { "; could not be put back" },
                        if asked_for { " (asked for, by a check)" } else { "" });
                }
            }
        }
        left -= n;
        own.next = if from + n == part.was.len() { ((p + 1) % own.parts.len(), 0) } else { (p, from + n) };
        if own.next == (0, 0) && most == usize::MAX {
            break;
        }
    }
    if changed != 0 && !asked_for {
        TIMES.fetch_add(1, Ordering::Relaxed);
        BYTES.fetch_add(changed as u64, Ordering::Relaxed);
        crate::serial_println!("  own: {} byte(s) of the kernel had been changed, seen on core {}; nothing of its own does that",
            changed, crate::percpu::core_index());
    }
    changed
}

/// Once a second, from the watcher.
pub fn look() {
    if !keep() {
        return;
    }
    if let Some(own) = OWN.lock().as_mut() {
        compare(own, STEP, false);
    }
}

/// Everything, now. How many bytes were changed, or None with no copy.
pub fn look_at_all() -> Option<usize> {
    if !keep() {
        return None;
    }
    let mut held = OWN.lock();
    let own = held.as_mut()?;
    own.next = (0, 0);
    Some(compare(own, usize::MAX, false))
}

/// (Bytes watched, looks that found something, bytes found changed.)
pub fn state() -> (u64, u64, u64) {
    (WATCHED.load(Ordering::Relaxed), TIMES.load(Ordering::Relaxed), BYTES.load(Ordering::Relaxed))
}

/// For a fault in the kernel: the sixteen bytes at an instruction as they
/// are in memory, and as they were built if nobody holds the copy just now.
/// None for an address that is not the kernel's code.
pub fn instruction(rip: u64) -> Option<([u8; 16], Option<[u8; 16]>)> {
    if !holds(rip) || !holds(rip + 15) {
        return None;
    }
    let mut now = [0u8; 16];
    for (i, b) in now.iter_mut().enumerate() {
        *b = unsafe { core::ptr::read_volatile((rip + i as u64) as *const u8) };
    }
    let built = OWN.try_lock().and_then(|held| {
        let part = held.as_ref()?.parts.iter().find(|p| rip >= p.at && rip + 16 <= p.at + p.was.len() as u64)?;
        let from = (rip - part.at) as usize;
        let mut b = [0u8; 16];
        b.copy_from_slice(&part.was[from..from + 16]);
        Some(b)
    });
    Some((now, built))
}

/// How many times a thread's saved registers were not what they were.
static FRAMES: AtomicU64 = AtomicU64::new(0);

pub fn frames() -> u64 {
    FRAMES.load(Ordering::Relaxed)
}

/// A thread of the kernel's own was taken off its core by the timer and is
/// back: `kept` is what the processor and the stub put on its stack then,
/// `at` is where, and what is there now is not the same. Nothing changes a
/// kernel thread's saved registers while it waits - a program's may be
/// rewritten (`SetThreadContext`), which is why only the kernel's are looked
/// at. Said word by word, and put back.
///
/// The laptop stopped twice on 2026-12-31 in the desktop's thread: once
/// resuming a byte before the instruction it had been stopped at, once with
/// flags the instruction before could not have left.
#[cold]
#[inline(never)]
pub fn frame_changed(at: u64, kept: &[u64; 21], now: &[u64; 21]) {
    const NAMES: [&str; 21] = ["r15", "r14", "r13", "r12", "r11", "r10", "r9", "r8", "rbp", "rdi", "rsi", "rdx", "rcx",
        "rbx", "rax", "error", "rip", "cs", "rflags", "rsp", "ss"];
    FRAMES.fetch_add(1, Ordering::Relaxed);
    crate::serial_println!("  own: a kernel thread's saved registers were changed while it waited: thread {} on core {}, saved at {:#x}",
        crate::thread::current_slot(), crate::percpu::core_index(), at);
    for i in 0..21 {
        if kept[i] != now[i] {
            crate::serial_println!("  own:   {:<6} was {:#018x} and is {:#018x} (bits {:#x}); put back", NAMES[i], kept[i], now[i], kept[i] ^ now[i]);
            unsafe { core::ptr::write_volatile((at + i as u64 * 8) as *mut u64, kept[i]) };
        }
    }
}

/// The same, found where nothing may be said: counted, for `own` to show.
pub fn frame_changed_unsaid() {
    FRAMES.fetch_add(1, Ordering::Relaxed);
    UNSAID.fetch_add(1, Ordering::Relaxed);
}
static UNSAID: AtomicU64 = AtomicU64::new(0);

pub fn unsaid() -> u64 {
    UNSAID.load(Ordering::Relaxed)
}

/// Changes one bit of a line nothing reads and sees that it is found and put
/// back: the looking is looked at.
pub fn check() -> Result<(), &'static str> {
    if !keep() {
        return Err("no copy of the kernel could be made");
    }
    let at = core::hint::black_box(MARK.as_ptr()) as u64 + 7;
    if !holds(at) {
        return Err("a constant of the kernel's is not in what is watched");
    }
    let was = unsafe { core::ptr::read_volatile(at as *const u8) };
    if !put(at, was ^ 0x20) {
        return Err("the kernel's memory could not be reached by its number");
    }
    if unsafe { core::ptr::read_volatile(at as *const u8) } != was ^ 0x20 {
        return Err("a byte written by its number did not show at its address");
    }
    let found = {
        let mut held = OWN.lock();
        let Some(own) = held.as_mut() else { return Err("the copy went away") };
        own.next = (0, 0);
        compare(own, usize::MAX, true)
    };
    if found != 1 {
        return Err("a changed bit was not found, or more than it was");
    }
    if unsafe { core::ptr::read_volatile(at as *const u8) } != was {
        return Err("the changed bit was not put back");
    }
    Ok(())
}

/// For `own trip`: one bit changed and left for the watcher to find.
pub fn trip() -> bool {
    let at = core::hint::black_box(MARK.as_ptr()) as u64 + 9;
    holds(at) && put(at, unsafe { core::ptr::read_volatile(at as *const u8) } ^ 0x04)
}
