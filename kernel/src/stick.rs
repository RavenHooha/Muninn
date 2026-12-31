//! A USB stick, with what was read from it and is to be written to it in
//! memory.
//!
//! Every block used to go to the stick by itself, and every call that
//! changed a file waited for all of them and for the stick to say that they
//! were on the medium. Making a directory is six blocks in four places. On
//! 2026-12-30 a browser starting on the laptop kept fourteen threads waiting
//! for that, half a second a call and up to two, for a minute and a half.
//!
//! Now a write is done when it is in memory (`pages.rs`). A thread
//! writes what is owed once a second, in rows, in the order it lies
//! on the stick; a program that asks for its file to be safe
//! (`FlushFileBuffers`) waits until it is, and so do a saved log and the
//! machine being turned off. A stick pulled out, or the power, takes the last
//! second with it, as on every system that does this.
//!
//! What says where files are goes there with everything that belongs with it,
//! by way of a file that has it first (`journal.rs`), and never from the
//! middle of an operation. That file is on the first stick only, as the black
//! box is: nobody's own stick gets one for having been put in. On those, what
//! says where files are is written when it is said, as it always was.
//!
//! Two locks. The pages', for as long as it takes to copy some bytes: what
//! is missing is read with nothing held, the pages it belongs in marked so
//! that they are still there after. And the writer's, so that nobody waits
//! for the pages while the stick is busy with a write. Whoever wants the
//! table of volumes too has that first, and nobody waits for that table with
//! the writer's.
//!
//! One thread writes. A program that wants its file safe used to do the
//! writing itself, in its system call: seconds with interrupts off on its
//! core, everything else on that core standing, and fourteen of them one
//! behind the other each doing it again. Now it asks, and sleeps until a
//! write that began after it asked is over - which is one write for all who
//! asked meanwhile. And nobody writes to the stick with the volumes held any
//! more: an operation that left a lot owed waits for the writer after it has
//! let go of them (`catch_up`), and the others go on.

use crate::fat::Blocks;
use crate::lock::Mutex;
use crate::journal::{self, Failed, Found, Place};
use crate::pages::{Dev, Look, Pages, PAGE, SECTOR};
use crate::thread::hold;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};

const STICKS: usize = 4;
/// What it keeps of each that the stick has too, and what may be owed
/// before whoever writes more does the writing.
const KEPT: usize = 96 << 20;
const OWED: usize = 32 << 20;
/// What may be owed in the middle of one operation, which cannot wait for
/// the writer: it has the volumes.
const OWED_WITHIN: usize = 4 * OWED;
/// One command's worth: a few milliseconds, and then the mouse has its turn.
const PIECE: usize = 64 << 10;

struct Stick {
    pages: Mutex<Pages>,
    writer: Mutex<()>,
    /// Where its journal is, and this boot's number in it.
    journal: Mutex<Option<(Place, u64)>>,
    /// How many pages went through it, in how many goes, and how many times
    /// it had to do without.
    said: AtomicU64,
    goes: AtomicU64,
    without: AtomicU64,
    writes: AtomicU64,
    bytes: AtomicU64,
    /// How large its blocks are; zero before anybody asked, and once it is
    /// gone. Kept here because asking the stick's own record takes the lock
    /// that a write holds for as long as the write takes.
    block: AtomicU32,
    /// Bytes owed and pages owed that say where files are, as they were when
    /// somebody last had the pages: for `catch_up`, which asks after every
    /// change and must not take a lock to hear "nothing".
    owed: AtomicUsize,
    maps: AtomicUsize,
    /// How many have asked for everything to be on the stick; how many of
    /// them have had it; and whether the last write took.
    asked: AtomicU64,
    done: AtomicU64,
    took: AtomicBool,
}
static OF: [Stick; STICKS] = [const {
    Stick { pages: Mutex::new(Pages::new(KEPT / PAGE)), writer: Mutex::new(()), journal: Mutex::new(None),
        said: AtomicU64::new(0), goes: AtomicU64::new(0), without: AtomicU64::new(0), writes: AtomicU64::new(0), bytes: AtomicU64::new(0),
        block: AtomicU32::new(0), owed: AtomicUsize::new(0), maps: AtomicUsize::new(0),
        asked: AtomicU64::new(0), done: AtomicU64::new(0), took: AtomicBool::new(true) }
}; STICKS];

