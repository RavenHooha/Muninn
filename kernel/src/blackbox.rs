//! What the machine said, on the stick before anything goes wrong.
//!
//! `BOOT.LOG` is written when somebody asks for it, whole, through the
//! volume table; and a machine that stops while it is in the middle of a
//! file cannot ask. On 2026-12-29 the kernel panicked reading one, and the
//! only record was a photograph of the screen. So this does not wait for the
//! end. Every line of the log also goes into a ring here, and about once a
//! second, if there is anything new, a thread writes it to one file whose
//! blocks were found at boot - by their numbers, with no lock but the
//! stick's. Whatever stops the machine after that, a power cut among it, at
//! most the last second is missing.
//!
//! A machine that stops and still can (`ending.rs`) writes that second, and
//! why.
//!
//! ## The file
//!
//! `LASTWORD.TXT`, a megabyte, text all the way so that Windows can read it:
//!
//! ```text
//!   4 KiB    who: the build, a number of this boot's own, how it stands
//!   60 KiB   how it ended, if it could say
//!   the rest the log, in pieces of 4 KiB, round and round, each numbered
//! ```
//!
//! The next boot reads it, says how the last one ended if that was not by
//! `poweroff`, and keeps it at the end of `STOPS.LOG`.
//!
//! Only ever on a stick. Before each write the first block is read, and if
//! it is not this boot's own nothing is written: the stick may have been
//! taken out and another put in.

use crate::fat::Blocks;
use crate::lock::Mutex;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::fmt::Write;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

pub const NAME: &str = "LASTWORD.TXT";
const STOPS: &str = "STOPS.LOG";
const SIZE: usize = 1 << 20;
const PIECE: usize = 4096;
/// The first piece that is the log's.
const TEXT: usize = 16;
const PIECES: usize = SIZE / PIECE - TEXT;
/// `[[00000123 4078]]` and the end of the line.
const HEAD: usize = 18;
const ROOM: usize = PIECE - HEAD;
const CAUSE: usize = (TEXT - 1) * PIECE;
/// How much of a stopped boot goes into STOPS.LOG besides how it ended.
const KEEP: usize = 24 << 10;

// ---- the ring in memory ------------------------------------------------

const RING: usize = 256 << 10;
struct Bytes(UnsafeCell<[u8; RING]>);
unsafe impl Sync for Bytes {}
static SAID: Bytes = Bytes(UnsafeCell::new([0; RING]));
/// Bytes said since the machine started.
static UPTO: AtomicU64 = AtomicU64::new(0);

/// Adds to it. From anywhere, a handler or a dying core included: a place is
/// claimed and then filled, and nobody waits.
pub fn say(text: &str) {
    let mut at = UPTO.fetch_add(text.len() as u64, Ordering::AcqRel);
    let to = SAID.0.get() as *mut u8;
    for b in text.bytes() {
        unsafe { to.add(at as usize % RING).write_volatile(b) };
        at += 1;
    }
}

/// What `write!` can be pointed at, for somebody who has no string.
pub struct Said;
impl Write for Said {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        say(s);
        Ok(())
    }
}

pub fn upto() -> u64 {
    UPTO.load(Ordering::Acquire)
}

/// What was said from `from` on.
pub fn said(from: u64, into: &mut [u8]) {
    let at = SAID.0.get() as *const u8;
    for (i, b) in into.iter_mut().enumerate() {
        *b = unsafe { at.add((from as usize + i) % RING).read_volatile() };
    }
}

// ---- the file's blocks --------------------------------------------------

/// Where the file is. Copied out and not held, so that a core that stops
/// everybody else can still read it.
#[derive(Clone, Copy)]
pub struct Spot {
    pub stick: usize,
    pub block: usize,
    /// Runs of blocks: the first, and how many.
    pub runs: [(u64, u64); 8],
    id: u64,
}

impl Spot {
    /// The block that piece `n` begins at, if `count` pieces from there lie
    /// in a row.
    fn at(&self, n: usize, count: usize) -> Option<u64> {
        let per = (PIECE / self.block) as u64;
        let mut skip = n as u64 * per;
        for (first, blocks) in self.runs {
            if skip < blocks {
                return (skip + count as u64 * per <= blocks).then_some(first + skip);
            }
            skip -= blocks;
        }
        None
    }
}

static SPOT: Mutex<Option<Spot>> = Mutex::new(None);
/// How much of the log is on the stick.
static WRITTEN: AtomicU64 = AtomicU64::new(0);
static WRITES: AtomicU64 = AtomicU64::new(0);
static LONGEST: AtomicU64 = AtomicU64::new(0);
/// Told to stop: a clean end, or a stick that is not the one it was.
static SHUT: AtomicBool = AtomicBool::new(false);

