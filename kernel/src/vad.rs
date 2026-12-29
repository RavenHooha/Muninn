//! A process's address space as Windows describes it.
//!
//! Which ranges are reserved, which pages inside them are committed, and
//! with what protection - the bookkeeping behind `VirtualAlloc`,
//! `VirtualFree`, `VirtualProtect` and `VirtualQuery`, and nothing else.
//! No page tables and no frames: `vm.rs` owns those and asks this what a
//! page is supposed to be. Kept apart so that it can be tested on the
//! build machine (`tools/memcheck` builds this file as it is).
//!
//! The model is Windows' own. A *region* is one reservation: it starts on
//! a 64 KiB boundary, has a type (private memory or a mapped view), and
//! is given back whole or not at all. Inside it each page is either
//! reserved (an address and nothing else) or committed (memory, with a
//! protection). Pages with the same state and protection run together,
//! so a region is a short list of runs rather than a table of pages: a
//! four-gigabyte reservation with a few committed stretches is a handful
//! of entries.
//!
//! What a region is not is the frames behind it. A committed page has no
//! frame until it is first touched (see `vm.rs`); this file neither knows
//! nor cares whether it has been.
//!
//! Some of the slot is not this map's at all: the program's image, the
//! thread stacks, the libraries, the card's window. Those are *system*
//! ranges, laid out by the loader at fixed places. They are never handed
//! out here, and questions about them are answered from the page tables.

use alloc::collections::BTreeMap;
use alloc::vec::Vec;

pub const PAGE: u64 = 0x1000;
/// Where a reservation may start. Windows' allocation granularity.
pub const GRANULE: u64 = 0x1_0000;

pub const MEM_COMMIT: u32 = 0x1000;
pub const MEM_RESERVE: u32 = 0x2000;
pub const MEM_DECOMMIT: u32 = 0x4000;
pub const MEM_RELEASE: u32 = 0x8000;
pub const MEM_FREE: u32 = 0x1_0000;
pub const MEM_PRIVATE: u32 = 0x2_0000;
pub const MEM_MAPPED: u32 = 0x4_0000;
pub const MEM_RESET: u32 = 0x8_0000;
pub const MEM_TOP_DOWN: u32 = 0x10_0000;
pub const MEM_WRITE_WATCH: u32 = 0x20_0000;
pub const MEM_IMAGE: u32 = 0x100_0000;
pub const MEM_RESET_UNDO: u32 = 0x100_0000;
pub const MEM_LARGE_PAGES: u32 = 0x2000_0000;

pub const PAGE_NOACCESS: u32 = 0x01;
pub const PAGE_READONLY: u32 = 0x02;
pub const PAGE_READWRITE: u32 = 0x04;
pub const PAGE_WRITECOPY: u32 = 0x08;
pub const PAGE_EXECUTE: u32 = 0x10;
pub const PAGE_EXECUTE_READ: u32 = 0x20;
pub const PAGE_EXECUTE_READWRITE: u32 = 0x40;
pub const PAGE_EXECUTE_WRITECOPY: u32 = 0x80;
pub const PAGE_GUARD: u32 = 0x100;
pub const PAGE_NOCACHE: u32 = 0x200;
pub const PAGE_WRITECOMBINE: u32 = 0x400;

/// Why a request was refused, in the Win32 error the caller reports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// ERROR_INVALID_ADDRESS: the range is not where it would have to
    /// be - taken, not reserved, not committed, or not ours.
    InvalidAddress,
    /// ERROR_INVALID_PARAMETER: the request itself is malformed.
    InvalidParameter,
    /// ERROR_NOT_ENOUGH_MEMORY: no free range large enough.
    NoRoom,
}

impl Error {
    pub fn win32(self) -> u32 {
        match self {
            Error::InvalidAddress => 487,
            Error::InvalidParameter => 87,
            Error::NoRoom => 8,
        }
    }
}

/// One protection value as Windows spells it: exactly one base value,
/// optionally with the guard and caching modifiers, and the combinations
/// Windows refuses refused.
pub fn valid_protect(p: u32) -> bool {
    let base = p & 0xFF;
    let modifiers = p & !0xFF;
    if base.count_ones() != 1 {
        return false;
    }
    if modifiers & !(PAGE_GUARD | PAGE_NOCACHE | PAGE_WRITECOMBINE) != 0 {
        return false;
    }
    if base == PAGE_NOACCESS && modifiers != 0 {
        return false;
    }
    !(p & PAGE_NOCACHE != 0 && p & PAGE_WRITECOMBINE != 0)
}

