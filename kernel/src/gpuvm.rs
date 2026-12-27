//! The address space a graphics card sees.
//!
//! ## Why a second address space exists at all
//!
//! A graphics card has its own memory management unit and its own page
//! tables. The same physical page therefore has two addresses that
//! have nothing to do with each other: the one the processor reaches it
//! through, and the one the card does. A command buffer the card
//! executes contains *card* addresses. Hand it a processor address and
//! it will read whatever happens to live at that number in its own
//! space, which is usually nothing and occasionally something worse.
//!
//! That is the single most common way a first graphics driver fails,
//! and it fails silently: every pointer looks reasonable, every write
//! lands somewhere, and the screen shows noise.
//!
//! So addresses for the card are allocated here, separately and
//! deliberately, and a buffer carries both of its addresses together
//! rather than leaving the pairing to whoever remembers.
//!
//! ## What this is and is not
//!
//! It is the bookkeeping: which parts of the card's address space are
//! spoken for, what backs each one, and what the card's address for a
//! given allocation is. All of that is device-independent, which is why
//! it is here and not in a file named after a vendor.
//!
//! It is not the page tables. Writing an entry that makes the card's
//! unit resolve `0x200000` to a particular physical page is a format
//! question with a different answer per generation, and it belongs with
//! the device. This decides *what* the mapping should be; the device
//! code makes the hardware believe it.
//!
//! ## Why a first-fit allocator and not something cleverer
//!
//! Because a graphics driver makes a few hundred allocations, not a few
//! million, and because the thing that matters here is being able to
//! say exactly which ranges are taken and why. A buddy allocator would
//! be faster and would make the state harder to print, and printing the
//! state is how the first hundred bugs get found.

use alloc::vec::Vec;

/// Where memory backing an allocation lives.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Placement {
    /// The card's own memory. Fast for the card, reached by the
    /// processor only through an aperture, and on an integrated
    /// adapter it is a carve-out of system memory anyway.
    Device,
    /// System memory the card reaches across the bus. Slower for the
    /// card, directly addressable by the processor, and the only
    /// option for anything the processor writes often.
    System,
}

impl Placement {
    pub fn name(self) -> &'static str {
        match self {
            Placement::Device => "device",
            Placement::System => "system",
        }
    }
}

/// One allocation in the card's address space.
pub struct Area {
    /// The address the card uses. What goes in a command buffer.
    pub gpu: u64,
    /// How much was reserved, which is the request rounded up to whole
    /// pages.
    pub bytes: u64,
    pub placement: Placement,
    /// The physical pages behind it, in order. Empty until something
    /// backs it - reserving an address range and backing it are two
    /// acts, and a driver does the first long before the second for
    /// anything it wants at a fixed address.
    pub pages: Vec<u64>,
    /// What this is for, carried so the state can be printed in terms
    /// a person recognises rather than as a list of numbers.
    pub what: &'static str,
}

impl Area {
    pub fn end(&self) -> u64 {
        self.gpu + self.bytes
    }

    /// Whether every page of it is backed.
    pub fn backed(&self) -> bool {
        !self.pages.is_empty() && self.pages.len() as u64 == self.bytes / PAGE
    }
}

/// The page size the card's unit works in.
///
/// Four kilobytes is the smallest every generation supports. Larger
/// pages matter a great deal for performance - a card walking a page
/// table for every four kilobytes of a framebuffer spends real time on
/// it - but correctness first, and the allocator does not need to know
/// about them to leave room for them: an allocation aligned to two
/// megabytes can be mapped with large pages later without moving.
pub const PAGE: u64 = 4096;

/// The card's address space, and what is spoken for in it.
pub struct Space {
    /// The first address handed out. Not zero: an address of zero is
    /// indistinguishable from a forgotten field, and a card that reads
    /// a command buffer from address zero because a structure was left
    /// uninitialised is a very hard morning.
    pub base: u64,
    pub limit: u64,
    taken: Vec<Area>,
    /// How many requests could not be met, kept because an allocator
    /// that silently fails is worse than one that noisily does.
    pub refused: u64,
}

impl Space {
    /// A space over `[base, limit)`.
    pub fn new(base: u64, limit: u64) -> Space {
        Space { base, limit, taken: Vec::new(), refused: 0 }
    }

    pub fn areas(&self) -> &[Area] {
        &self.taken
    }

    /// How much is spoken for, and how much of the space that is.
    pub fn used(&self) -> u64 {
        self.taken.iter().map(|a| a.bytes).sum()
    }

    /// The largest run still free, which is the only number that says
    /// whether the next big request will succeed.
    pub fn largest_gap(&self) -> u64 {
        let mut best = 0u64;
        let mut at = self.base;
        for a in &self.taken {
            best = best.max(a.gpu.saturating_sub(at));
            at = a.end();
        }
        best.max(self.limit.saturating_sub(at))
    }