/// The raw stick, however it is had: a block's lock at a time while all is
/// well, or a guard that is already held when it is not.
pub trait Stick {
    fn read(&mut self, stick: usize, lba: u64, into: &mut [u8]) -> bool;
    fn write(&mut self, stick: usize, lba: u64, from: &[u8]) -> bool;
    fn flush(&mut self, stick: usize) -> bool;
}

/// What the first 64 bytes say while this boot owns it.
fn claim(id: u64) -> [u8; 64] {
    let mut out = [b' '; 64];
    let mut line = Line { to: &mut out, n: 0 };
    let _ = write!(line, "MUNINN BLACK BOX 1\nboot {:016x}\n", id);
    out[63] = b'\n';
    out
}

/// Text into a slice, as much as fits.
pub struct Line<'a> {
    pub to: &'a mut [u8],
    pub n: usize,
}
impl Write for Line<'_> {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        let k = s.len().min(self.to.len() - self.n);
        self.to[self.n..self.n + k].copy_from_slice(&s.as_bytes()[..k]);
        self.n += k;
        Ok(())
    }
}

fn header(id: u64, how: &str, into: &mut [u8]) {
    into.fill(b'\n');
    into[..64].copy_from_slice(&claim(id));
    let mut rest = Line { to: &mut into[64..], n: 0 };
    let _ = write!(rest, "build {}\nstate {}\n\n\
        How it ended, if it could say, begins 4,096 bytes from here, and what it said\n\
        before that at 65,536, in numbered pieces: the highest number is the last.\n", env!("MUNINN_BUILD"), how);
}

/// Whether what is there is still this boot's.
fn ours(stick: &mut impl Stick, spot: &Spot, buffer: &mut [u8]) -> bool {
    spot.at(0, 1).is_some_and(|lba| stick.read(spot.stick, lba, &mut buffer[..PIECE])) && buffer[..64] == claim(spot.id)
}

/// Writes whatever of the log is not there yet, through `buffer`, which
/// holds a whole number of pieces. How much of it is there now.
fn catch_up(stick: &mut impl Stick, spot: &Spot, buffer: &mut [u8]) -> Option<u64> {
    let upto = upto();
    let mut from = WRITTEN.load(Ordering::Acquire);
    if upto == from {
        return Some(upto);
    }
    // What has been written over in memory meanwhile is lost, and said so.
    if upto - from > (RING - 8 * PIECE) as u64 {
        from = upto - (RING - 8 * PIECE) as u64;
    }
    let most = buffer.len() / PIECE;
    let mut piece = from / ROOM as u64;
    let last = (upto - 1) / ROOM as u64;
    while piece <= last {
        // As many as follow each other in the file and fit.
        let place = piece as usize % PIECES;
        let mut n = ((last - piece + 1) as usize).min(most).min(PIECES - place);
        let lba = loop {
            match spot.at(TEXT + place, n) {
                Some(lba) => break lba,
                None if n > 1 => n = 1,
                None => return None,
            }
        };
        for (i, out) in buffer[..n * PIECE].chunks_exact_mut(PIECE).enumerate() {
            let number = piece + i as u64;
            let begins = number * ROOM as u64;
            let len = (upto - begins).min(ROOM as u64) as usize;
            out.fill(b'\n');
            let _ = write!(Line { to: &mut out[..HEAD], n: 0 }, "[[{:08} {:04}]]\n", number % 100_000_000, len);
            said(begins, &mut out[HEAD..HEAD + len]);
        }
        if !stick.write(spot.stick, lba, &buffer[..n * PIECE]) {
            return None;
        }
        piece += n as u64;
    }
    Some(upto)
}

/// For a machine that is stopping, with the stick in its hands and nobody
/// else running: the rest of the log, and `cause`. No heap, no lock.
pub fn finish(stick: &mut impl Stick, cause: &str) -> Result<(), &'static str> {
    static mut BUFFER: [u8; 2 * PIECE] = [0; 2 * PIECE];
    let buffer = unsafe { &mut *(&raw mut BUFFER) };
    let spot = SPOT.try_lock().and_then(|s| *s).ok_or("there is no box on a stick")?;
    if SHUT.load(Ordering::Acquire) {
        return Err("the box was closed already");
    }
    if !ours(stick, &spot, buffer) {
        return Err("the stick is not the one the box is on");
    }
    // Why first: it is what there is least of.
    for (n, part) in cause.as_bytes().chunks(PIECE).take(TEXT - 1).enumerate() {
        buffer[..PIECE].fill(b'\n');
        buffer[..part.len()].copy_from_slice(part);
        if !spot.at(1 + n, 1).is_some_and(|lba| stick.write(spot.stick, lba, &buffer[..PIECE])) {
            return Err("the stick did not take it");
        }
    }
    header(spot.id, "ended", &mut buffer[..PIECE]);
    if !spot.at(0, 1).is_some_and(|lba| stick.write(spot.stick, lba, &buffer[..PIECE])) {
        return Err("the stick did not take it");
    }
    let all = catch_up(stick, &spot, buffer).is_some();
    stick.flush(spot.stick);
    if all { Ok(()) } else { Err("why it ended is there, and not the last of the log") }
}