/// Whether a page with this protection can be read. x86 cannot express
/// execute-only, so executable pages are readable too.
pub fn can_read(p: u32) -> bool {
    p & PAGE_GUARD == 0 && p & 0xFF != PAGE_NOACCESS && p & 0xFF != 0
}

pub fn can_write(p: u32) -> bool {
    p & PAGE_GUARD == 0
        && matches!(p & 0xFF, PAGE_READWRITE | PAGE_WRITECOPY | PAGE_EXECUTE_READWRITE
                    | PAGE_EXECUTE_WRITECOPY)
}

pub fn can_execute(p: u32) -> bool {
    p & PAGE_GUARD == 0
        && matches!(p & 0xFF, PAGE_EXECUTE | PAGE_EXECUTE_READ | PAGE_EXECUTE_READWRITE
                    | PAGE_EXECUTE_WRITECOPY)
}

fn page_down(a: u64) -> u64 {
    a & !(PAGE - 1)
}

fn up(a: u64, to: u64) -> Option<u64> {
    Some(a.checked_add(to - 1)? & !(to - 1))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Reserved,
    Committed,
}

/// Pages from `start` (an offset into the region) to the next run's
/// start, all in one state with one protection. Reserved runs carry a
/// protection of zero, which is what `VirtualQuery` reports for them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Run {
    start: u64,
    state: State,
    protect: u32,
}

/// One reservation.
pub struct Region {
    pub base: u64,
    pub size: u64,
    /// MEM_PRIVATE or MEM_MAPPED.
    pub kind: u32,
    /// The protection it was reserved with, which `VirtualQuery` reports
    /// as AllocationProtect.
    pub alloc_protect: u32,
    /// Reserved with MEM_WRITE_WATCH, so `GetWriteWatch` may ask.
    pub write_watch: bool,
    /// What a mapped view shows: a shared region's handle, or zero for a
    /// view whose pages are its own (a file read into it).
    pub section: u64,
    /// Ordered by start, the first at zero, together covering the region.
    runs: Vec<Run>,
}

impl Region {
    pub fn end(&self) -> u64 {
        self.base + self.size
    }

    /// The run holding an offset.
    fn run_index(&self, off: u64) -> usize {
        match self.runs.binary_search_by(|r| r.start.cmp(&off)) {
            Ok(i) => i,
            Err(i) => i - 1,
        }
    }

    fn run_end(&self, i: usize) -> u64 {
        self.runs.get(i + 1).map_or(self.size, |r| r.start)
    }

    /// What the page at an address is.
    pub fn page(&self, at: u64) -> (State, u32) {
        let r = self.runs[self.run_index(at - self.base)];
        (r.state, r.protect)
    }

    /// Makes a run start at `off`, splitting the one that holds it.
    /// Returns its index.
    fn split_at(&mut self, off: u64) -> usize {
        if off >= self.size {
            return self.runs.len();
        }
        let i = self.run_index(off);
        if self.runs[i].start == off {
            return i;
        }
        let r = self.runs[i];
        self.runs.insert(i + 1, Run { start: off, ..r });
        i + 1
    }

    /// Gives `[from, to)` - offsets, whole pages - one state and one
    /// protection, merging with neighbours that match.
    fn set(&mut self, from: u64, to: u64, state: State, protect: u32) {
        let protect = if state == State::Reserved { 0 } else { protect };
        let a = self.split_at(from);
        let b = self.split_at(to);
        self.runs.drain(a..b);
        self.runs.insert(a, Run { start: from, state, protect });
        if a + 1 < self.runs.len()
            && self.runs[a + 1].state == state
            && self.runs[a + 1].protect == protect
        {
            self.runs.remove(a + 1);
        }
        if a > 0 && self.runs[a - 1].state == state && self.runs[a - 1].protect == protect {
            self.runs.remove(a);
        }
    }

