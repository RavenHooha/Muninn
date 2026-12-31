//! A disk's blocks in memory: read once, and written a little later.
//!
//! The logic alone, with no lock and no disk of its own, so that
//! `tools/fatcheck` can run it on this computer against one that is a
//! vector. `stick.rs` gives it a USB stick.
//!
//! In pages of 4 KiB, each knowing which of its eight sectors it has and
//! which of them the disk does not have yet. A write goes into the page and
//! is done; `take` hands out what is to be written, as many pages in a row
//! as there are, for somebody to write with nothing held, and `done` says
//! how that went. A page changed again meanwhile is written again.

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::vec::Vec;
use crate::journal::Owed;

pub const SECTOR: usize = 512;
pub const PAGE: usize = 4096;
const PER: u64 = (PAGE / SECTOR) as u64;
/// Reads longer than this go to the disk without leaving a copy: a program
/// of two hundred megabytes would push everything else out.
pub const LONG: usize = 128 << 10;

pub trait Dev {
    fn read(&mut self, sector: u64, into: &mut [u8]) -> bool;
    fn write(&mut self, sector: u64, from: &[u8]) -> bool;
    /// Everything it said it had taken is on the medium.
    fn flush(&mut self) -> bool;
}

/// A page's bytes, on a boundary of their own size. Asked for like that,
/// the kernel gives one frame of the machine's memory and takes it back as
/// one (`heap.rs`): there may be a million of these, coming and going, and
/// its list of what is free is walked from the start.
#[repr(C, align(4096))]
struct Sheet([u8; PAGE]);

struct Bytes(Box<[Sheet]>);

impl Bytes {
    /// A page of zeroes. None when there is no memory for it.
    fn new() -> Option<Bytes> {
        let mut one = Vec::new();
        one.try_reserve_exact(1).ok()?;
        one.push(Sheet([0; PAGE]));
        Some(Bytes(one.into_boxed_slice()))
    }
}

impl core::ops::Deref for Bytes {
    type Target = [u8; PAGE];
    fn deref(&self) -> &[u8; PAGE] {
        &self.0[0].0
    }
}

impl core::ops::DerefMut for Bytes {
    fn deref_mut(&mut self) -> &mut [u8; PAGE] {
        &mut self.0[0].0
    }
}

struct Page {
    data: Bytes,
    /// Sectors that are here, and those the disk does not have.
    here: u8,
    owed: u8,
    /// What is being written now, by whoever `take` gave it to.
    flying: u8,
    used: u64,
    /// Has something that says where files are, and does not go to the disk
    /// but with all that belongs with it (`journal.rs`).
    map: bool,
    /// Of the owed sectors in `known`, the sum of what the disk has.
    known: u8,
    before: [u32; PER as usize],
    /// How many are reading it from the disk just now, with nothing held:
    /// it stays until they are back.
    reading: u16,
    /// Somebody wrote to the disk past this while it was being read: what
    /// the readers bring is not kept.
    spoiled: bool,
    /// Nobody has read or written it as anything but what is in a file.
    /// These are let go of first. A browser reads hundreds of megabytes of
    /// its own files as it starts, and that pushed out the directories and
    /// the table: whoever then looked up a name went to the stick for it,
    /// with everybody who wanted to change a file waiting behind, and
    /// everybody else behind them (2026-12-30).
    file: bool,
}

/// Which of what is owed `take` gives out.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Which {
    /// What is in files.
    Files,
    /// Of that, only what is to be on the disk before the next thing that
    /// says where files are (`want`).
    Wanted,
    /// Everything, and what says where files are with it.
    All,
}

/// What `look` found.
pub enum Look {
    /// All of it, and it is copied.
    Here,
    /// Not to be kept: read with `plain`, and then this laid over it. None
    /// when there was no memory for it.
    Past(Option<Over>),
    /// These pages are to be read whole, with nothing held, and then `bring`.
    Missing(Missing),
}

