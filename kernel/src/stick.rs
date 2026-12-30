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
//! Two locks. The pages', for as long as it takes to copy some bytes, or to
//! read what is missing. And the writer's, so that nobody waits for the pages
//! while the stick is busy with a write. Whoever wants the table of volumes
//! too has that first, and nobody waits for that table with the writer's.

use crate::fat::Blocks;
use crate::lock::Mutex;
use crate::journal::{self, Failed, Found, Place};
use crate::pages::{Dev, Pages, PAGE, SECTOR};
use crate::thread::hold;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

const STICKS: usize = 4;
/// What it keeps of each that the stick has too, and what may be owed
/// before whoever writes more does the writing.
const KEPT: usize = 96 << 20;
const OWED: usize = 32 << 20;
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
}
static OF: [Stick; STICKS] = [const {
    Stick { pages: Mutex::new(Pages::new(KEPT / PAGE)), writer: Mutex::new(()), journal: Mutex::new(None),
        said: AtomicU64::new(0), goes: AtomicU64::new(0), without: AtomicU64::new(0), writes: AtomicU64::new(0), bytes: AtomicU64::new(0),
        block: AtomicU32::new(0) }
}; STICKS];

/// Something done to a stick's blocks past all that, with the USB stack's
/// lock held for it.
///
/// That lock is what the desktop reads the mouse through, and it only tries
/// for it. Held for a whole file, the pointer stood still for seconds; let go
/// between blocks, the next block took it back within a microsecond
/// (MISTAKES.md, 2026-12-23). So whoever has it serves the keyboard and the
/// mouse on the way out.
pub fn raw<T>(stick: usize, f: impl FnOnce(&mut crate::msc::UsbDisk) -> T) -> Option<T> {
    let mut stacks = hold(&crate::usb::STACK);
    let stack = stacks.get_mut(stick)?;
    let s = stack.disk.as_mut()?;
    let done = f(&mut crate::msc::UsbDisk { c: &mut stack.c, s });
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
            if !raw(self.0, |d| d.read_many(lba, chunk)).unwrap_or(false) {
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
            if !raw(self.0, |d| d.write_many(lba, chunk)).unwrap_or(false) {
                return false;
            }
            lba += chunk.len().div_ceil(bs) as u64;
        }
        true
    }
    fn flush(&mut self) -> bool {
        raw(self.0, |d| d.flush()).unwrap_or(false)
    }
}

/// A stick as a filesystem sees it.
pub struct Kept(pub usize);

impl Kept {
    /// One whose blocks are not of 512 bytes is read and written as it is:
    /// there are few, and the pages count in those.
    fn of(&self) -> Option<&'static Stick> {
        OF.get(self.0).filter(|_| Raw(self.0).block() == SECTOR)
    }

    fn put(&mut self, lba: u64, from: &[u8], map: bool) -> bool {
        let Some(s) = self.of() else { return Raw(self.0).write(lba, from) };
        let (kept, owed) = {
            let mut pages = hold(&s.pages);
            (pages.write(&mut Raw(self.0), lba, from, map), pages.size().1)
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
        owed < OWED || {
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
        match self.of() {
            Some(s) => hold(&s.pages).read(&mut Raw(self.0), lba, into),
            None => Raw(self.0).read(lba, into),
        }
    }

    fn write_many(&mut self, lba: u64, from: &[u8]) -> bool {
        self.put(lba, from, true)
    }

    fn write_data(&mut self, lba: u64, from: &[u8]) -> bool {
        self.put(lba, from, false)
    }

    /// The end of an operation, and whoever is here has the volumes. It is
    /// in memory, and there it may stay, unless there is a lot by now.
    /// Whoever wants it to be on the stick says `sync`.
    fn flush(&mut self) -> bool {
        let Some(s) = self.of() else { return raw(self.0, |d| d.flush()).unwrap_or(false) };
        let (owed, map) = {
            let p = hold(&s.pages);
            (p.size().1, p.maps())
        };
        (owed < OWED && map < journal::MOST / 2) || {
            let _writer = hold(&s.writer);
            let map = hold(&s.pages).take_map();
            write_all(self.0, s, map)
        }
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
                *hold(&s.pages) = Pages::new(KEPT / PAGE);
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
pub fn sync(stick: usize) -> bool {
    let Some(s) = OF.get(stick) else { return raw(stick, |d| d.flush()).unwrap_or(false) };
    let (_writer, map) = loop {
        // Between two operations, so that none of them goes by halves.
        let between = crate::vfs::between();
        if let Some(writer) = s.writer.try_lock() {
            break (writer, hold(&s.pages).take_map());
        }
        drop(between);
        drop(hold(&s.writer));
    };
    write_all(stick, s, map)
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
        *hold(&s.pages) = Pages::new(KEPT / PAGE);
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

extern "C" fn writer() -> ! {
    loop {
        crate::thread::arm(crate::thread::Wait::Until(crate::time::cycles() + crate::time::ms(1000)));
        crate::thread::sleep();
        crate::thread::disarm();
        write_what_is_owed();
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

/// Once a second.
fn write_what_is_owed() {
    for (i, s) in OF.iter().enumerate() {
        if s.block.load(Ordering::Relaxed) == 0 {
            continue;
        }
        if hold(&crate::usb::STACK).get(i).is_none_or(|s| s.disk.is_none()) {
            s.block.store(0, Ordering::Relaxed);
            hold(&s.journal).take();
            let lost = core::mem::replace(&mut *hold(&s.pages), Pages::new(KEPT / PAGE)).size().1;
            crate::log_println!("  stick {}: taken out with {} KiB still to be written to it", i, lost / 1024);
        } else if hold(&s.pages).size().1 != 0 && !sync(i) {
            crate::log_println!("  stick {}: did not take what is to be written to it; again in a second", i);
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