    /// The runs overlapping `[from, to)` - addresses - clipped to it, as
    /// (start, end, state, protect).
    pub fn runs_in(&self, from: u64, to: u64) -> impl Iterator<Item = (u64, u64, State, u32)> + '_ {
        let lo = from.max(self.base) - self.base;
        let hi = to.min(self.end()) - self.base;
        let first = if lo < hi { self.run_index(lo) } else { self.runs.len() };
        (first..self.runs.len()).map_while(move |i| {
            let s = self.runs[i].start.max(lo);
            if s >= hi {
                return None;
            }
            let e = self.run_end(i).min(hi);
            Some((self.base + s, self.base + e, self.runs[i].state, self.runs[i].protect))
        })
    }

    /// Committed pages in `[from, to)`.
    pub fn committed_in(&self, from: u64, to: u64) -> u64 {
        self.runs_in(from, to)
            .filter(|r| r.2 == State::Committed)
            .map(|r| (r.1 - r.0) / PAGE)
            .sum()
    }

    pub fn committed_pages(&self) -> u64 {
        self.committed_in(self.base, self.end())
    }

    /// How many runs it has, for tests and reports.
    pub fn run_count(&self) -> usize {
        self.runs.len()
    }
}

/// What `VirtualQuery` reports, as MEMORY_BASIC_INFORMATION has it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Info {
    pub base: u64,
    pub alloc_base: u64,
    pub alloc_protect: u32,
    pub size: u64,
    pub state: u32,
    pub protect: u32,
    pub kind: u32,
}

impl Info {
    /// As a MEMORY_BASIC_INFORMATION, the 64-bit layout.
    pub fn as_windows(&self) -> [u64; 6] {
        [
            self.base,
            self.alloc_base,
            self.alloc_protect as u64,
            self.size,
            self.state as u64 | (self.protect as u64) << 32,
            self.kind as u64,
        ]
    }
}

/// The answer to "what is at this address".
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Query {
    /// In a region, or in a free gap: answered here.
    Known(Info),
    /// In one of the loader's fixed ranges, `[start, end)`: answered from
    /// the page tables.
    System { start: u64, end: u64 },
    /// Not in the address space at all.
    Outside,
}

pub struct Space {
    regions: BTreeMap<u64, Region>,
    /// The loader's ranges, `[start, end)`, sorted and disjoint.
    system: Vec<(u64, u64)>,
    low: u64,
    high: u64,
    /// No free range starts below this. Raised as the bottom fills and
    /// lowered when something there is given back, so the first-fit
    /// search does not walk the whole map every time.
    hint: u64,
    /// Committed pages across every region, for the commit charge.
    committed: u64,
    /// Bytes held by regions.
    reserved: u64,
}

impl Space {
    /// The whole of `[low, high)`, less the system ranges.
    pub fn new(low: u64, high: u64, system: &[(u64, u64)]) -> Self {
        let mut s: Vec<(u64, u64)> = system
            .iter()
            .map(|&(a, b)| (a.max(low), b.min(high)))
            .filter(|(a, b)| a < b)
            .collect();
        s.sort();
        Space { regions: BTreeMap::new(), system: s, low, high, hint: low, committed: 0, reserved: 0 }
    }

    pub fn low(&self) -> u64 {
        self.low
    }

    pub fn high(&self) -> u64 {
        self.high
    }

    pub fn committed_pages(&self) -> u64 {
        self.committed
    }

    pub fn reserved_bytes(&self) -> u64 {
        self.reserved
    }

    pub fn region_count(&self) -> usize {
        self.regions.len()
    }

    /// Address space nobody has: neither a region nor the loader's.
    pub fn free_bytes(&self) -> u64 {
        let system: u64 = self.system.iter().map(|(a, b)| b - a).sum();
        (self.high - self.low) - system - self.reserved
    }

    pub fn region_at(&self, at: u64) -> Option<&Region> {
        self.regions.range(..=at).next_back().map(|(_, r)| r).filter(|r| at < r.end())
    }

    fn region_at_mut(&mut self, at: u64) -> Option<&mut Region> {
        self.regions.range_mut(..=at).next_back().map(|(_, r)| r).filter(|r| at < r.end())
    }