// ---- while all is well ----------------------------------------------------

/// The stick's lock taken for each command and let go after it.
struct Gently;
impl Stick for Gently {
    fn read(&mut self, stick: usize, lba: u64, into: &mut [u8]) -> bool {
        crate::vfs::stick_blocks(stick, |b| b.read_many(lba, into)).unwrap_or(false)
    }
    fn write(&mut self, stick: usize, lba: u64, from: &[u8]) -> bool {
        crate::vfs::stick_blocks(stick, |b| b.write_many(lba, from)).unwrap_or(false)
    }
    fn flush(&mut self, stick: usize) -> bool {
        crate::vfs::stick_blocks(stick, |b| b.flush()).unwrap_or(false)
    }
}

/// Finds or makes the file, says how the last boot ended, and begins this
/// one's. Once there is a stick; without one there is no box.
pub fn open() {
    if SPOT.lock().is_some() {
        return;
    }
    let Some((stick, block, runs)) = crate::vfs::fixed_file(NAME, SIZE) else {
        crate::log_println!("  black box: none, there is no stick with room for it");
        return;
    };
    let mut id = crate::time::cycles();
    let mut r = [0u8; 8];
    if crate::random::fill(&mut r) {
        id ^= u64::from_le_bytes(r);
    }
    let mut spot = Spot { stick, block, runs: [(0, 0); 8], id };
    let few = runs.len() <= spot.runs.len();
    for (to, from) in spot.runs.iter_mut().zip(&runs) {
        *to = *from;
    }
    let Some(mut all) = crate::heap::zeroed(SIZE) else { return };
    let mut stick = Gently;
    let whole = few && (0..SIZE / PIECE).all(|n| {
        spot.at(n, 1).is_some_and(|lba| stick.read(spot.stick, lba, &mut all[n * PIECE..(n + 1) * PIECE]))
    });
    if !whole {
        crate::log_println!("  black box: none, the file is in {} pieces or cannot be read", runs.len());
        return;
    }
    read_last(&all);
    // This boot's: who it is, and nothing about how it ended.
    all.fill(b'\n');
    header(id, "running", &mut all[..PIECE]);
    let head = (0..TEXT).all(|n| spot.at(n, 1).is_some_and(|lba| stick.write(spot.stick, lba, &all[n * PIECE..(n + 1) * PIECE])));
    // And no piece of another's log under a number of its own.
    let rest = (TEXT..SIZE / PIECE).step_by(8).all(|n| match spot.at(n, 8) {
        Some(lba) => stick.write(spot.stick, lba, &all[n * PIECE..(n + 8) * PIECE]),
        None => (n..n + 8).all(|n| spot.at(n, 1).is_some_and(|lba| stick.write(spot.stick, lba, &all[n * PIECE..(n + 1) * PIECE]))),
    });
    if !head || !rest || !stick.flush(spot.stick) {
        crate::log_println!("  black box: none, the stick did not take it");
        return;
    }
    *SPOT.lock() = Some(spot);
    crate::log_println!("  black box: {} on the stick, in {} run(s) of blocks", NAME, runs.len());
}

/// What a pass goes through: eight pieces.
pub const BUFFER: usize = 8 * PIECE;

/// One pass. Whether everything said by its beginning is on the stick.
pub fn write_now(buffer: &mut [u8]) -> bool {
    static ALONE: Mutex<()> = Mutex::new(());
    let _alone = crate::thread::hold(&ALONE);
    if SHUT.load(Ordering::Acquire) {
        return false;
    }
    if upto() == WRITTEN.load(Ordering::Acquire) {
        return true;
    }
    let Some(spot) = *SPOT.lock() else { return false };
    let began = crate::time::cycles();
    let mut stick = Gently;
    if !ours(&mut stick, &spot, buffer) {
        SHUT.store(true, Ordering::Release);
        crate::log_println!("  black box: shut, the stick is gone or is another");
        return false;
    }
    let Some(done) = catch_up(&mut stick, &spot, buffer) else { return false };
    stick.flush(spot.stick);
    WRITTEN.fetch_max(done, Ordering::AcqRel);
    WRITES.fetch_add(1, Ordering::Relaxed);
    LONGEST.fetch_max(crate::time::cycles().saturating_sub(began), Ordering::Relaxed);
    true
}