/// The writer is there to be asked.
static WRITER: AtomicBool = AtomicBool::new(false);

impl Stick {
    /// What is owed now, for those who ask without the pages.
    fn note(&self, pages: &Pages) {
        self.owed.store(pages.size().1, Ordering::Relaxed);
        self.maps.store(pages.maps(), Ordering::Relaxed);
    }

    /// What its askers sleep on.
    fn news(&self) -> crate::thread::Wait {
        crate::thread::Wait::Object(&self.done as *const _ as u64)
    }
}

/// What the writer sleeps on.
fn work() -> crate::thread::Wait {
    crate::thread::Wait::Object(&WRITER as *const _ as u64)
}

/// Something done to a stick's blocks past all that, with the USB stack's
/// lock held for it.
///
/// That lock is what the desktop reads the mouse through, and it only tries
/// for it. Held for a whole file, the pointer stood still for seconds; let go
/// between blocks, the next block took it back within a microsecond
/// (MISTAKES.md, 2026-12-23). So whoever has it serves the keyboard and the
/// mouse on the way out.
///
/// And during: a block of a slow stick can take a second, and the mouse is
/// often on the same controller, its reports put aside until the block is
/// done. So every millisecond of waiting for the stick, every keyboard and
/// mouse is read (`Xhci::meanwhile`).
pub fn raw<T>(stick: usize, f: impl FnOnce(&mut crate::msc::UsbDisk) -> T) -> Option<T> {
    let mut stacks = hold(&crate::usb::STACK);
    let done = {
        if stick >= stacks.len() {
            return None;
        }
        let (before, rest) = stacks.split_at_mut(stick);
        let (stack, after) = rest.split_first_mut()?;
        let crate::usb::Stack { c, kbd, mouse, disk, .. } = stack;
        let s = disk.as_mut()?;
        let mut meanwhile = |c: &mut crate::xhci::Xhci| {
            crate::usb::serve_one(c, kbd, mouse);
            for other in before.iter_mut().chain(after.iter_mut()) {
                let crate::usb::Stack { c, kbd, mouse, .. } = other;
                crate::usb::serve_one(c, kbd, mouse);
            }
            crate::usb::served();
        };
        // The closure lives until after the last wait: it is taken away
        // from the controller before this block ends.
        unsafe { c.meanwhile(Some(&mut meanwhile)) };
        let done = f(&mut crate::msc::UsbDisk { c, s });
        unsafe { stack.c.meanwhile(None) };
        done
    };
    crate::usb::serve_input(&mut stacks);
    Some(done)
}

/// Bytes in a block of a stick that is there.
pub fn block(stick: usize) -> Option<usize> {
    let known = OF.get(stick).map_or(0, |s| s.block.load(Ordering::Relaxed));
    if known != 0 {
        return Some(known as usize);
    }
    let bs = hold(&crate::usb::STACK).get(stick)?.disk.as_ref()?.block_size.max(512);
    if let Some(s) = OF.get(stick) {
        s.block.store(bs, Ordering::Relaxed);
    }
    Some(bs as usize)
}

/// How many are reading each stick or waiting to. A stick does one thing at
/// a time, and whoever writes takes it back the moment it lets go: somebody
/// who wanted one page of a directory waited for all the writer had, up to
/// 1.7 s (2026-12-30). So the writer looks here between pieces and lets
/// readers go first - somebody is waiting for what they read, and nobody for
/// what it writes, or they asked and wait for it knowingly.
static READING: [AtomicU32; STICKS] = [const { AtomicU32::new(0) }; STICKS];
/// How many reads each stick has done: the writer waits for one of those
/// that are waiting, and not until none is.
static READS: [AtomicU64; STICKS] = [const { AtomicU64::new(0) }; STICKS];