/// What of a range is here and the disk did not have, at one moment: laid
/// over what the disk says of the range after that moment, it is what the
/// range was then, or has been since.
///
/// A long read used to be read again if anything at all had reached the
/// disk meanwhile, four times, and then once more with the pages held and
/// everybody waiting. That was seldom while the writer wrote once a second
/// and is always now that it writes whenever it may.
pub struct Over {
    /// Each sector: how far it is from the first of the range, in sectors,
    /// and what was in it.
    sectors: Vec<(u32, [u8; SECTOR])>,
}

impl Over {
    pub fn lay(&self, into: &mut [u8]) {
        for (at, data) in &self.sectors {
            let at = *at as usize * SECTOR;
            if at < into.len() {
                let len = SECTOR.min(into.len() - at);
                into[at..at + len].copy_from_slice(&data[..len]);
            }
        }
    }
}

pub struct Missing {
    first: u64,
    pages: usize,
    epoch: u64,
}

impl Missing {
    pub fn sector(&self) -> u64 {
        self.first * PER
    }
    pub fn bytes(&self) -> usize {
        self.pages * PAGE
    }
}

/// Whole sectors and a last one in part, from the disk as it is.
pub fn plain(dev: &mut impl Dev, sector: u64, into: &mut [u8]) -> bool {
    let tail = into.len() % SECTOR;
    let len = into.len();
    if len > tail && !dev.read(sector, &mut into[..len - tail]) {
        return false;
    }
    if tail != 0 {
        let mut one = [0u8; SECTOR];
        if !dev.read(sector + (len / SECTOR) as u64, &mut one) {
            return false;
        }
        into[len - tail..].copy_from_slice(&one[..tail]);
    }
    true
}

pub struct Pages {
    pages: BTreeMap<u64, Page>,
    owed: BTreeSet<u64>,
    /// Those of them that somebody waits for, or that take the place of
    /// something that was there: what is in files, and to be on the disk
    /// before the next thing that says where files are.
    wanted: BTreeSet<u64>,
    /// Sectors that were a file's and were let go of since what says where
    /// files are was last taken (`take_map`); and those from before that,
    /// until the disk has what says so. Not to be given to another file
    /// meanwhile: runs, the first and how many.
    freed: Vec<(u64, u64)>,
    settling: Vec<(u64, u64)>,
    maps: usize,
    clock: u64,
    /// The most pages it keeps that the disk has as well.
    most: usize,
    pub hits: u64,
    pub misses: u64,
    /// Pages that were owed something and were let go of first (`let_go`).
    pub dropped: u64,
    /// Which disk's these are: one more each time it is emptied.
    epoch: u64,
}

/// Something `take` gave out: the first sector, what is to be there, and
/// which pages with which sectors.
pub struct Batch {
    pub sector: u64,
    pub data: Vec<u8>,
    pages: Vec<(u64, u8, bool)>,
}

fn bits(from: u64, to: u64) -> u8 {
    // From one to eight of them.
    (((1u16 << (to - from)) - 1) << from) as u8
}

/// Each page a run of sectors touches: its number, and from which sector of
/// it to which.
fn parts(sector: u64, count: u64) -> impl Iterator<Item = (u64, u64, u64)> {
    let end = sector + count;
    (sector / PER..end.div_ceil(PER)).map(move |p| (p, sector.max(p * PER) - p * PER, end.min((p + 1) * PER) - p * PER))
}

impl Pages {
    pub const fn new(most: usize) -> Pages {
        Pages { pages: BTreeMap::new(), owed: BTreeSet::new(), wanted: BTreeSet::new(), freed: Vec::new(), settling: Vec::new(), maps: 0, clock: 0, most, hits: 0, misses: 0, dropped: 0, epoch: 0 }
    }

    /// Nothing is here any more: the disk is another, or is not what it was.
    /// How many bytes were owed to the old one.
    pub fn empty(&mut self) -> usize {
        let owed = self.size().1;
        *self = Pages { epoch: self.epoch + 1, hits: self.hits, misses: self.misses, dropped: self.dropped, ..Pages::new(self.most) };
        owed
    }