    pub fn system_at(&self, at: u64) -> Option<(u64, u64)> {
        self.system.iter().copied().find(|&(a, b)| at >= a && at < b)
    }

    pub fn regions(&self) -> impl Iterator<Item = &Region> {
        self.regions.values()
    }

    /// Where whatever holds `at` ends, or None if nothing does.
    fn occupied_until(&self, at: u64) -> Option<u64> {
        if let Some(r) = self.region_at(at) {
            return Some(r.end());
        }
        self.system_at(at).map(|(_, b)| b)
    }

    /// Where the free stretch that starts at `at` ends.
    fn free_until(&self, at: u64) -> u64 {
        let region = self.regions.range(at..).next().map_or(self.high, |(b, _)| *b);
        let system = self.system.iter().map(|s| s.0).filter(|&a| a > at).min().unwrap_or(self.high);
        region.min(system).min(self.high)
    }

    /// Where whatever holds the byte just below `end` starts.
    fn occupied_from(&self, end: u64) -> Option<u64> {
        let at = end - 1;
        if let Some(r) = self.region_at(at) {
            return Some(r.base);
        }
        self.system_at(at).map(|(a, _)| a)
    }

    /// Where the free stretch that ends at `end` starts.
    fn free_from(&self, end: u64) -> u64 {
        let region = self.regions.range(..end).next_back().map_or(self.low, |(_, r)| r.end());
        let system = self.system.iter().map(|s| s.1).filter(|&b| b <= end).max().unwrap_or(self.low);
        region.max(system).max(self.low)
    }

    /// The lowest free, 64 KiB-aligned range of `size` bytes - or the
    /// highest, for MEM_TOP_DOWN.
    fn find(&self, size: u64, top_down: bool) -> Option<u64> {
        if top_down {
            let mut at = self.high;
            while at > self.low {
                if let Some(s) = self.occupied_from(at) {
                    at = s;
                    continue;
                }
                let start = self.free_from(at);
                if at - start >= size {
                    let base = (at - size) & !(GRANULE - 1);
                    if base >= start {
                        return Some(base);
                    }
                }
                at = start;
            }
            None
        } else {
            let mut at = self.hint;
            while at < self.high {
                if let Some(e) = self.occupied_until(at) {
                    at = e;
                    continue;
                }
                let end = self.free_until(at);
                let base = up(at, GRANULE)?;
                if base.checked_add(size)? <= end {
                    return Some(base);
                }
                at = end;
            }
            None
        }
    }

    /// Whether every byte of `[from, to)` is free.
    fn is_free(&self, from: u64, to: u64) -> bool {
        self.occupied_until(from).is_none() && self.free_until(from) >= to
    }

    /// Reserves a range. `at` of None means anywhere; otherwise it is
    /// rounded down to the granularity and the range must be free.
    pub fn reserve(
        &mut self,
        at: Option<u64>,
        size: u64,
        top_down: bool,
        kind: u32,
        protect: u32,
        write_watch: bool,
        section: u64,
    ) -> Result<u64, Error> {
        if size == 0 {
            return Err(Error::InvalidParameter);
        }
        let (base, size) = match at {
            Some(a) => {
                let base = a & !(GRANULE - 1);
                let end = a.checked_add(size).and_then(|e| up(e, PAGE)).ok_or(Error::InvalidParameter)?;
                if base < self.low || end > self.high {
                    return Err(Error::InvalidAddress);
                }
                if !self.is_free(base, end) {
                    return Err(Error::InvalidAddress);
                }
                (base, end - base)
            }
            None => {
                let size = up(size, PAGE).ok_or(Error::InvalidParameter)?;
                if size > self.high - self.low {
                    return Err(Error::NoRoom);
                }
                (self.find(size, top_down).ok_or(Error::NoRoom)?, size)
            }
        };
        self.regions.insert(base, Region {
            base,
            size,
            kind,
            alloc_protect: protect,
            write_watch,
            section,
            runs: alloc::vec![Run { start: 0, state: State::Reserved, protect: 0 }],
        });
        self.reserved += size;
        self.advance_hint();
        Ok(base)
    }