/// How many times everything was written (`sync_now`), how long that took
/// in all and at the longest, in milliseconds; and the same of those who
/// asked for it and waited (`sync`).
static WROTE: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
static WAITED: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
/// And of the stick being told to put what it holds on its medium, which
/// is part of every one of those writes, more than once.
static EMPTIED: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

/// (Times a stick was told to empty its own cache, their milliseconds in
/// all, the longest.)
pub fn emptyings() -> [u64; 3] {
    [EMPTIED[0].load(Ordering::Relaxed), EMPTIED[1].load(Ordering::Relaxed), EMPTIED[2].load(Ordering::Relaxed)]
}

fn timed(into: &[AtomicU64; 3], began: u64) {
    let ms = crate::time::ms_since(began);
    into[0].fetch_add(1, Ordering::Relaxed);
    into[1].fetch_add(ms, Ordering::Relaxed);
    into[2].fetch_max(ms, Ordering::Relaxed);
}

/// (Writes of everything, their milliseconds in all, the longest; those who
/// asked and waited, their milliseconds in all, the longest.)
pub fn timings() -> [u64; 6] {
    let l = |a: &AtomicU64| a.load(Ordering::Relaxed);
    [l(&WROTE[0]), l(&WROTE[1]), l(&WROTE[2]), l(&WAITED[0]), l(&WAITED[1]), l(&WAITED[2])]
}

/// The same for a range of any length, a piece at a time.
struct Raw(usize);

impl Raw {
    fn block(&self) -> usize {
        block(self.0).unwrap_or(SECTOR)
    }
}

impl Dev for Raw {
    fn read(&mut self, lba: u64, into: &mut [u8]) -> bool {
        let bs = self.block();
        let mut lba = lba;
        for chunk in into.chunks_mut((PIECE / bs).max(1) * bs) {
            let reading = READING.get(self.0);
            reading.map(|r| r.fetch_add(1, Ordering::AcqRel));
            let read = raw(self.0, |d| d.read_many(lba, chunk)).unwrap_or(false);
            reading.map(|r| r.fetch_sub(1, Ordering::AcqRel));
            READS.get(self.0).map(|r| r.fetch_add(1, Ordering::AcqRel));
            if !read {
                return false;
            }
            lba += chunk.len().div_ceil(bs) as u64;
        }
        true
    }
    fn write(&mut self, lba: u64, from: &[u8]) -> bool {
        let bs = self.block();
        let mut lba = lba;
        for chunk in from.chunks((PIECE / bs).max(1) * bs) {
            // One of them, and not for long: it waited fifty milliseconds
            // while anybody read at all, and a browser's programs always
            // do - a write of a megabyte took a second, and whoever had
            // asked for a file to be safe waited two seconds and sixteen
            // at the worst (2026-12-31).
            let began = crate::time::cycles();
            let done = READS.get(self.0).map_or(0, |r| r.load(Ordering::Acquire));
            while READING.get(self.0).is_some_and(|r| r.load(Ordering::Acquire) != 0)
                && READS.get(self.0).is_some_and(|r| r.load(Ordering::Acquire) == done)
                && crate::time::ms_since(began) < 5
            {
                if crate::thread::may_give_up() {
                    crate::thread::yield_now();
                } else {
                    crate::lock::wait_a_little();
                }
            }
            if !raw(self.0, |d| d.write_many(lba, chunk)).unwrap_or(false) {
                return false;
            }
            lba += chunk.len().div_ceil(bs) as u64;
        }
        true
    }
    fn flush(&mut self) -> bool {
        let began = crate::time::cycles();
        let done = raw(self.0, |d| d.flush()).unwrap_or(false);
        timed(&EMPTIED, began);
        done
    }
}

/// A stick as a filesystem sees it.
pub struct Kept(pub usize);