    /// Bytes of pages that are here, and of those with something the disk
    /// does not have.
    pub fn size(&self) -> (usize, usize) {
        (self.pages.len() * PAGE, self.owed.len() * PAGE)
    }

    /// How many pages are owed that say where files are.
    pub fn maps(&self) -> usize {
        self.maps
    }

    /// The most pages it keeps that the disk has as well, from now on.
    pub fn keep_at_most(&mut self, most: usize) {
        self.most = most;
    }

    pub fn most(&self) -> usize {
        self.most
    }

    /// Lets go of `n` pages that the disk has as well, or of as many as
    /// there are, for somebody who needs the memory now and has none to
    /// make a list with. So not the longest unused, as `make_room` finds
    /// them, but the first there are: of what is in files, and then of
    /// what says where they are. And it keeps no more than it has left, or
    /// than `least` if that is more, until it is told that it may
    /// (`keep_at_most`). How many it let go of.
    pub fn give_back(&mut self, n: usize, least: usize) -> usize {
        let mut given = 0;
        for files in [true, false] {
            let mut from = 0;
            while given < n {
                let mut some = [0u64; 64];
                let mut found = 0;
                for (&at, p) in self.pages.range(from..) {
                    if p.owed == 0 && p.flying == 0 && p.reading == 0 && p.file == files {
                        some[found] = at;
                        found += 1;
                        if found == some.len() || given + found == n {
                            break;
                        }
                    }
                }
                let Some(&last) = some[..found].last() else { break };
                for at in &some[..found] {
                    self.pages.remove(at);
                }
                given += found;
                from = last + 1;
            }
        }
        self.most = self.most.min(self.pages.len().saturating_sub(self.owed.len()).max(least));
        given
    }

    /// What is owed of these sectors is to be on the disk before the next
    /// thing that says where files are: somebody has asked for their file
    /// to be safe, or these take the place of a file that was there. What
    /// says where files are is not marked: it goes with the rest of that.
    pub fn want(&mut self, sector: u64, count: u64) {
        let (first, last) = (sector / PER, (sector + count).div_ceil(PER));
        // Of what is owed and not of what the file has: a file of a
        // gigabyte has written a few pages of it.
        let Pages { owed, wanted, pages, .. } = self;
        wanted.extend(owed.range(first..last).copied().filter(|n| pages.get(n).is_some_and(|p| !p.map)));
    }

    /// These sectors were a file's and are nobody's now: what they are
    /// still owed is not written - a file made, written and removed within
    /// the second never reaches the disk. Nothing of what says where files
    /// are, and nothing that is on its way.
    ///
    /// `hold_back`, for a disk that writes what says where files are later:
    /// until that says these are free (`done_map`), a power cut brings
    /// their file back, so they are not to be another's yet (`held_back`).
    pub fn let_go(&mut self, sector: u64, count: u64, hold_back: bool) {
        for (n, a, b) in parts(sector, count) {
            let Some(p) = self.pages.get_mut(&n).filter(|p| !p.map && p.flying == 0 && p.owed & bits(a, b) != 0) else { continue };
            // What is here of them is not what the disk has, and will
            // not be.
            p.owed &= !bits(a, b);
            p.here &= !bits(a, b);
            self.dropped += 1;
            if p.owed == 0 {
                self.owed.remove(&n);
                self.wanted.remove(&n);
                if p.here == 0 && p.reading == 0 {
                    self.pages.remove(&n);
                }
            }
        }
        if hold_back && count != 0 {
            self.freed.push((sector, count));
        }
    }

    /// The sectors that were let go of and are not to be another file's
    /// yet.
    pub fn held_back(&self) -> Vec<(u64, u64)> {
        let mut all = Vec::new();
        if all.try_reserve_exact(self.freed.len() + self.settling.len()).is_ok() {
            all.extend_from_slice(&self.freed);
            all.extend_from_slice(&self.settling);
        }
        all
    }

    /// The disk has everything that says where files are, as it was when
    /// that was last taken, by another way than `done_map`.
    pub fn settled(&mut self) {
        self.settling.clear();
    }

