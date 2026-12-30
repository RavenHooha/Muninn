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

struct Page {
    data: Box<[u8; PAGE]>,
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
}

pub struct Pages {
    pages: BTreeMap<u64, Page>,
    owed: BTreeSet<u64>,
    maps: usize,
    clock: u64,
    /// The most pages it keeps that the disk has as well.
    most: usize,
    pub hits: u64,
    pub misses: u64,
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
        Pages { pages: BTreeMap::new(), owed: BTreeSet::new(), maps: 0, clock: 0, most, hits: 0, misses: 0 }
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

    /// The page, there from now on. None when there is no memory for it.
    fn page(&mut self, n: u64) -> Option<&mut Page> {
        self.clock += 1;
        if !self.pages.contains_key(&n) {
            let mut data = Vec::new();
            data.try_reserve_exact(PAGE).ok()?;
            data.resize(PAGE, 0u8);
            let data = data.into_boxed_slice().try_into().ok()?;
            self.pages.insert(n, Page { data, here: 0, owed: 0, flying: 0, used: 0, map: false, known: 0, before: [0; PER as usize] });
        }
        let clock = self.clock;
        let p = self.pages.get_mut(&n)?;
        p.used = clock;
        Some(p)
    }

    /// Reads whole sectors, and a last one in part.
    pub fn read(&mut self, dev: &mut impl Dev, sector: u64, into: &mut [u8]) -> bool {
        let count = into.len().div_ceil(SECTOR) as u64;
        if into.len() > LONG {
            // What the disk has, and over it what it does not have yet.
            return into.len() % SECTOR == 0 && dev.read(sector, into) && {
                self.lay_over(sector, into);
                true
            };
        }
        let have = |s: &Self, (n, from, to): (u64, u64, u64)| {
            s.pages.get(&n).is_some_and(|p| p.here & bits(from, to) == bits(from, to))
        };
        if parts(sector, count).all(|p| have(self, p)) {
            self.hits += 1;
        } else {
            self.misses += 1;
            // Whole pages, all of them in one go: the disk takes as long
            // for one sector as for eight.
            let (first, last) = (sector / PER, (sector + count).div_ceil(PER));
            let mut all = Vec::new();
            let bytes = (last - first) as usize * PAGE;
            let whole = all.try_reserve_exact(bytes).is_ok() && {
                // At most `LONG` and two pages.
                all.resize(bytes, 0u8);
                dev.read(first * PER, &mut all)
            };
            if !whole || !self.keep(first, &all) {
                // Its very end, or no memory: just what was asked for.
                let mut one = [0u8; SECTOR];
                let tail = into.len() % SECTOR;
                let len = into.len();
                if len > tail && !dev.read(sector, &mut into[..len - tail]) {
                    return false;
                }
                if tail != 0 {
                    if !dev.read(sector + count - 1, &mut one) {
                        return false;
                    }
                    into[len - tail..].copy_from_slice(&one[..tail]);
                }
                self.lay_over(sector, into);
                return true;
            }
        }
        self.copy(sector, into);
        self.make_room();
        true
    }

    /// Lays what of a range is here over what the disk said.
    fn lay_over(&self, sector: u64, into: &mut [u8]) {
        for (n, from, to) in parts(sector, into.len().div_ceil(SECTOR) as u64) {
            let Some(p) = self.pages.get(&n) else { continue };
            for s in (from..to).filter(|s| (p.owed | p.flying) & 1 << s != 0) {
                let at = ((n * PER + s) - sector) as usize * SECTOR;
                let len = SECTOR.min(into.len() - at);
                into[at..at + len].copy_from_slice(&p.data[s as usize * SECTOR..][..len]);
            }
        }
    }

    fn copy(&mut self, sector: u64, into: &mut [u8]) {
        for (n, from, to) in parts(sector, into.len().div_ceil(SECTOR) as u64) {
            self.clock += 1;
            let clock = self.clock;
            let Some(p) = self.pages.get_mut(&n) else { continue };
            p.used = clock;
            let at = ((n * PER + from) - sector) as usize * SECTOR;
            let len = ((to - from) as usize * SECTOR).min(into.len() - at);
            into[at..at + len].copy_from_slice(&p.data[from as usize * SECTOR..][..len]);
        }
    }

    /// Whole pages the disk has just said, but for what it does not know.
    fn keep(&mut self, first: u64, all: &[u8]) -> bool {
        for (i, from) in all.chunks_exact(PAGE).enumerate() {
            let Some(p) = self.page(first + i as u64) else { return false };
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
            }
            p.data[a as usize * SECTOR..][..len].copy_from_slice(&from[at..at + len]);
            p.here |= bits(a, b);
            p.owed |= bits(a, b);
            self.owed.insert(n);
        }
        self.make_room();
        true
    }

    /// The next things to write, from sector `from` on, at most `most`
    /// bytes in one row. None when there is nothing from there on. Not what
    /// says where files are, unless `all`.
    pub fn take(&mut self, from: u64, most: usize, all: bool) -> Option<Batch> {
        // One that is being written is somebody's already.
        let first = self.owed.range(from / PER..).copied().find(|n| self.pages.get(n).is_some_and(|p| p.flying == 0 && (all || !p.map)))?;
        let mut out = Batch { sector: 0, data: Vec::new(), pages: Vec::new() };
        out.data.try_reserve_exact(most.max(PAGE)).ok()?;
        for n in first.. {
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
            if let Some(p) = self.pages.get_mut(&o.page) {
                (p.flying, p.owed, p.known, p.map) = (p.owed, 0, 0, false);
                self.maps -= 1;
            }
        }
        Some(out)
    }

    /// Whether the disk took them.
    pub fn done_map(&mut self, all: &[Owed], taken: bool) {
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

    /// Whether the disk took it. If not, it is still owed.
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
            }
        }
        self.make_room();
    }

    /// Somebody wrote to the disk past this: what is here of it is old.
    pub fn forget(&mut self, sector: u64, count: u64) {
        for (n, _, _) in parts(sector, count) {
            if self.pages.get(&n).is_some_and(|p| p.owed == 0 && p.flying == 0) {
                self.pages.remove(&n);
            }
        }
    }

    /// Lets go of what was used longest ago, once there is an eighth too
    /// much, of what the disk has as well.
    fn make_room(&mut self) {
        if self.pages.len() - self.owed.len() <= self.most + self.most / 8 {
            return;
        }
        let mut old: Vec<(u64, u64)> = Vec::new();
        if old.try_reserve_exact(self.pages.len()).is_err() {
            return;
        }
        old.extend(self.pages.iter().filter(|(_, p)| p.owed == 0 && p.flying == 0).map(|(&n, p)| (p.used, n)));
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