impl Kept {
    /// What is not in memory is read with the pages let go: the stick takes
    /// milliseconds, and everybody else's are there. `file` for what is in a
    /// file, which is let go of before what says where files are.
    fn get(&mut self, lba: u64, into: &mut [u8], file: bool) -> bool {
        let Some(s) = self.of() else { return Raw(self.0).read(lba, into) };
        let look = hold(&s.pages).look(lba, into, file);
        // From the stick as it is, and over it what the stick does not have
        // yet; again if a write reached the stick meanwhile, and after a few
        // of those with the pages held, so that none can.
        let plain = |into: &mut [u8], mut seen: u64| {
            for _ in 0..4 {
                if !crate::pages::plain(&mut Raw(self.0), lba, into) {
                    return false;
                }
                let pages = hold(&s.pages);
                if pages.lay_over(lba, into, seen) {
                    return true;
                }
                seen = pages.landed();
            }
            let pages = hold(&s.pages);
            crate::pages::plain(&mut Raw(self.0), lba, into) && pages.lay_over(lba, into, pages.landed())
        };
        match look {
            Look::Here => true,
            Look::Past(seen) => plain(into, seen),
            Look::Missing(m) => {
                let mut all = Vec::new();
                let whole = all.try_reserve_exact(m.bytes()).is_ok() && {
                    // At most `pages::LONG` and two pages.
                    all.resize(m.bytes(), 0u8);
                    Raw(self.0).read(m.sector(), &mut all)
                };
                let (brought, seen) = {
                    let mut pages = hold(&s.pages);
                    (pages.bring(m, whole.then_some(&all[..]), lba, into), pages.landed())
                };
                // Its very end, or no memory: just what was asked for.
                brought || plain(into, seen)
            }
        }
    }

    /// One whose blocks are not of 512 bytes is read and written as it is:
    /// there are few, and the pages count in those.
    fn of(&self) -> Option<&'static Stick> {
        OF.get(self.0).filter(|_| Raw(self.0).block() == SECTOR)
    }

    fn put(&mut self, lba: u64, from: &[u8], map: bool) -> bool {
        let Some(s) = self.of() else { return Raw(self.0).write(lba, from) };
        let (kept, owed) = {
            let mut pages = hold(&s.pages);
            let kept = pages.write(&mut Raw(self.0), lba, from, map);
            s.note(&pages);
            (kept, pages.size().1)
        };
        if !kept {
            // No memory for it, or the last few sectors there are: after
            // everything that was to be written before.
            let _writer = hold(&s.writer);
            return write_owed(self.0, s, true) && Raw(self.0).write(lba, from) && {
                hold(&s.pages).forget(lba, from.len().div_ceil(SECTOR) as u64);
                true
            };
        }
        if map && hold(&s.journal).is_none() {
            // What it speaks of first, and then this.
            let _writer = hold(&s.writer);
            return write_owed(self.0, s, false) && write_owed(self.0, s, true);
        }
        // Whoever is here has the volumes, and everybody waits for them. So
        // only when one operation alone is more than memory should hold; the
        // rest is for after it (`catch_up`).
        owed < OWED_WITHIN || {
            let _writer = hold(&s.writer);
            write_owed(self.0, s, false)
        }
    }
}

impl Blocks for Kept {
    fn read(&mut self, lba: u64, into: &mut [u8]) -> bool {
        self.read_many(lba, into)
    }

    fn write(&mut self, lba: u64, from: &[u8]) -> bool {
        self.write_many(lba, from)
    }

    fn read_many(&mut self, lba: u64, into: &mut [u8]) -> bool {
        self.get(lba, into, false)
    }

    fn read_data(&mut self, lba: u64, into: &mut [u8]) -> bool {
        self.get(lba, into, true)
    }

    fn write_many(&mut self, lba: u64, from: &[u8]) -> bool {
        self.put(lba, from, true)
    }

    fn write_data(&mut self, lba: u64, from: &[u8]) -> bool {
        self.put(lba, from, false)
    }

    /// The end of an operation, and whoever is here has the volumes. It is
    /// in memory, and there it stays: whoever wants it to be on the stick
    /// says `sync`, and whoever left a lot says `catch_up`, both once they
    /// have let go of the volumes.
    fn flush(&mut self) -> bool {
        self.of().is_some() || raw(self.0, |d| d.flush()).unwrap_or(false)
    }