    /// The page, there from now on. None when there is no memory for it.
    fn page(&mut self, n: u64) -> Option<&mut Page> {
        self.clock += 1;
        if !self.pages.contains_key(&n) {
            let data = Bytes::new()?;
            self.pages.insert(n, Page { data, here: 0, owed: 0, flying: 0, used: 0, map: false, known: 0, before: [0; PER as usize], reading: 0, spoiled: false, file: true });
        }
        let clock = self.clock;
        let p = self.pages.get_mut(&n)?;
        p.used = clock;
        Some(p)
    }

    /// Reads whole sectors, and a last one in part: for whoever has the
    /// disk to itself. Somebody who shares it does the three steps, and the
    /// disk's part with nothing held (`stick.rs`).
    pub fn read(&mut self, dev: &mut impl Dev, sector: u64, into: &mut [u8]) -> bool {
        match self.look(sector, into, false) {
            Look::Here => true,
            Look::Past(_) => plain(dev, sector, into) && {
                self.lay_over(sector, into);
                true
            },
            Look::Missing(m) => {
                let mut all = Vec::new();
                let whole = all.try_reserve_exact(m.bytes()).is_ok() && {
                    // At most `LONG` and two pages.
                    all.resize(m.bytes(), 0u8);
                    dev.read(m.sector(), &mut all)
                };
                // Its very end, or no memory: just what was asked for.
                self.bring(m, whole.then_some(&all[..]), sector, into) || plain(dev, sector, into) && {
                    self.lay_over(sector, into);
                    true
                }
            }
        }
    }

    /// The first step of a read: what is here is copied, and what is not is
    /// marked as being read, so that it is still here when they come back.
    /// `file` for what is in a file.
    pub fn look(&mut self, sector: u64, into: &mut [u8], file: bool) -> Look {
        if into.len() > LONG {
            return Look::Past(self.over(sector, into.len()));
        }
        let count = into.len().div_ceil(SECTOR) as u64;
        let have = |s: &Self, (n, from, to): (u64, u64, u64)| {
            s.pages.get(&n).is_some_and(|p| p.here & bits(from, to) == bits(from, to))
        };
        if parts(sector, count).all(|p| have(self, p)) {
            self.hits += 1;
            self.copy(sector, into, file);
            return Look::Here;
        }
        self.misses += 1;
        // Whole pages, all of them in one go: the disk takes as long for
        // one sector as for eight.
        let (first, last) = (sector / PER, (sector + count).div_ceil(PER));
        for n in first..last {
            match self.page(n) {
                Some(p) => {
                    p.reading += 1;
                    p.file &= file;
                }
                None => {
                    self.back(first, n);
                    return Look::Past(self.over(sector, into.len()));
                }
            }
        }
        Look::Missing(Missing { first, pages: (last - first) as usize, epoch: self.epoch })
    }

    /// Those who read pages `first..last` are back.
    fn back(&mut self, first: u64, last: u64) {
        for n in first..last {
            let Some(p) = self.pages.get_mut(&n) else { continue };
            p.reading = p.reading.saturating_sub(1);
            if p.reading == 0 {
                p.spoiled = false;
                if p.here == 0 && p.owed == 0 && p.flying == 0 {
                    self.pages.remove(&n);
                }
            }
        }
    }