    /// Moves the hint past whatever now starts at it: regions, the
    /// loader's ranges, and slivers too short to reach the next granule,
    /// which no reservation can ever start in.
    fn advance_hint(&mut self) {
        while self.hint < self.high {
            if let Some(e) = self.occupied_until(self.hint) {
                self.hint = e;
                continue;
            }
            let end = self.free_until(self.hint);
            match up(self.hint, GRANULE) {
                Some(b) if b < end => break,
                _ => self.hint = end,
            }
        }
    }

    /// The page-aligned span a request covers, checked to lie inside one
    /// region.
    fn span(&self, at: u64, size: u64) -> Result<(u64, u64), Error> {
        if size == 0 {
            return Err(Error::InvalidParameter);
        }
        let from = page_down(at);
        let to = at.checked_add(size).and_then(|e| up(e, PAGE)).ok_or(Error::InvalidParameter)?;
        let r = self.region_at(from).ok_or(Error::InvalidAddress)?;
        if to > r.end() {
            return Err(Error::InvalidAddress);
        }
        Ok((from, to))
    }

    /// Commits pages of a private region, with a protection. Pages that
    /// were committed already stay so, keep their contents, and take the
    /// new protection. Returns how many were newly committed.
    pub fn commit(&mut self, at: u64, size: u64, protect: u32) -> Result<u64, Error> {
        let (from, to) = self.span(at, size)?;
        let r = self.region_at_mut(from).ok_or(Error::InvalidAddress)?;
        if r.kind != MEM_PRIVATE {
            return Err(Error::InvalidAddress);
        }
        let had = r.committed_in(from, to);
        r.set(from - r.base, to - r.base, State::Committed, protect);
        let newly = (to - from) / PAGE - had;
        self.committed += newly;
        Ok(newly)
    }

    /// Commits the whole of a view at creation, as a mapping is: its
    /// pages exist for as long as it does.
    pub fn commit_view(&mut self, base: u64, protect: u32) -> Result<(), Error> {
        let r = self.regions.get_mut(&base).ok_or(Error::InvalidAddress)?;
        let size = r.size;
        let had = r.committed_pages();
        r.set(0, size, State::Committed, protect);
        self.committed += size / PAGE - had;
        Ok(())
    }

    /// Decommits pages of a private region. A size of zero with the
    /// region's base means all of it. Returns the stretches that were
    /// committed, which are what the caller has to unmap.
    pub fn decommit(&mut self, at: u64, size: u64) -> Result<Vec<(u64, u64)>, Error> {
        let (from, to) = if size == 0 {
            let r = self.region_at(at).ok_or(Error::InvalidAddress)?;
            if r.base != at {
                return Err(Error::InvalidParameter);
            }
            (r.base, r.end())
        } else {
            self.span(at, size)?
        };
        let r = self.region_at_mut(from).ok_or(Error::InvalidAddress)?;
        if r.kind != MEM_PRIVATE {
            return Err(Error::InvalidParameter);
        }
        let was: Vec<(u64, u64)> = r
            .runs_in(from, to)
            .filter(|x| x.2 == State::Committed)
            .map(|x| (x.0, x.1))
            .collect();
        r.set(from - r.base, to - r.base, State::Reserved, 0);
        let pages: u64 = was.iter().map(|(a, b)| (b - a) / PAGE).sum();
        self.committed -= pages;
        Ok(was)
    }

    fn remove(&mut self, base: u64) -> Region {
        let r = self.regions.remove(&base).expect("a region that is there");
        self.committed -= r.committed_pages();
        self.reserved -= r.size;
        if r.base < self.hint {
            self.hint = r.base;
        }
        r
    }

    /// Gives back a whole private region. Windows' rules: the size must
    /// be zero and the address the region's base.
    pub fn release(&mut self, at: u64, size: u64) -> Result<Region, Error> {
        if size != 0 {
            return Err(Error::InvalidParameter);
        }
        let r = self.region_at(at).ok_or(Error::InvalidAddress)?;
        if r.base != at || r.kind != MEM_PRIVATE {
            return Err(Error::InvalidParameter);
        }
        let base = r.base;
        Ok(self.remove(base))
    }

    /// Takes away the mapped view holding `at`.
    pub fn unmap_view(&mut self, at: u64) -> Result<Region, Error> {
        let r = self.region_at(at).ok_or(Error::InvalidAddress)?;
        if r.kind != MEM_MAPPED {
            return Err(Error::InvalidAddress);
        }
        let base = r.base;
        Ok(self.remove(base))
    }