    fn block_size(&self) -> u32 {
        Raw(self.0).block() as u32
    }
}

/// Everything that is owed, from the first block to the last; what says where
/// files are only if `all`. With the writer's lock held.
fn write_owed(stick: usize, s: &Stick, all: bool) -> bool {
    let mut from = 0;
    loop {
        let Some(batch) = hold(&s.pages).take(from, PIECE, all) else { return true };
        from = batch.sector + (batch.data.len() / SECTOR) as u64;
        let taken = Raw(stick).write(batch.sector, &batch.data);
        hold(&s.pages).done(&batch, taken);
        s.writes.fetch_add(1, Ordering::Relaxed);
        s.bytes.fetch_add(batch.data.len() as u64, Ordering::Relaxed);
        if !taken {
            return false;
        }
    }
}

/// What is in files, and then `map`, which was taken when nobody was in the
/// middle of anything. With the writer's lock held.
fn write_all(stick: usize, s: &Stick, map: Option<Vec<journal::Owed>>) -> bool {
    let contents = write_owed(stick, s, false);
    let Some(map) = map else { return false };
    let place = hold(&s.journal).clone();
    let done = contents && match &place {
        _ if map.is_empty() => Raw(stick).flush(),
        // What it speaks of is on the medium before it is.
        Some((place, id)) if map.len() <= journal::MOST => Raw(stick).flush() && match journal::commit(&mut Raw(stick), place, *id, &map) {
            Ok(()) => {
                s.said.fetch_add(map.len() as u64, Ordering::Relaxed);
                s.goes.fetch_add(1, Ordering::Relaxed);
                s.bytes.fetch_add((map.len() * PAGE) as u64, Ordering::Relaxed);
                true
            }
            Err(Failed::Refused) => false,
            Err(Failed::Another) => {
                // What is owed belongs to a stick that is not there any more.
                hold(&s.journal).take();
                hold(&s.pages).empty();
                crate::serial_println!("  stick {}: is another than it was; {} KiB for the old one are lost", stick, map.len() * PAGE / 1024);
                return false;
            }
        },
        _ => {
            s.without.fetch_add(1, Ordering::Relaxed);
            hold(&s.pages).done_map(&map, false);
            return write_owed(stick, s, true) && Raw(stick).flush();
        }
    };
    hold(&s.pages).done_map(&map, done);
    done
}

/// Everything written to a stick so far is on it when this returns. Not for
/// somebody who has the volumes.
///
/// The writer does it, and whoever asks sleeps meanwhile: all who asked
/// before one write began are served by it. Where there is no writer to ask
/// or no sleeping - before the threads, with the machine ending - it is done
/// here.
pub fn sync(stick: usize) -> bool {
    let Some(s) = OF.get(stick) else { return raw(stick, |d| d.flush()).unwrap_or(false) };
    if !WRITER.load(Ordering::Acquire) || !crate::thread::may_give_up() || crate::ending::begun() {
        return sync_now(stick, s);
    }
    let mine = s.asked.fetch_add(1, Ordering::AcqRel) + 1;
    crate::thread::wake(work());
    let began = crate::time::cycles();
    loop {
        crate::thread::arm(s.news());
        if s.done.load(Ordering::Acquire) >= mine {
            crate::thread::disarm();
            timed(&WAITED, began);
            return s.took.load(Ordering::Acquire);
        }
        // A writer that does not come back is not waited for for ever.
        if crate::time::ms_since(began) > 30_000 {
            crate::thread::disarm();
            return sync_now(stick, s);
        }
        crate::thread::sleep_at_most(100);
        crate::thread::disarm();
    }
}

/// An operation that changed files is over and has let go of the volumes. If
/// a lot is owed by now, it waits here for the writer, so that programs
/// cannot write faster for long than the stick takes it.
pub fn catch_up() {
    for (i, s) in OF.iter().enumerate() {
        if s.owed.load(Ordering::Relaxed) >= OWED || s.maps.load(Ordering::Relaxed) >= journal::MOST / 2 {
            sync(i);
        }
    }
}