    /// The last step: `all` is what the disk said of the pages `look` named,
    /// or None if it would not. What was written here meanwhile stays, and
    /// is what the reader gets. False if the reader has nothing.
    pub fn bring(&mut self, m: Missing, all: Option<&[u8]>, sector: u64, into: &mut [u8]) -> bool {
        let (first, last) = (m.first, m.first + m.pages as u64);
        // Emptied meanwhile: these are another disk's pages now.
        let same = m.epoch == self.epoch;
        let done = match all {
            Some(all) if all.len() == m.bytes() => {
                if same {
                    self.keep(first, all);
                }
                for (n, from, to) in parts(sector, into.len().div_ceil(SECTOR) as u64) {
                    let at = ((n * PER + from) - sector) as usize * SECTOR;
                    let len = ((to - from) as usize * SECTOR).min(into.len() - at);
                    let there = ((n - first) * PER + from) as usize * SECTOR;
                    match self.pages.get(&n).filter(|p| same && p.here & bits(from, to) == bits(from, to)) {
                        Some(p) => into[at..at + len].copy_from_slice(&p.data[from as usize * SECTOR..][..len]),
                        None => into[at..at + len].copy_from_slice(&all[there..there + len]),
                    }
                }
                true
            }
            _ => false,
        };
        if same {
            self.back(first, last);
            self.make_room();
        }
        done
    }

    /// What of `len` bytes from `sector` is here and the disk does not
    /// have, for somebody who is about to read them from the disk with
    /// nothing held. None when there is no memory for it.
    pub fn over(&self, sector: u64, len: usize) -> Option<Over> {
        let count = len.div_ceil(SECTOR) as u64;
        // Those of a page's sectors `from..to` that the disk does not have.
        let newer = |p: &Page, from: u64, to: u64| (p.owed | p.flying) & bits(from, to);
        let all: u32 = parts(sector, count).filter_map(|(n, from, to)| self.pages.get(&n).map(|p| newer(p, from, to).count_ones())).sum();
        let mut sectors = Vec::new();
        sectors.try_reserve_exact(all as usize).ok()?;
        for (n, from, to) in parts(sector, count) {
            let Some(p) = self.pages.get(&n) else { continue };
            let newer = newer(p, from, to);
            for s in (from..to).filter(|s| newer & 1 << s != 0) {
                let mut data = [0u8; SECTOR];
                data.copy_from_slice(&p.data[s as usize * SECTOR..][..SECTOR]);
                sectors.push((((n * PER + s) - sector) as u32, data));
            }
        }
        Some(Over { sectors })
    }

    /// Lays what of a range is here and the disk does not have over what
    /// the disk said: for whoever read it from the disk with this held.
    pub fn lay_over(&self, sector: u64, into: &mut [u8]) {
        for (n, from, to) in parts(sector, into.len().div_ceil(SECTOR) as u64) {
            let Some(p) = self.pages.get(&n) else { continue };
            for s in (from..to).filter(|s| (p.owed | p.flying) & 1 << s != 0) {
                let at = ((n * PER + s) - sector) as usize * SECTOR;
                let len = SECTOR.min(into.len() - at);
                into[at..at + len].copy_from_slice(&p.data[s as usize * SECTOR..][..len]);
            }
        }
    }

    fn copy(&mut self, sector: u64, into: &mut [u8], file: bool) {
        for (n, from, to) in parts(sector, into.len().div_ceil(SECTOR) as u64) {
            self.clock += 1;
            let clock = self.clock;
            let Some(p) = self.pages.get_mut(&n) else { continue };
            p.used = clock;
            p.file &= file;
            let at = ((n * PER + from) - sector) as usize * SECTOR;
            let len = ((to - from) as usize * SECTOR).min(into.len() - at);
            into[at..at + len].copy_from_slice(&p.data[from as usize * SECTOR..][..len]);
        }
    }

    /// Whole pages the disk has just said, but for what it does not know.
    fn keep(&mut self, first: u64, all: &[u8]) -> bool {
        for (i, from) in all.chunks_exact(PAGE).enumerate() {
            let Some(p) = self.page(first + i as u64) else { return false };
            if p.spoiled {
                continue;
            }
            for s in (0..PER as usize).filter(|s| p.here & 1 << s == 0) {
                p.data[s * SECTOR..][..SECTOR].copy_from_slice(&from[s * SECTOR..][..SECTOR]);
            }
            p.here = 0xFF;
        }
        true
    }