    /// Changes the protection of committed pages, all inside one region.
    /// Returns the protection the first page had.
    pub fn protect(&mut self, at: u64, size: u64, protect: u32) -> Result<u32, Error> {
        let (from, to) = self.span(at, size)?;
        let r = self.region_at_mut(from).ok_or(Error::InvalidAddress)?;
        if r.committed_in(from, to) != (to - from) / PAGE {
            return Err(Error::InvalidAddress);
        }
        let old = r.page(from).1;
        r.set(from - r.base, to - r.base, State::Committed, protect);
        Ok(old)
    }

    /// A guard page has been touched: it stops being one.
    pub fn clear_guard(&mut self, at: u64) {
        let page = page_down(at);
        if let Some(r) = self.region_at_mut(page) {
            let (state, protect) = r.page(page);
            if state == State::Committed && protect & PAGE_GUARD != 0 {
                r.set(page - r.base, page - r.base + PAGE, state, protect & !PAGE_GUARD);
            }
        }
    }

    /// What a page is supposed to be, if a region holds it.
    pub fn lookup(&self, at: u64) -> Option<(State, u32, u32)> {
        let r = self.region_at(at)?;
        let (state, protect) = r.page(at);
        Some((state, protect, r.kind))
    }

    /// `VirtualQuery`.
    pub fn query(&self, at: u64) -> Query {
        if at < self.low || at >= self.high {
            return Query::Outside;
        }
        let page = page_down(at);
        if let Some(r) = self.region_at(page) {
            let off = page - r.base;
            let i = r.run_index(off);
            let run = r.runs[i];
            return Query::Known(Info {
                base: page,
                alloc_base: r.base,
                alloc_protect: r.alloc_protect,
                size: r.run_end(i) - off,
                state: if run.state == State::Committed { MEM_COMMIT } else { MEM_RESERVE },
                protect: run.protect,
                kind: r.kind,
            });
        }
        if let Some((start, end)) = self.system_at(page) {
            return Query::System { start, end };
        }
        Query::Known(Info {
            base: page,
            alloc_base: 0,
            alloc_protect: 0,
            size: self.free_until(page) - page,
            state: MEM_FREE,
            protect: PAGE_NOACCESS,
            kind: 0,
        })
    }
}

/// Ranges of pages carrying a value, `[start, end)` and disjoint: the
/// guard pages set on the loader's ranges, which have no region to keep
/// the mark in. Setting or clearing a range costs the ranges it touches,
/// not one step per page - a guard over a gigabyte of stack is one entry.
#[derive(Default)]
pub struct Ranges {
    map: BTreeMap<u64, (u64, u32)>,
}

impl Ranges {
    pub fn new() -> Self {
        Ranges { map: BTreeMap::new() }
    }

    /// The value at an address, if a range holds it.
    pub fn get(&self, at: u64) -> Option<u32> {
        self.map.range(..=at).next_back().filter(|(_, (end, _))| at < *end).map(|(_, (_, v))| *v)
    }

    /// Gives `[from, to)` a value, or none.
    pub fn set(&mut self, from: u64, to: u64, value: Option<u32>) {
        if from >= to {
            return;
        }
        // A range that starts before `from` and reaches into it is cut
        // at `from`, keeping what lies past `to`.
        if let Some((&s, &(e, v))) = self.map.range(..from).next_back() {
            if e > from {
                self.map.insert(s, (from, v));
                if e > to {
                    self.map.insert(to, (e, v));
                }
            }
        }
        // Ranges starting inside go, their tail past `to` kept.
        let inside: Vec<u64> = self.map.range(from..to).map(|(s, _)| *s).collect();
        for s in inside {
            let (e, v) = self.map.remove(&s).expect("listed");
            if e > to {
                self.map.insert(to, (e, v));
            }
        }
        if let Some(v) = value {
            self.map.insert(from, (to, v));
        }
    }

    /// Takes the value off one page, giving back what it was.
    pub fn take(&mut self, page: u64) -> Option<u32> {
        let v = self.get(page)?;
        self.set(page, page + PAGE, None);
        Some(v)
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }
}