    /// Reserve a range for the card, aligned.
    ///
    /// First fit, over a list kept in address order. Alignment is a
    /// request rather than a property of the allocator because the
    /// reasons differ: a page table wants its own alignment, a
    /// framebuffer wants enough to be mapped with large pages, and a
    /// ring wants only its own size.
    pub fn reserve(&mut self, bytes: u64, align: u64, what: &'static str) -> Option<u64> {
        if bytes == 0 {
            return None;
        }
        let align = align.max(PAGE);
        if !align.is_power_of_two() {
            return None;
        }
        let bytes = bytes.div_ceil(PAGE) * PAGE;

        // Walk the gaps in order, including the one before the first
        // allocation and the one after the last.
        let mut at = self.base;
        for i in 0..=self.taken.len() {
            let ceiling = if i < self.taken.len() { self.taken[i].gpu } else { self.limit };
            let start = at.div_ceil(align) * align;
            if start.checked_add(bytes).map_or(false, |e| e <= ceiling) {
                self.taken.insert(i, Area {
                    gpu: start,
                    bytes,
                    placement: Placement::System,
                    pages: Vec::new(),
                    what,
                });
                return Some(start);
            }
            if i < self.taken.len() {
                at = self.taken[i].end();
            }
        }
        self.refused += 1;
        None
    }

    /// Give a reserved range physical pages, and say where they are.
    ///
    /// Separate from reserving because the two fail for different
    /// reasons and at different times: an address range can be reserved
    /// when there is no memory to be had, and memory can be found for a
    /// range that was never reserved. Keeping them apart means a driver
    /// can lay out its address space once and populate it as it goes,
    /// which is what every real one does.
    pub fn back(&mut self, gpu: u64, pages: Vec<u64>, placement: Placement) -> bool {
        let want = match self.taken.iter().position(|a| a.gpu == gpu) {
            Some(i) => i,
            None => return false,
        };
        if pages.len() as u64 != self.taken[want].bytes / PAGE {
            return false;
        }
        // Every page has to be page-aligned, because a page table entry
        // has nowhere to put the low bits and would silently drop them.
        if pages.iter().any(|p| p % PAGE != 0) {
            return false;
        }
        self.taken[want].pages = pages;
        self.taken[want].placement = placement;
        true
    }

    /// Exactly `[at, at + bytes)`, if it is all free.
    pub fn reserve_at(&mut self, at: u64, bytes: u64, what: &'static str) -> Option<u64> {
        let end = at.checked_add(bytes)?;
        if bytes == 0 || at < self.base || end > self.limit || at % PAGE != 0 || bytes % PAGE != 0 {
            return None;
        }
        let i = self.taken.iter().position(|a| a.gpu >= at).unwrap_or(self.taken.len());
        let clear_before = i == 0 || self.taken[i - 1].gpu + self.taken[i - 1].bytes <= at;
        let clear_after = i == self.taken.len() || self.taken[i].gpu >= end;
        if !(clear_before && clear_after) {
            return None;
        }
        self.taken.insert(i, Area { gpu: at, bytes, placement: Placement::System, pages: Vec::new(), what });
        Some(at)
    }

    /// The free ranges between what is reserved, (start, bytes), in
    /// address order.
    pub fn gaps(&self) -> Vec<(u64, u64)> {
        let mut out = Vec::new();
        let mut at = self.base;
        for a in self.taken.iter() {
            if a.gpu > at {
                out.push((at, a.gpu - at));
            }
            at = at.max(a.gpu + a.bytes);
        }
        if self.limit > at {
            out.push((at, self.limit - at));
        }
        out
    }

    /// Release a range.
    ///
    /// # What this does not do
    /// It does not tell the card. A range released here while the card
    /// still has a page table entry for it is a range the card can
    /// still read and write, and handing those pages to something else
    /// is how a graphics driver corrupts memory it has no connection
    /// to. Unmapping and waiting for the card to be done with it come
    /// first; this is the bookkeeping that follows.
    pub fn release(&mut self, gpu: u64) -> Option<Area> {
        let i = self.taken.iter().position(|a| a.gpu == gpu)?;
        Some(self.taken.remove(i))
    }

    /// What the card would find at an address, if anything.
    ///
    /// The question a driver asks when a card reports a fault: it has
    /// an address and needs to know whose it is.
    pub fn whose(&self, gpu: u64) -> Option<&Area> {
        self.taken.iter().find(|a| gpu >= a.gpu && gpu < a.end())
    }

    /// Which physical page an address resolves to, which is what a page
    /// table entry has to be built from.
    pub fn resolve(&self, gpu: u64) -> Option<u64> {
        let a = self.whose(gpu)?;
        let into = gpu - a.gpu;
        let page = a.pages.get((into / PAGE) as usize)?;
        Some(page + (into % PAGE))
    }
}