    /// Writes whole sectors, and a last one in part. False if that cannot
    /// be kept here, or if the disk could not say what the rest of a last
    /// one is: then nothing was changed. `map` for what says where files
    /// are, and not for what is in them.
    pub fn write(&mut self, dev: &mut impl Dev, sector: u64, from: &[u8], map: bool) -> bool {
        let count = from.len().div_ceil(SECTOR) as u64;
        let tail = from.len() % SECTOR;
        if tail != 0 && !self.read(dev, sector + count - 1, &mut [0u8; SECTOR]) {
            return false;
        }
        for (n, _, _) in parts(sector, count) {
            if self.page(n).is_none() {
                return false;
            }
        }
        if tail != 0 {
            let (n, s) = ((sector + count - 1) / PER, (sector + count - 1) % PER);
            // Read at the disk's very end, it was not kept.
            if self.pages.get(&n).is_none_or(|p| p.here & 1 << s == 0) {
                return false;
            }
        }
        for (n, a, b) in parts(sector, count) {
            let Some(p) = self.pages.get_mut(&n) else { return false };
            let at = ((n * PER + a) - sector) as usize * SECTOR;
            let len = ((b - a) as usize * SECTOR).min(from.len() - at);
            if map || p.map {
                for s in (a..b).filter(|s| !p.owed & p.here & 1 << s != 0) {
                    p.before[s as usize] = crate::journal::sum(&p.data[s as usize * SECTOR..][..SECTOR]);
                    p.known |= 1 << s;
                }
                self.maps += !p.map as usize;
                p.map = true;
                // It goes with what says where files are from now on.
                self.wanted.remove(&n);
            }
            p.file &= !map;
            p.data[a as usize * SECTOR..][..len].copy_from_slice(&from[at..at + len]);
            p.here |= bits(a, b);
            p.owed |= bits(a, b);
            self.owed.insert(n);
        }
        self.make_room();
        true
    }

    /// The next things to write, from sector `from` on, at most `most`
    /// bytes in one row. None when there is nothing from there on. `which`
    /// says what of: one who asked for a file gets that file's pages and
    /// not the neighbour's that lie in the same row.
    pub fn take(&mut self, from: u64, most: usize, which: Which) -> Option<Batch> {
        let all = which == Which::All;
        let among = if which == Which::Wanted { &self.wanted } else { &self.owed };
        // One that is being written is somebody's already.
        let first = among.range(from / PER..).copied().find(|n| self.pages.get(n).is_some_and(|p| p.flying == 0 && (all || !p.map)))?;
        let mut out = Batch { sector: 0, data: Vec::new(), pages: Vec::new() };
        out.data.try_reserve_exact(most.max(PAGE)).ok()?;
        for n in first.. {
            if which == Which::Wanted && !self.wanted.contains(&n) {
                break;
            }
            let Some(p) = self.pages.get_mut(&n).filter(|p| p.owed != 0 && p.flying == 0 && (all || !p.map)) else { break };
            // From its first owed sector to its last, if what lies between
            // is here too; and all of it when it is.
            let (a, b) = if p.here == 0xFF {
                (0, PER)
            } else {
                let a = p.owed.trailing_zeros() as u64;
                let mut b = a;
                while b < PER && p.owed & 1 << b != 0 {
                    b += 1;
                }
                (a, b)
            };
            if out.pages.is_empty() {
                out.sector = n * PER + a;
            } else if a != 0 || out.data.len() + PAGE > most {
                break;
            }
            out.data.extend_from_slice(&p.data[a as usize * SECTOR..b as usize * SECTOR]);
            p.flying = bits(a, b);
            p.owed &= !p.flying;
            out.pages.push((n, p.flying, p.map));
            p.known &= !p.flying;
            if p.owed == 0 {
                self.owed.remove(&n);
                self.wanted.remove(&n);
                self.maps -= p.map as usize;
                p.map = false;
            }
            if b != PER {
                break;
            }
        }
        Some(out)
    }