/// The machine is being turned off on purpose.
pub fn close() {
    let Some(mut buffer) = crate::heap::zeroed(BUFFER) else { return };
    if !write_now(&mut buffer) {
        return;
    }
    SHUT.store(true, Ordering::Release);
    let Some(spot) = *SPOT.lock() else { return };
    header(spot.id, "turned off", &mut buffer[..PIECE]);
    let mut stick = Gently;
    if let Some(lba) = spot.at(0, 1) {
        stick.write(spot.stick, lba, &buffer[..PIECE]);
        stick.flush(spot.stick);
    }
}

/// For `crash` and the checks: everything said so far, on the stick.
pub fn now() -> bool {
    crate::heap::zeroed(BUFFER).is_some_and(|mut b| write_now(&mut b))
}

/// Whether there is one; writes made; the longest one took, in cycles.
pub fn state() -> (bool, u64, u64, u64) {
    (SPOT.lock().is_some() && !SHUT.load(Ordering::Relaxed), WRITES.load(Ordering::Relaxed),
     LONGEST.load(Ordering::Relaxed), WRITTEN.load(Ordering::Relaxed))
}

// ---- the boot before ---------------------------------------------------------

/// What is in a box, as far as it can be told.
pub struct Found<'a> {
    pub state: &'a str,
    pub build: &'a str,
    pub cause: &'a str,
    /// The end of what it said, in order.
    pub log: alloc::string::String,
}

/// Reads a whole file. None if it is not a box, or an empty one.
pub fn read(all: &[u8]) -> Option<Found<'_>> {
    let head = core::str::from_utf8(all.get(..PIECE)?).ok()?;
    if !head.starts_with("MUNINN BLACK BOX 1\n") {
        return None;
    }
    let field = |name: &str| head.lines().find_map(|l| l.strip_prefix(name)).unwrap_or("").trim();
    let cause = core::str::from_utf8(all.get(PIECE..PIECE + CAUSE)?).unwrap_or("").trim();
    // Every piece says its number and its length.
    let mut pieces: Vec<(u32, &[u8])> = all.get(TEXT * PIECE..)?.chunks_exact(PIECE).filter_map(|p| {
        let h = core::str::from_utf8(&p[..HEAD]).ok()?;
        let (n, len) = h.strip_prefix("[[")?.strip_suffix("]]\n")?.split_once(' ')?;
        let len: usize = len.parse().ok()?;
        Some((n.parse().ok()?, p.get(HEAD..HEAD + len)?))
    }).collect();
    pieces.sort_unstable_by_key(|p| p.0);
    // The last of them that follow each other: older ones may be a lap back.
    let from = (1..pieces.len()).rev().find(|&i| pieces[i].0 != pieces[i - 1].0 + 1).unwrap_or(0);
    let mut log = Vec::new();
    for (_, p) in &pieces[from..] {
        log.extend_from_slice(p);
    }
    Some(Found { state: field("state "), build: field("build "), cause, log: alloc::string::String::from_utf8_lossy(&log).into() })
}

/// How the boot before this one ended, to the log and, if it was not turned
/// off, to STOPS.LOG.
fn read_last(all: &[u8]) {
    let Some(last) = read(all) else { return };
    if last.state == "turned off" {
        crate::log_println!("  black box: the boot before this one was turned off as it should be");
        return;
    }
    crate::serial_println!("  black box: the last boot ({}) {}", last.build, match last.state {
        "ended" => "stopped, and says why:",
        _ => "stopped without a word. The last it said:",
    });
    let tail = |s: &str, most: usize| -> alloc::string::String {
        let mut from = s.len().saturating_sub(most);
        while !s.is_char_boundary(from) {
            from += 1;
        }
        s[from..].into()
    };
    let told = if last.cause.is_empty() { tail(&last.log, 1500) } else { last.cause.chars().take(1500).collect() };
    for l in told.lines() {
        crate::serial_println!("  | {}", l);
    }
    let whole = alloc::format!("==== a boot of {} that was not turned off ({}), found {} ====\n{}\n\n---- the last it said ----\n{}\n\n",
        last.build, last.state, crate::clock::stamp(), last.cause, tail(&last.log, KEEP));
    if crate::vfs::append(STOPS, whole.as_bytes()).is_none() && crate::vfs::write(STOPS, whole.as_bytes()).is_none() {
        crate::log_println!("  black box: {} could not be written", STOPS);
    }
}

/// So that nobody but the box writes to it, moves it or takes it away.
pub fn is_it(path: &str) -> bool {
    let open = SPOT.lock().is_some();
    let leaf = path.rsplit(['\\', '/']).next().unwrap_or(path);
    open && leaf.eq_ignore_ascii_case(NAME)
}