fn sync_now(stick: usize, s: &Stick) -> bool {
    let began = crate::time::cycles();
    let (_writer, map) = loop {
        // Between two operations, so that none of them goes by halves.
        let between = crate::vfs::between();
        if let Some(writer) = s.writer.try_lock() {
            break (writer, hold(&s.pages).take_map());
        }
        drop(between);
        drop(hold(&s.writer));
    };
    let done = write_all(stick, s, map);
    s.note(&hold(&s.pages));
    timed(&WROTE, began);
    done
}

/// The journal of a stick that was just mounted, if it has one: what the last
/// boot could not finish is finished. True if the stick is not what it was
/// when it was mounted.
pub fn finish_the_last(stick: usize, runs: Vec<(u64, u64)>) -> bool {
    let Some(s) = OF.get(stick).filter(|_| Raw(stick).block() == SECTOR) else { return false };
    let _writer = hold(&s.writer);
    let found = journal::recover(&mut Raw(stick), &Place(runs));
    match found {
        Found::Nothing => {}
        Found::Finished(n) => crate::serial_println!("  stick {}: the last boot was cut off in the middle of a change to its files; {} page(s) of it finished now", stick, n),
        Found::Overtaken => crate::serial_println!("  stick {}: the last boot was cut off in the middle of a change to its files, and somebody has written to it since: left as it is", stick),
        Found::Refused => crate::serial_println!("  stick {}: its journal could not be read", stick),
    }
    matches!(found, Found::Finished(_)) && {
        hold(&s.pages).empty();
        true
    }
}

/// From now on what says where files are goes by way of this file.
pub fn begin_journal(stick: usize, runs: Vec<(u64, u64)>) -> bool {
    let Some(s) = OF.get(stick).filter(|_| Raw(stick).block() == SECTOR) else { return false };
    let place = Place(runs);
    let mut r = [0u8; 8];
    crate::random::fill(&mut r);
    let id = u64::from_le_bytes(r) ^ crate::time::cycles();
    let _writer = hold(&s.writer);
    let ok = journal::claim(&mut Raw(stick), &place, id);
    if ok {
        for &(first, count) in &place.0 {
            hold(&s.pages).forget(first, count);
        }
        *hold(&s.journal) = Some((place, id));
    }
    ok
}

/// For `crash journal`: what is owed is written down and not done, as if the
/// power went at that moment. Whether there was anything.
pub fn half_done() -> bool {
    OF.iter().enumerate().any(|(i, s)| {
        let _between = crate::vfs::between();
        let writer = hold(&s.writer);
        let Some((place, id)) = hold(&s.journal).clone() else { return false };
        let contents = write_owed(i, s, false);
        let done = hold(&s.pages).take_map().is_some_and(|map| !map.is_empty() && contents
            && journal::write_down(&mut Raw(i), &place, id, &map).is_ok());
        // Nobody writes to it again.
        core::mem::forget(writer);
        done
    })
}

/// Pages that went by way of a journal, in how many goes, and how often it
/// had to do without one.
pub fn journals() -> (u64, u64, u64) {
    OF.iter().fold((0, 0, 0), |a, s| (a.0 + s.said.load(Ordering::Relaxed), a.1 + s.goes.load(Ordering::Relaxed),
        a.2 + s.without.load(Ordering::Relaxed)))
}

pub fn has_journal() -> bool {
    OF.iter().any(|s| hold(&s.journal).is_some())
}

/// So that nobody but this writes to it, moves it or takes it away.
pub fn is_journal(path: &str) -> bool {
    let leaf = path.rsplit(['\\', '/']).next().unwrap_or(path);
    leaf.eq_ignore_ascii_case(journal::NAME) && has_journal()
}