    /// Everything owed that says where files are, for `journal::commit`: a
    /// copy, by number. Nobody may be in the middle of changing a file. None
    /// when there is no memory for it.
    pub fn take_map(&mut self) -> Option<Vec<Owed>> {
        let mut out = Vec::new();
        out.try_reserve_exact(self.owed.iter().filter(|n| self.pages.get(n).is_some_and(|p| p.map)).count()).ok()?;
        for &n in &self.owed {
            let Some(p) = self.pages.get(&n).filter(|p| p.map && p.flying == 0) else { continue };
            let mut data = Vec::new();
            data.try_reserve_exact(PAGE).ok()?;
            data.extend_from_slice(&p.data[..]);
            out.push(Owed { page: n, sectors: p.owed, data: data.into_boxed_slice().try_into().ok()?, known: p.known, before: p.before });
        }
        for o in &out {
            self.owed.remove(&o.page);
            self.wanted.remove(&o.page);
            if let Some(p) = self.pages.get_mut(&o.page) {
                (p.flying, p.owed, p.known, p.map) = (p.owed, 0, 0, false);
                self.maps -= 1;
            }
        }
        // What was let go of up to here is free once this is on the disk.
        self.settling.append(&mut self.freed);
        Some(out)
    }

    /// Whether the disk took them.
    pub fn done_map(&mut self, all: &[Owed], taken: bool) {
        if taken {
            self.settling.clear();
        }
        for o in all {
            let Some(p) = self.pages.get_mut(&o.page) else { continue };
            p.flying = 0;
            if !taken {
                p.owed |= o.sectors;
                // Of what was changed since, what the disk has is not known.
                p.known = 0;
                self.maps += !p.map as usize;
                p.map = true;
                self.owed.insert(o.page);
            }
        }
        self.make_room();
    }

    /// Whether the disk took it. If not, it is still owed - and wanted:
    /// somebody may have asked for their file while this was on its way,
    /// and found nothing of it owed.
    pub fn done(&mut self, batch: &Batch, taken: bool) {
        for &(n, what, map) in &batch.pages {
            let Some(p) = self.pages.get_mut(&n) else { continue };
            p.flying = 0;
            if !taken {
                p.owed |= what;
                p.known &= !what;
                self.maps += (map && !p.map) as usize;
                p.map |= map;
                self.owed.insert(n);
                if !p.map {
                    self.wanted.insert(n);
                }
            }
        }
        self.make_room();
    }

    /// Somebody wrote to the disk past this: what is here of it is old.
    pub fn forget(&mut self, sector: u64, count: u64) {
        for (n, _, _) in parts(sector, count) {
            match self.pages.get_mut(&n) {
                Some(p) if p.owed != 0 || p.flying != 0 => {}
                // Somebody is reading it, and brings what the disk had.
                Some(p) if p.reading != 0 => (p.here, p.spoiled) = (0, true),
                Some(_) => drop(self.pages.remove(&n)),
                None => {}
            }
        }
    }

    /// Lets go of what was used longest ago, once there is an eighth too
    /// much, of what the disk has as well.
    fn make_room(&mut self) {
        if self.pages.len() - self.owed.len() <= self.most + self.most / 8 {
            return;
        }
        // What is in files before what says where they are, and of each
        // the longest unused first.
        let mut old: Vec<((bool, u64), u64)> = Vec::new();
        if old.try_reserve_exact(self.pages.len()).is_err() {
            return;
        }
        old.extend(self.pages.iter().filter(|(_, p)| p.owed == 0 && p.flying == 0 && p.reading == 0).map(|(&n, p)| ((!p.file, p.used), n)));
        let extra = old.len().saturating_sub(self.most);
        if extra == 0 {
            return;
        }
        old.select_nth_unstable(extra - 1);
        for &(_, n) in &old[..extra] {
            self.pages.remove(&n);
        }
    }

    /// For a check: a copy of each page the disk is said to have, and which
    /// sectors of it are here. At most four thousand.
    pub fn everything(&self) -> Vec<(u64, u8, Vec<u8>)> {
        self.pages.iter().filter(|(_, p)| p.owed == 0 && p.flying == 0).take(4000)
            .map(|(&n, p)| (n, p.here, p.data.to_vec())).collect()
    }
}
