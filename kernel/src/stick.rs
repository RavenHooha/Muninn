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
//!
//! Whoever asks for a file waits for that file. Every asking used to be for
//! everything owed: a program with four kilobytes to make safe waited for
//! the megabytes another had just written, at the megabyte a second the
//! laptop's stick takes them - 91 askings of more than a quarter of a second
//! in one boot, 351 seconds between them and 13.7 at the longest
//! (2026-12-31). Now the file's own pages are marked (`Pages::want`), and
//! what the writer does for those who wait is those pages, and then what
//! says where files are, which is small. Everything else it writes when
//! nobody waits, a piece at a time, and stops between two pieces for
//! whoever asks.
//!
//! Muninn's partition of the internal disk is kept the same way, in a place
//! of its own here (`OWN`): what says where its files are goes by way of a
//! journal on it, a write is done when it is in memory, and a program that
//! asks for its file waits for that file. What is different is the disk. It
//! does many things at once, so nobody stands back for anybody there
//! (`one_at_a_time`), and it is never taken out.
//!
//! What a power cut leaves is in ARCHITECTURE.md, "What a power cut
//! leaves". In short: what says where files are is whole, always; a file
//! somebody asked for is all there, and so is one that took another's
//! name; a file nobody asked for may have its length and its place written
//! down a moment before its newest bytes.

use crate::fat::Blocks;
use crate::lock::Mutex;
use crate::journal::{self, Failed, Found, Place};
use crate::pages::{Dev, Look, Pages, Which, PAGE, SECTOR};
use crate::thread::hold;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};

const STICKS: usize = 5;
/// The place that is not a stick: Muninn's partition of the internal disk
/// (`nvme::with_own`). After every stick there could be.
pub const OWN: usize = STICKS - 1;

/// A place as the log names it.
struct Named(usize);

impl core::fmt::Display for Named {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self.0 {
            OWN => f.write_str("Muninn's partition"),
            n => write!(f, "stick {}", n),
        }
    }
}

/// Whether a place's disk does one thing at a time, as a stick does, so
/// that those who read it and whoever writes it stand back for each other.
fn one_at_a_time(place: usize) -> bool {
    place != OWN
}