/// How long the stick is left to those who read it between two writes that
/// were asked for.
///
/// A browser asks for its files to be safe some fourteen times a second,
/// and each asking was answered at once with a write and a flush of the
/// stick's own cache: 3,606 of them in one boot of the laptop, one behind
/// the other, the stick never free, and its programs waited 208 seconds
/// between them for a stick that was doing that (2026-12-31). Whoever asks
/// waits for a write that began after they asked, as before; the writes
/// are now this far apart, so each serves more askers and the stick reads
/// in between.
const REST_MS: u64 = 150;

extern "C" fn writer() -> ! {
    WRITER.store(true, Ordering::Release);
    loop {
        crate::thread::arm(work());
        if !OF.iter().any(|s| s.asked.load(Ordering::Acquire) > s.done.load(Ordering::Acquire)) {
            crate::thread::sleep_until(crate::time::cycles() + crate::time::ms(1000));
        }
        crate::thread::disarm();
        write_what_is_owed();
        // Not woken by an asking: that is what the rest is from.
        let until = crate::time::cycles() + crate::time::ms(REST_MS);
        crate::thread::arm(crate::thread::Wait::Until(until));
        crate::thread::sleep();
        crate::thread::disarm();
    }
}

/// A thread of its own: it waits for whoever has the volumes, and the
/// watchers must never wait.
pub fn start() {
    crate::thread::spawn("the sticks' writer", writer);
}

/// Written by its number, by somebody who does not go through here.
pub fn write_past(stick: usize, lba: u64, from: &[u8]) -> bool {
    let done = Raw(stick).write(lba, from);
    if let Some(s) = OF.get(stick) {
        hold(&s.pages).forget(lba, from.len().div_ceil(SECTOR) as u64);
    }
    done
}

/// Once a second, and when somebody asks.
fn write_what_is_owed() {
    for (i, s) in OF.iter().enumerate() {
        // Those who asked before this began are served by it.
        let upto = s.asked.load(Ordering::Acquire);
        let asked = upto > s.done.load(Ordering::Acquire);
        let took = if s.block.load(Ordering::Relaxed) == 0 {
            // Nobody has read or written it by way of here.
            !asked || sync_now(i, s)
        } else if hold(&crate::usb::STACK).get(i).is_none_or(|s| s.disk.is_none()) {
            s.block.store(0, Ordering::Relaxed);
            hold(&s.journal).take();
            let lost = {
                let mut pages = hold(&s.pages);
                let lost = pages.empty();
                s.note(&pages);
                lost
            };
            crate::log_println!("  stick {}: taken out with {} KiB still to be written to it", i, lost / 1024);
            false
        } else if (asked || hold(&s.pages).size().1 != 0) && !sync_now(i, s) {
            crate::log_println!("  stick {}: did not take what is to be written to it; again in a second", i);
            false
        } else {
            true
        };
        if asked {
            s.took.store(took, Ordering::Release);
            s.done.store(upto, Ordering::Release);
            crate::thread::wake(s.news());
        }
    }
}

/// Whether every page that is here is what the stick has, for a check that
/// has just seen to it that nothing is owed.
pub fn agrees(stick: usize) -> bool {
    let Some(s) = OF.get(stick) else { return true };
    let _writer = hold(&s.writer);
    let all = hold(&s.pages).everything();
    let mut there = [0u8; PAGE];
    all.iter().all(|(n, here, page)| {
        !Raw(stick).read(n * (PAGE / SECTOR) as u64, &mut there)
            || (0..PAGE / SECTOR).all(|s| here & 1 << s == 0 || there[s * SECTOR..][..SECTOR] == page[s * SECTOR..][..SECTOR])
    })
}

/// For each that has anything: bytes kept, bytes owed, reads that found
/// theirs here and that did not, and writes made and of how many bytes.
pub fn state() -> alloc::vec::Vec<(usize, usize, u64, u64, u64, u64)> {
    OF.iter().map(|s| {
        let p = hold(&s.pages);
        let (kept, owed) = p.size();
        (kept, owed, p.hits, p.misses, s.writes.load(Ordering::Relaxed), s.bytes.load(Ordering::Relaxed))
    }).filter(|s| s.0 > 0).collect()
}