/// Something done to a place's blocks past everything kept of them: a
/// stick's with the USB stack's lock held for it (`raw`), the partition's
/// as they are.
fn device<T>(place: usize, f: impl FnOnce(&mut dyn Blocks) -> T) -> Option<T> {
    if place == OWN {
        crate::nvme::with_own(f)
    } else {
        raw(place, |d| f(d))
    }
}
/// What it keeps of each that the stick has too, at the least; and what
/// may be owed before whoever writes more does the writing.
///
/// It was all it kept, on a laptop with fifteen gigabytes: a browser reads
/// more than that of its own files as it starts, and what it had read was
/// let go of and read again, at the 39 MB/s the stick reads at. Now it is
/// what it keeps when memory is short, and otherwise as much as half of
/// what nobody has been promised (`keep`), given back the moment somebody
/// is (`give_back`).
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
    /// How many have asked for a file of theirs to be on the stick, and how
    /// many of them have had it; the same of those who asked for
    /// everything; and whether the last write for either took.
    asked: AtomicU64,
    done: AtomicU64,
    asked_all: AtomicU64,
    done_all: AtomicU64,
    took: AtomicBool,
    /// When the last write for those who asked for a file was over.
    served: AtomicU64,
}
static OF: [Stick; STICKS] = [const {
    Stick { pages: Mutex::new(Pages::new(KEPT / PAGE)), writer: Mutex::new(()), journal: Mutex::new(None),
        said: AtomicU64::new(0), goes: AtomicU64::new(0), without: AtomicU64::new(0), writes: AtomicU64::new(0), bytes: AtomicU64::new(0),
        block: AtomicU32::new(0), owed: AtomicUsize::new(0), maps: AtomicUsize::new(0),
        asked: AtomicU64::new(0), done: AtomicU64::new(0), asked_all: AtomicU64::new(0), done_all: AtomicU64::new(0),
        took: AtomicBool::new(true), served: AtomicU64::new(0) }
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

    /// Somebody waits for a file of theirs; somebody waits for everything.
    fn asked_for_a_file(&self) -> bool {
        self.asked.load(Ordering::Acquire) > self.done.load(Ordering::Acquire)
    }
    fn asked_for_all(&self) -> bool {
        self.asked_all.load(Ordering::Acquire) > self.done_all.load(Ordering::Acquire)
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
    if stick == OWN {
        // There, and of 512-byte blocks, or `with_own` gives nothing.
        crate::nvme::with_own(|_| ())?;
        OF[OWN].block.store(SECTOR as u32, Ordering::Relaxed);
        return Some(SECTOR);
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
///
/// For as long as a read takes, however many commands that is, and for a
/// moment after it (`READ_LAST`). It was counted a command at a time, and
/// the writer, finding nobody between two commands of one read, wrote a
/// piece there: a program reading a library of 345 MiB had each of its
/// 64 KiB wait for 64 KiB of somebody else's to be written, which on a
/// stick that writes a megabyte a second is reading at a megabyte a second
/// (2026-12-31).
static READING: [AtomicU32; STICKS] = [const { AtomicU32::new(0) }; STICKS];
/// When the last read of each stick was over. Whoever reads a file through
/// reads it in many reads, one behind the other.
static READ_LAST: [AtomicU64; STICKS] = [const { AtomicU64::new(0) }; STICKS];
/// How long after a read the next one is expected, in milliseconds.
const QUIET: u64 = 4;
/// How many have each stick to write to (`Taken`). The lock on the stick
/// is had for one command and goes to whoever asks at the right moment;
/// somebody reading a long file asks again a moment after letting go, a
/// thousand times, and whoever writes found it taken every time it looked
/// for as long as the file was. And a thread that waits its turn comes
/// round every few milliseconds when all cores are busy: twenty pieces
/// with a reader let in between each two were twenty such waits, and what
/// the stick did in thirty milliseconds took three hundred. So those who
/// read look here before each command of theirs and stand back, and
/// whoever writes writes what belongs together in one go.
static WRITING: [AtomicU32; STICKS] = [const { AtomicU32::new(0) }; STICKS];
/// How long at a time, in milliseconds, before those who read have a turn.
const KEEPS: u64 = 100;

/// Whether somebody is reading a stick, waiting to, or - `lately` - has
/// only just read.
fn read(stick: usize, lately: bool) -> bool {
    one_at_a_time(stick) && (READING.get(stick).is_some_and(|r| r.load(Ordering::Acquire) != 0)
        || lately && READ_LAST.get(stick).is_some_and(|r| {
            crate::time::cycles().saturating_sub(r.load(Ordering::Relaxed)) < crate::time::ms(QUIET)
        }))
}

/// One round of a wait for something another thread does.
fn stand_by() {
    if crate::thread::may_give_up() {
        crate::thread::yield_now();
    } else {
        crate::lock::wait_a_little();
    }
}

/// Before a piece that nobody waits for: those who read go first, for as
/// long as they come one behind the other and at most `GIVES_WAY_LONG`,
/// and so does whatever `sooner` says has come up meanwhile.
fn give_way(stick: usize, sooner: impl Fn() -> bool) {
    let began = crate::time::cycles();
    while read(stick, true) && crate::time::ms_since(began) < GIVES_WAY_LONG && !sooner() {
        stand_by();
    }
}

/// How many times everything was written (`sync_now`), how long that took
/// in all and at the longest, in milliseconds; and the same of those who
/// asked for it and waited (`sync`).
static WROTE: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
static WAITED: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
/// What the last write of what says where files are was: bytes of files
/// before it, pages of it, and the milliseconds of each: the files, the
/// writing down, the places. For saying why one was slow.
static LAST: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];
/// The same of what was written for those who asked for a file (`serve`),
/// and of them (`sync_file`).
static SERVED: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
static WAITED_FILE: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
/// And of the stick being told to put what it holds on its medium, which
/// is part of every one of those writes, more than once.
static EMPTIED: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
/// Every byte that went to a stick, whatever for, and in how many
/// commands: what its speed is to be held against.
static SENT: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// (Bytes sent to the sticks, in how many commands.)
pub fn sent() -> [u64; 2] {
    [SENT[0].load(Ordering::Relaxed), SENT[1].load(Ordering::Relaxed)]
}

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

/// The same of the writes for those who asked for a file, and of them.
pub fn file_timings() -> [u64; 6] {
    let l = |a: &AtomicU64| a.load(Ordering::Relaxed);
    [l(&SERVED[0]), l(&SERVED[1]), l(&SERVED[2]), l(&WAITED_FILE[0]), l(&WAITED_FILE[1]), l(&WAITED_FILE[2])]
}

/// The same for a range of any length, a piece at a time.
struct Raw(usize);

impl Raw {
    fn block(&self) -> usize {
        block(self.0).unwrap_or(SECTOR)
    }

    /// Into `into`, a command at a time. Whoever reads for themselves
    /// stands back first while somebody has the stick to write to.
    fn read_pieces(&self, lba: u64, into: &mut [u8], stands_back: bool) -> bool {
        let bs = self.block();
        let mut lba = lba;
        for chunk in into.chunks_mut((PIECE / bs).max(1) * bs) {
            // Not for ever, if whoever has it does not come back.
            let began = crate::time::cycles();
            while stands_back && one_at_a_time(self.0) && WRITING.get(self.0).is_some_and(|w| w.load(Ordering::Acquire) != 0)
                && crate::time::ms_since(began) < 1000
            {
                stand_by();
            }
            if !device(self.0, |d| d.read_many(lba, chunk)).unwrap_or(false) {
                return false;
            }
            lba += chunk.len().div_ceil(bs) as u64;
        }
        true
    }
}

/// A stick, had to write to: a piece after the other with nobody reading in
/// between, for `KEEPS` milliseconds at a time. Before each of those times
/// whoever is reading or waiting to goes first, for at most `GIVES_WAY`
/// milliseconds.
///
/// It was fifty milliseconds before each piece while anybody read at all,
/// and a browser's programs always do - a write of a megabyte took a
/// second, and whoever had asked for a file to be safe waited two seconds
/// and sixteen at the worst. Then one read, or five milliseconds: and of
/// six programs waiting to read, the last waited for six pieces
/// (2026-12-31). What nobody waits for gives way for much longer, before
/// it comes here (`give_way`).
struct Taken {
    stick: usize,
    since: Option<u64>,
}

impl Taken {
    fn new(stick: usize) -> Taken {
        Taken { stick, since: None }
    }

    fn take(&mut self) {
        if self.since.is_some_and(|since| crate::time::ms_since(since) < KEEPS) {
            return;
        }
        self.give();
        let began = crate::time::cycles();
        while read(self.stick, false) && crate::time::ms_since(began) < GIVES_WAY {
            stand_by();
        }
        WRITING.get(self.stick).map(|w| w.fetch_add(1, Ordering::AcqRel));
        self.since = Some(crate::time::cycles());
    }

    fn give(&mut self) {
        if self.since.take().is_some() {
            WRITING.get(self.stick).map(|w| w.fetch_sub(1, Ordering::AcqRel));
        }
    }
}

impl Drop for Taken {
    fn drop(&mut self) {
        self.give();
    }
}

impl Dev for Taken {
    /// What whoever writes reads on the way: it does not stand back for
    /// itself.
    fn read(&mut self, lba: u64, into: &mut [u8]) -> bool {
        Raw(self.stick).read_pieces(lba, into, false)
    }
    fn write(&mut self, lba: u64, from: &[u8]) -> bool {
        let bs = Raw(self.stick).block();
        let mut lba = lba;
        for chunk in from.chunks((PIECE / bs).max(1) * bs) {
            self.take();
            if !device(self.stick, |d| d.write_many(lba, chunk)).unwrap_or(false) {
                return false;
            }
            SENT[0].fetch_add(chunk.len() as u64, Ordering::Relaxed);
            SENT[1].fetch_add(1, Ordering::Relaxed);
            lba += chunk.len().div_ceil(bs) as u64;
        }
        true
    }
    fn flush(&mut self) -> bool {
        self.take();
        let began = crate::time::cycles();
        let done = device(self.stick, |d| d.flush()).unwrap_or(false);
        timed(&EMPTIED, began);
        done
    }
}

/// How long a piece that somebody waits for gives way to those who read,
/// and one that nobody waits for, in milliseconds.
const GIVES_WAY: u64 = 5;
const GIVES_WAY_LONG: u64 = 200;

impl Dev for Raw {
    fn read(&mut self, lba: u64, into: &mut [u8]) -> bool {
        let reading = READING.get(self.0);
        reading.map(|r| r.fetch_add(1, Ordering::AcqRel));
        let read = self.read_pieces(lba, into, true);
        READ_LAST.get(self.0).map(|r| r.store(crate::time::cycles(), Ordering::Relaxed));
        reading.map(|r| r.fetch_sub(1, Ordering::AcqRel));
        read
    }
    fn write(&mut self, lba: u64, from: &[u8]) -> bool {
        Taken::new(self.0).write(lba, from)
    }
    fn flush(&mut self) -> bool {
        Taken::new(self.0).flush()
    }
}

/// A stick read by somebody who has its pages and cannot stand back.
struct Held(usize);

impl Dev for Held {
    fn read(&mut self, lba: u64, into: &mut [u8]) -> bool {
        Raw(self.0).read_pieces(lba, into, false)
    }
    fn write(&mut self, _: u64, _: &[u8]) -> bool {
        false
    }
    fn flush(&mut self) -> bool {
        false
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
        // From the stick as it is, and over it what the stick did not have
        // when the reading began (`pages::Over`).
        let plain = |into: &mut [u8], over: Option<crate::pages::Over>| match over {
            Some(over) => crate::pages::plain(&mut Raw(self.0), lba, into) && {
                over.lay(into);
                true
            },
            // No memory to keep that in: with the pages held, so that
            // nothing changes meanwhile, and so without standing back for
            // whoever writes, who may be waiting for the pages.
            None => {
                let pages = hold(&s.pages);
                crate::pages::plain(&mut Held(self.0), lba, into) && {
                    pages.lay_over(lba, into);
                    true
                }
            }
        };
        match look {
            Look::Here => true,
            Look::Past(over) => plain(into, over),
            Look::Missing(m) => {
                let mut all = Vec::new();
                let whole = all.try_reserve_exact(m.bytes()).is_ok() && {
                    // At most `pages::LONG` and two pages.
                    all.resize(m.bytes(), 0u8);
                    Raw(self.0).read(m.sector(), &mut all)
                };
                let (brought, over) = {
                    let mut pages = hold(&s.pages);
                    let brought = pages.bring(m, whole.then_some(&all[..]), lba, into);
                    (brought, if brought { None } else { pages.over(lba, into.len()) })
                };
                // Its very end, or no memory: just what was asked for.
                brought || plain(into, over)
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
            return write_owed(s, Which::All, &mut Taken::new(self.0)) && Raw(self.0).write(lba, from) && {
                hold(&s.pages).forget(lba, from.len().div_ceil(SECTOR) as u64);
                true
            };
        }
        if map && hold(&s.journal).is_none() {
            // What it speaks of first, and then this.
            let _writer = hold(&s.writer);
            let mut to = Taken::new(self.0);
            return write_owed(s, Which::Files, &mut to) && write_owed(s, Which::All, &mut to);
        }
        // Whoever is here has the volumes, and everybody waits for them. So
        // only when one operation alone is more than memory should hold; the
        // rest is for after it (`catch_up`).
        owed < OWED_WITHIN || {
            let _writer = hold(&s.writer);
            write_owed(s, Which::Files, &mut Taken::new(self.0))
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
        self.of().is_some() || device(self.0, |d| d.flush()).unwrap_or(false)
    }

    /// Before the next thing that says where files are, with what those
    /// who wait for a file of theirs have asked for.
    fn ahead(&mut self, lba: u64, count: u64) {
        if let Some(s) = self.of() {
            hold(&s.pages).want(lba, count);
        }
    }

    /// Without a journal what says that they are free is on the stick
    /// already: there is nothing to keep them back for.
    fn let_go(&mut self, lba: u64, count: u64) {
        if let Some(s) = self.of() {
            let later = hold(&s.journal).is_some();
            let mut pages = hold(&s.pages);
            pages.let_go(lba, count, later);
            s.note(&pages);
        }
    }

    fn held_back(&mut self) -> Vec<(u64, u64)> {
        self.of().map_or(Vec::new(), |s| hold(&s.pages).held_back())
    }

    fn block_size(&self) -> u32 {
        Raw(self.0).block() as u32
    }
}

/// What is owed, from the first block to the last: `which` of it. With the
/// writer's lock held.
fn write_owed(s: &Stick, which: Which, to: &mut Taken) -> bool {
    let mut from = 0;
    loop {
        let Some(batch) = hold(&s.pages).take(from, PIECE, which) else { return true };
        from = batch.sector + (batch.data.len() / SECTOR) as u64;
        let taken = to.write(batch.sector, &batch.data);
        hold(&s.pages).done(&batch, taken);
        s.writes.fetch_add(1, Ordering::Relaxed);
        s.bytes.fetch_add(batch.data.len() as u64, Ordering::Relaxed);
        if !taken {
            return false;
        }
    }
}

/// `which` of what is in files, and then `map`, which was taken when nobody
/// was in the middle of anything. With the writer's lock held.
///
/// `safe` is told once, and as soon as it is known, whether all of it will
/// be there after a power cut. That is when it is written down in the
/// journal, and not when every page of it is in its place too: the next
/// boot does that as well as this one (`journal::recover`), and whoever
/// waits has no reason to wait for it.
fn write_all(stick: usize, s: &Stick, map: Option<Vec<journal::Owed>>, which: Which, safe: &mut dyn FnMut(bool)) -> bool {
    let (began, bytes) = (crate::time::cycles(), s.bytes.load(Ordering::Relaxed));
    // The stick, for all of it: see `Taken`.
    let mut to = Taken::new(stick);
    let contents = write_owed(s, which, &mut to);
    let Some(map) = map else {
        safe(false);
        return false;
    };
    LAST[0].store(s.bytes.load(Ordering::Relaxed) - bytes, Ordering::Relaxed);
    LAST[1].store(map.len() as u64, Ordering::Relaxed);
    LAST[2].store(crate::time::ms_since(began), Ordering::Relaxed);
    let began = crate::time::cycles();
    let place = hold(&s.journal).clone();
    let mut said = false;
    let done = contents && match &place {
        _ if map.is_empty() => to.flush(),
        // What it speaks of is on the medium before it is.
        Some((place, id)) if map.len() <= journal::MOST => to.flush() && match journal::write_down(&mut to, place, *id, &map) {
            Ok(()) => {
                safe(true);
                said = true;
                LAST[3].store(crate::time::ms_since(began), Ordering::Relaxed);
                s.said.fetch_add(map.len() as u64, Ordering::Relaxed);
                s.goes.fetch_add(1, Ordering::Relaxed);
                s.bytes.fetch_add((map.len() * PAGE) as u64, Ordering::Relaxed);
                journal::finish(&mut to, place, *id, &map).is_ok()
            }
            Err(Failed::Refused) => false,
            Err(Failed::Another) => {
                // What is owed belongs to a stick that is not there any more.
                hold(&s.journal).take();
                hold(&s.pages).empty();
                crate::serial_println!("  {}: is another than it was; {} KiB for the old one are lost", Named(stick), map.len() * PAGE / 1024);
                safe(false);
                return false;
            }
        },
        _ => {
            s.without.fetch_add(1, Ordering::Relaxed);
            hold(&s.pages).done_map(&map, false);
            let done = write_owed(s, Which::All, &mut to) && to.flush();
            if done {
                hold(&s.pages).settled();
            }
            safe(done);
            return done;
        }
    };
    if !said {
        safe(done);
        LAST[3].store(crate::time::ms_since(began), Ordering::Relaxed);
    }
    LAST[4].store(crate::time::ms_since(began) - LAST[3].load(Ordering::Relaxed), Ordering::Relaxed);
    hold(&s.pages).done_map(&map, done);
    done
}

/// Whether there is a writer to ask and whoever asks can sleep meanwhile.
/// Before the threads, and with the machine ending, there is not.
fn can_ask() -> bool {
    WRITER.load(Ordering::Acquire) && crate::thread::may_give_up() && !crate::ending::begun()
}

/// Asleep until the writer says that `done` has reached `mine`.
fn wait(stick: usize, s: &Stick, done: &AtomicU64, mine: u64, into: &[AtomicU64; 3]) -> bool {
    crate::thread::wake(work());
    let began = crate::time::cycles();
    loop {
        crate::thread::arm(s.news());
        if done.load(Ordering::Acquire) >= mine {
            crate::thread::disarm();
            timed(into, began);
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

/// Everything written to a stick so far is on it when this returns. Not for
/// somebody who has the volumes.
///
/// The writer does it, and whoever asks sleeps meanwhile: all who asked
/// before one write began are served by it. Where there is no writer to ask
/// or no sleeping - before the threads, with the machine ending - it is done
/// here.
pub fn sync(stick: usize) -> bool {
    let Some(s) = OF.get(stick) else { return device(stick, |d| d.flush()).unwrap_or(false) };
    if !can_ask() {
        return sync_now(stick, s);
    }
    let mine = s.asked_all.fetch_add(1, Ordering::AcqRel) + 1;
    wait(stick, s, &s.done_all, mine, &WAITED)
}

/// What a file has in these blocks of a stick - runs of them, the first and
/// how many - is on it when this returns, and so is everything that says
/// where files are. What other files are owed is not waited for. Not for
/// somebody who has the volumes.
pub fn sync_file(stick: usize, runs: &[(u64, u64)]) -> bool {
    let Some(s) = OF.get(stick).filter(|_| Raw(stick).block() == SECTOR) else { return sync(stick) };
    if !can_ask() {
        return sync_now(stick, s);
    }
    {
        let mut pages = hold(&s.pages);
        for &(first, count) in runs {
            pages.want(first, count);
        }
    }
    // Marked, and then numbered: a writer that has seen the number finds
    // the marks.
    let mine = s.asked.fetch_add(1, Ordering::AcqRel) + 1;
    wait(stick, s, &s.done, mine, &WAITED_FILE)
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

/// What says where files are, as it is between two changes to them, to the
/// stick, and before it `which` of what is in files. `safe` as in
/// `write_all`.
fn commit(stick: usize, s: &Stick, which: Which, safe: &mut dyn FnMut(bool)) -> bool {
    let (_writer, map) = loop {
        // Between two operations, so that none of them goes by halves.
        let between = crate::vfs::between();
        if let Some(writer) = s.writer.try_lock() {
            break (writer, hold(&s.pages).take_map());
        }
        drop(between);
        drop(hold(&s.writer));
    };
    let done = write_all(stick, s, map, which, safe);
    s.note(&hold(&s.pages));
    done
}

/// Everything, by whoever calls.
fn sync_now(stick: usize, s: &Stick) -> bool {
    let began = crate::time::cycles();
    let done = commit(stick, s, Which::Files, &mut |_| {});
    timed(&WROTE, began);
    done
}

/// Those who asked for a file of theirs before this began have it when it
/// is over: their pages, and what says where files are. By the writer.
fn serve(stick: usize, s: &Stick) -> bool {
    let began = crate::time::cycles();
    let upto = s.asked.load(Ordering::Acquire);
    let done = commit(stick, s, Which::Wanted, &mut |took| {
        s.took.store(took, Ordering::Release);
        s.done.store(upto, Ordering::Release);
        crate::thread::wake(s.news());
    });
    s.served.store(crate::time::cycles(), Ordering::Relaxed);
    timed(&SERVED, began);
    let ms = crate::time::ms_since(began);
    if ms > 250 {
        let l = |n: usize| LAST[n].load(Ordering::Relaxed);
        crate::log_println!("  slow write: {} ms for those who asked for a file: {} KiB of files in {} ms, {} page(s) that say where files are written down in {} ms and put in their places in {} ms",
            ms, l(0) / 1024, l(2), l(1), l(3), l(4));
    }
    done
}

/// What may be left in files, in bytes, when a pass stops going round for
/// what was written while it wrote.
const LITTLE: usize = 512 << 10;

/// Everything that is owed, when a second has gone by or somebody asked for
/// all of it. By the writer.
///
/// What is in files first, a piece at a time with nothing held between two
/// of them, and whoever asks for a file of theirs meanwhile is served
/// before the next piece. Then what says where files are, with what was
/// written to files while this went on. So what a file's place is written
/// down after is that file's bytes, as long as nobody asks for another
/// (ARCHITECTURE.md, "What a power cut leaves").
fn pass(stick: usize, s: &Stick) -> bool {
    let began = crate::time::cycles();
    let all = s.asked_all.load(Ordering::Acquire);
    let mut took = true;
    // Whether a piece has gone out since the last write that was asked for:
    // programs that ask one behind the other are not to keep everything
    // else from the stick for as long as they do.
    let mut piece = true;
    'rounds: for _ in 0..4 {
        let mut from = 0;
        loop {
            if s.asked_for_a_file() && piece {
                rest(stick, s);
                serve(stick, s);
                piece = false;
            }
            // Unless somebody who asked for everything waits for this too.
            if !s.asked_for_all() {
                give_way(stick, || s.asked_for_a_file());
                if s.asked_for_a_file() && piece {
                    continue;
                }
            }
            piece = true;
            let _writer = hold(&s.writer);
            let Some(batch) = hold(&s.pages).take(from, PIECE, Which::Files) else { break };
            from = batch.sector + (batch.data.len() / SECTOR) as u64;
            let taken = Raw(stick).write(batch.sector, &batch.data);
            hold(&s.pages).done(&batch, taken);
            s.writes.fetch_add(1, Ordering::Relaxed);
            s.bytes.fetch_add(batch.data.len() as u64, Ordering::Relaxed);
            if !taken {
                took = false;
                break 'rounds;
            }
        }
        let pages = hold(&s.pages);
        if pages.size().1.saturating_sub(pages.maps() * PAGE) <= LITTLE {
            break;
        }
    }
    let upto = s.asked.load(Ordering::Acquire);
    let mut tell = |took: bool| {
        s.took.store(took, Ordering::Release);
        s.done.store(upto, Ordering::Release);
        s.done_all.store(all, Ordering::Release);
        crate::thread::wake(s.news());
    };
    let done = if took { commit(stick, s, Which::Files, &mut tell) } else { tell(false); false };
    s.served.store(crate::time::cycles(), Ordering::Relaxed);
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
        Found::Finished(n) => crate::serial_println!("  {}: the last boot was cut off in the middle of a change to its files; {} page(s) of it finished now", Named(stick), n),
        Found::Overtaken => crate::serial_println!("  {}: the last boot was cut off in the middle of a change to its files, and somebody has written to it since: left as it is", Named(stick)),
        Found::Refused => crate::serial_println!("  {}: its journal could not be read", Named(stick)),
    }
    matches!(found, Found::Finished(_)) && {
        hold(&s.pages).empty();
        true
    }
}

/// A place's disk was written past all of this and is another than what
/// was read of it: a volume was just made there (`settle::make`). Nothing
/// that was kept of it is kept, and it has no journal until it is given
/// one.
pub fn forget_all(place: usize) {
    let Some(s) = OF.get(place) else { return };
    let _writer = hold(&s.writer);
    hold(&s.journal).take();
    let mut pages = hold(&s.pages);
    pages.empty();
    s.note(&pages);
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
    // Every place that has one, and not only the first.
    OF.iter().enumerate().fold(false, |any, (i, s)| any | {
        let _between = crate::vfs::between();
        let writer = hold(&s.writer);
        let Some((place, id)) = hold(&s.journal).clone() else { return false };
        let contents = write_owed(s, Which::Files, &mut Taken::new(i));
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

/// Whether a stick has one: the partition's is its own matter.
pub fn stick_has_journal() -> bool {
    OF.iter().enumerate().any(|(i, s)| i != OWN && hold(&s.journal).is_some())
}

/// So that nobody but this writes to it, moves it or takes it away.
pub fn is_journal(path: &str) -> bool {
    let leaf = path.rsplit(['\\', '/']).next().unwrap_or(path);
    leaf.eq_ignore_ascii_case(journal::NAME) && has_journal()
}

/// How long the stick is left to those who read it between two writes that
/// were asked for, if anybody reads it.
///
/// A browser asks for its files to be safe some fourteen times a second,
/// and each asking was answered at once with a write and a flush of the
/// stick's own cache: 3,606 of them in one boot of the laptop, one behind
/// the other, the stick never free, and its programs waited 208 seconds
/// between them for a stick that was doing that (2026-12-31). Whoever asks
/// waits for a write that began after they asked, as before; the writes
/// were then this far apart always, so that each served more askers and
/// the stick read in between.
///
/// Now each of those writes is a file's own pages and what says where
/// files are, and a program that asks three times for one change to a
/// database waited three of these rests for nobody. So only while
/// somebody reads; with nobody reading, the next asking is answered when
/// the last is done with, and serves all who asked meanwhile.
const REST_MS: u64 = 150;

/// Whether the next write that was asked for may begin.
fn rested(stick: usize, s: &Stick) -> bool {
    crate::time::ms_since(s.served.load(Ordering::Relaxed)) >= REST_MS || !read(stick, true)
}

/// The stick is left to those who read it until then. Asleep a moment at a
/// time, and not for an asking to wake.
fn rest(stick: usize, s: &Stick) {
    while !rested(stick, s) {
        crate::thread::arm(crate::thread::Wait::Until(crate::time::cycles() + crate::time::ms(2)));
        crate::thread::sleep();
        crate::thread::disarm();
    }
}

extern "C" fn writer() -> ! {
    WRITER.store(true, Ordering::Release);
    // When everything is next written for nobody.
    let mut next = 0;
    loop {
        crate::thread::arm(work());
        if !OF.iter().any(|s| s.asked_for_a_file() || s.asked_for_all()) {
            crate::thread::sleep_until(next.max(crate::time::cycles() + crate::time::ms(1)));
        }
        crate::thread::disarm();
        let due = crate::time::cycles() >= next;
        for (i, s) in OF.iter().enumerate() {
            turn(i, s, due);
        }
        if due {
            keep();
            next = crate::time::cycles() + crate::time::ms(1000);
        }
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

/// One stick's turn with the writer: when somebody asks, and once a second
/// (`due`) for what nobody asked for.
fn turn(i: usize, s: &Stick, due: bool) {
    // Those who asked before this began are served by it.
    let (upto, all) = (s.asked.load(Ordering::Acquire), s.asked_all.load(Ordering::Acquire));
    let asked = s.asked_for_a_file() || s.asked_for_all();
    let took = if s.block.load(Ordering::Relaxed) == 0 {
        // Nobody has read or written it by way of here.
        !asked || sync_now(i, s)
    } else if i != OWN && hold(&crate::usb::STACK).get(i).is_none_or(|s| s.disk.is_none()) {
        s.block.store(0, Ordering::Relaxed);
        hold(&s.journal).take();
        let lost = {
            let mut pages = hold(&s.pages);
            let lost = pages.empty();
            s.note(&pages);
            lost
        };
        crate::log_println!("  {}: taken out with {} KiB still to be written to it", Named(i), lost / 1024);
        false
    } else {
        // Each of these tells whoever it served.
        let took = if s.asked_for_all() || due && hold(&s.pages).size().1 != 0 {
            pass(i, s)
        } else if s.asked_for_a_file() {
            rest(i, s);
            serve(i, s)
        } else {
            true
        };
        if !took {
            crate::log_println!("  {}: did not take what is to be written to it; again in a second", Named(i));
        }
        return;
    };
    if asked {
        s.took.store(took, Ordering::Release);
        s.done.store(upto, Ordering::Release);
        s.done_all.store(all, Ordering::Release);
        crate::thread::wake(s.news());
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

/// How much of each stick may be kept that the stick has too, from what the
/// machine has to spare just now: half of what is free and promised to
/// nobody, on top of what is kept already, and never more than half the
/// machine. Once a second, by the writer.
fn keep() {
    let spare = crate::vm::spare() as usize;
    let most = (crate::memory::frame_stats().1 as usize / PAGE / 2).max(KEPT / PAGE);
    for s in OF.iter() {
        let mut pages = hold(&s.pages);
        let (kept, owed) = pages.size();
        pages.keep_at_most(((kept - owed) / PAGE + spare / 2).clamp(KEPT / PAGE, most));
    }
}

/// Gives back memory that is kept of what the sticks have too: `pages`
/// pages, or what there are. How many.
///
/// For whoever needs memory and finds none (`vm.rs`, `memory.rs`), which
/// may be anybody, anywhere - the heap in the middle of growing, with
/// preemption held off. So no lock is waited for: pages that somebody has
/// just now are left for the next time.
pub fn give_back(pages: u64) -> u64 {
    let mut given = 0;
    for s in OF.iter() {
        if given >= pages {
            break;
        }
        if let Some(mut kept) = s.pages.try_lock() {
            given += kept.give_back((pages - given) as usize, KEPT / PAGE) as u64;
        }
    }
    given
}

/// For each stick: bytes it may keep that the stick has too, and pages that
/// were owed something and were let go of before it was written.
pub fn keeps() -> alloc::vec::Vec<(usize, u64)> {
    OF.iter().map(|s| {
        let p = hold(&s.pages);
        (p.most() * PAGE, p.dropped)
    }).collect()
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
