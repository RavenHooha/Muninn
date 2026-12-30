//! The page table format an NVIDIA card's memory unit walks.
//!
//! Written from NVIDIA's own register reference - `dev_mmu.ref.txt`
//! under `manuals/turing/tu104` in their published documentation,
//! which is MIT licensed. The definitions are `NV_MMU_VER2_PTE`,
//! `NV_MMU_VER2_PDE` and `NV_MMU_VER2_DUAL_PDE`, and the instance
//! block's `NV_RAMIN_USE_VER2_PT_FORMAT` says this is the format
//! Volta and later use. So this is a transcription of a specification
//! rather than anything inferred.
//!
//! ## Why the bit packing deserves its own checks
//!
//! Every field here is a shift and a mask, and every one of them is
//! wrong in the same silent way: the card reads an entry that parses,
//! resolves to the wrong page, and reads somebody else's memory. There
//! is no fault, no error bit and no symptom except that the picture is
//! wrong. So the encoders are checked against values worked out by
//! hand, which is the only way to find a one-bit error in a field that
//! nothing else ever prints.
//!
//! ## What is specified here and what is not
//!
//! The entry formats are complete. What the reference does **not**
//! state, and what is therefore absent from this file rather than
//! guessed at: how many levels the table has, and which page sizes
//! each level covers. The dual page directory entry carries separate
//! pointers for a big page and a small page, so the format clearly
//! supports two sizes at once, and the instance block's
//! `NV_RAMIN_BIG_PAGE_SIZE` says the big one is either 128 KiB (0) or
//! 64 KiB (1). The small one is 4 KiB, from the address shift. The
//! number of levels is not in that file and is not written down here
//! until it is read somewhere that says it.

/// Where a page lives, as the unit sees it. Values from the reference.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Aperture {
    /// The card's own memory.
    Video = 0,
    /// Another card's memory, across the link.
    Peer = 1,
    /// System memory, coherent with the processor's caches.
    SystemCoherent = 2,
    /// System memory, not coherent. Faster for the card and the
    /// driver's problem to flush.
    SystemNonCoherent = 3,
}

impl Aperture {
    /// The same aperture, numbered the way a *directory* entry
    /// numbers it.
    ///
    /// The two are not the same encoding, which is the kind of thing
    /// that is easy to read past. In a page table entry the values are
    /// video 0, peer 1, coherent 2, non-coherent 3. In a directory
    /// entry zero means *invalid*, so everything shifts: video becomes
    /// 1, and coherent and non-coherent happen to stay at 2 and 3.
    ///
    /// It only bites when page tables live in the card's own memory,
    /// which they eventually will. Peer has no directory encoding at
    /// all - a page table in another card's memory is not a thing -
    /// and is reported as invalid rather than silently becoming
    /// something else.
    pub fn in_directory(self) -> u64 {
        match self {
            Aperture::Video => 1,
            Aperture::Peer => 0,
            Aperture::SystemCoherent => 2,
            Aperture::SystemNonCoherent => 3,
        }
    }

    /// Whether a directory entry pointing at a table in this memory
    /// sets its VOL bit. The reference driver and nouveau both mark
    /// tables in host memory volatile - the card then rereads them
    /// rather than trusting its L2 - and leave video-memory tables
    /// cacheable. Ours are all in host memory today, so this is every
    /// entry; it exists as a function so the day tables move into the
    /// card's memory nothing has to remember this rule.
    pub fn volatile_bit(self) -> u64 {
        match self {
            Aperture::SystemCoherent | Aperture::SystemNonCoherent => 1,
            Aperture::Video | Aperture::Peer => 0,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Aperture::Video => "video",
            Aperture::Peer => "peer",
            Aperture::SystemCoherent => "system coherent",
            Aperture::SystemNonCoherent => "system non-coherent",
        }
    }
}

/// Addresses in an entry are stored shifted down by this much, which
/// is also the small page size.
pub const ADDRESS_SHIFT: u32 = 12;
pub const SMALL_PAGE: u64 = 1 << ADDRESS_SHIFT;

/// `NV_MMU_PTE_KIND_GENERIC_MEMORY`. What anything that is not a depth
/// or stencil surface is tagged as; a wrong kind makes the card
/// interpret a buffer's layout differently from whoever wrote it.
pub const KIND_GENERIC: u64 = 0x06;
/// `NV_MMU_PTE_KIND_INVALID`.
pub const KIND_INVALID: u64 = 0x07;

/// The uncompressed kinds a program may ask its pages be seen as
/// (dev_mmu.h for TU102, which Ampere shares): Z16 0x01, S8 0x02, S8Z24
/// 0x03, ZF32_X24S8 0x04, Z24S8 0x05, generic 0x06. A depth surface's
/// pages carry its format's kind, as NVK binds them. The compressible
/// kinds are `kind_compressible`'s, and are allowed only where
/// `gpu::vram_alias` has checked what they need.
pub fn kind_allowed(kind: u64) -> bool {
    (0x01..=0x06).contains(&kind)
}

/// The compressible kinds (dev_mmu.h for TU102, which Ampere shares):
/// GENERIC_MEMORY_COMPRESSIBLE 0x08 and its DISABLE_PLC form 0x09, then
/// S8 0x0A, Z16 0x0B, S8Z24 0x0C, ZF32_X24S8 0x0D and Z24S8 0x0E, all
/// _COMPRESSIBLE_DISABLE_PLC. 0x0F (SMSKED_MESSAGE) is not one of them.
///
/// Memory seen through one is compressed as the ROPs and the L2 write it,
/// and which tiles are is kept by the card beside the memory, by physical
/// address. It means nothing through any other kind: whoever reads the
/// same pages as 0x01..=0x07, or through BAR1, may read compressed bytes.
pub fn kind_compressible(kind: u64) -> bool {
    (0x08..=0x0E).contains(&kind)
}

/// Field positions, straight from the reference.
mod pte {
    pub const VALID: u32 = 0;
    pub const APERTURE: u32 = 1; // 2:1
    pub const VOL: u32 = 3;
    pub const PRIVILEGE: u32 = 5;
    pub const READ_ONLY: u32 = 6;
    pub const ATOMIC_DISABLE: u32 = 7;
    pub const ADDRESS: u32 = 8; // 53:8 for system, 32:8 for video
    pub const COMPTAGLINE: u32 = 36; // 55:36, video only
    pub const KIND: u32 = 56; // 63:56
}

/// One page table entry.
///
/// `address` is a physical address, given unshifted - the shift is
/// applied here, because every caller that does it itself eventually
/// does it twice somewhere.
///
/// `volatile` means the card must not cache it, which is what anything
/// the processor also writes needs. `privileged` restricts it to the
/// card's own privileged contexts.
///
/// A compressible kind on video memory gets 1 in COMPTAGLINE, which is
/// what NVIDIA's driver writes when the card keeps the tags itself (raw
/// mode: kern_gmmu.c, `kgmmuFieldSetKindCompTags_IMPL`, "HW handles
/// compression tags", compTagLineMin = 1). nouveau leaves the field zero
/// on GA100 and later, so the card is not expected to look at it.
pub fn entry(
    address: u64,
    aperture: Aperture,
    writable: bool,
    volatile: bool,
    privileged: bool,
    kind: u64,
) -> u64 {
    let page = address >> ADDRESS_SHIFT;
    (1 << pte::VALID)
        | ((aperture as u64) << pte::APERTURE)
        | ((volatile as u64) << pte::VOL)
        | ((privileged as u64) << pte::PRIVILEGE)
        | ((!writable as u64) << pte::READ_ONLY)
        | (page << pte::ADDRESS)
        | (((aperture == Aperture::Video && kind_compressible(kind)) as u64) << pte::COMPTAGLINE)
        | ((kind & 0xFF) << pte::KIND)
}

/// An entry that resolves to nothing.
///
/// Zero, and deliberately so: the valid bit is bit zero, so a zeroed
/// page of entries is a page of invalid entries. That is not an
/// accident of the format, it is the reason a freshly allocated table
/// does not have to be walked and filled before it is safe to point
/// the card at.
pub const INVALID: u64 = 0;

/// Whether an entry is live, and where it points.
pub fn decode(e: u64) -> Option<(u64, Aperture)> {
    if e & (1 << pte::VALID) == 0 {
        return None;
    }
    let aperture = match (e >> pte::APERTURE) & 0x3 {
        0 => Aperture::Video,
        1 => Aperture::Peer,
        2 => Aperture::SystemCoherent,
        _ => Aperture::SystemNonCoherent,
    };
    // 53:8 in the system case; 32:8 for video memory, where the bits
    // above are a peer's number and the compression tag line.
    let bits = if aperture == Aperture::Video { 25 } else { 46 };
    let page = (e >> pte::ADDRESS) & ((1 << bits) - 1);
    Some((page << ADDRESS_SHIFT, aperture))
}

/// A directory entry pointing at the next level down.
///
/// The dual form, which is sixteen bytes and carries a big-page
/// pointer in its first half and a small-page pointer in its second.
/// The small-page fields sit at bit 65 and above, which is to say the
/// second eight bytes - so the two halves are returned separately
/// rather than as a pretend 128-bit integer.
///
/// The big-page address is stored shifted by four bits *less* than the
/// small one: `NV_MMU_VER2_DUAL_PDE_ADDRESS_BIG_SHIFT` is 8, against
/// 12 for everything else. That single difference is the kind of thing
/// that produces a table which works for small pages and silently
/// resolves big ones sixteen times too low.
pub fn dual_directory(
    big: Option<(u64, Aperture)>,
    small: Option<(u64, Aperture)>,
) -> (u64, u64) {
    let mut low = 0u64;
    if let Some((address, aperture)) = big {
        low |= aperture.in_directory() << 1;
        low |= aperture.volatile_bit() << 3;
        low |= (address >> 8) << 4;
    }
    let mut high = 0u64;
    if let Some((address, aperture)) = small {
        // Bits 66:65 and 117:72 of the whole entry, which are bits
        // 2:1 and 53:8 of its second half - and VOL_SMALL at 67,
        // which is bit 3 of the half.
        high |= aperture.in_directory() << 1;
        high |= aperture.volatile_bit() << 3;
        high |= (address >> ADDRESS_SHIFT) << 8;
    }
    (low, high)
}

/// One level of the table the unit walks.
pub struct Level {
    /// The lowest virtual address bit this level's index starts at.
    pub shift: u32,
    /// How many bits of address it consumes.
    pub bits: u32,
    /// Bytes per entry at this level.
    pub entry: usize,
    /// How large the whole table is.
    pub table: usize,
    pub name: &'static str,
}

impl Level {
    /// Which entry of this level an address selects.
    pub fn index(&self, va: u64) -> usize {
        ((va >> self.shift) & ((1 << self.bits) - 1)) as usize
    }

    /// How many entries it holds.
    pub fn entries(&self) -> usize {
        1 << self.bits
    }
}

/// How much virtual address the whole walk covers.
///
/// Forty-nine bits, which is not a round number and is the sum of the
/// levels rather than a choice: two at the top, nine, nine, eight, and
/// then either nine for four-kilobyte pages or five for sixty-four.
/// Both add to the same total, which is the arithmetic that makes the
/// two leaf shapes interchangeable under one directory.
pub const ADDRESS_BITS: u32 = 49;

/// The walk for four-kilobyte pages, outermost first.
///
/// The structure is not in NVIDIA's register reference - that file
/// gives the entry formats and stops. It is from the implementation in
/// the nouveau driver, which is GPL-2 and therefore read for facts
/// rather than copied: these are five numbers describing hardware, and
/// the table below was written from them rather than lifted.
pub const SMALL_WALK: [Level; 5] = [
    Level { shift: 47, bits: 2, entry: 8, table: 0x1000, name: "the root" },
    Level { shift: 38, bits: 9, entry: 8, table: 0x1000, name: "a directory" },
    Level { shift: 29, bits: 9, entry: 8, table: 0x1000, name: "a directory" },
    // Sixteen bytes an entry, because this level's entries are the
    // dual kind: a pointer to a big-page table and a pointer to a
    // small-page table side by side.
    Level { shift: 21, bits: 8, entry: 16, table: 0x1000, name: "the dual directory" },
    Level { shift: 12, bits: 9, entry: 8, table: 0x1000, name: "the page table" },
];

/// The walk for sixty-four-kilobyte pages.
///
/// Identical above the leaf, and the leaf is a *smaller* table than
/// the small-page one - thirty-two entries of eight bytes, 256 bytes
/// in total. That is why the dual directory stores the big-page
/// address shifted by eight rather than twelve: the table it points at
/// is only aligned to 256.
pub const BIG_WALK: [Level; 5] = [
    Level { shift: 47, bits: 2, entry: 8, table: 0x1000, name: "the root" },
    Level { shift: 38, bits: 9, entry: 8, table: 0x1000, name: "a directory" },
    Level { shift: 29, bits: 9, entry: 8, table: 0x1000, name: "a directory" },
    Level { shift: 21, bits: 8, entry: 16, table: 0x1000, name: "the dual directory" },
    Level { shift: 16, bits: 5, entry: 8, table: 0x0100, name: "the big page table" },
];

/// The big page size this kernel uses.
///
/// Sixty-four kilobytes. The instance block's `BIG_PAGE_SIZE` bit
/// distinguishes it from 128 KiB, and the published references define
/// the bit without saying which generations offer which - nothing read
/// so far describes a 128 KiB walk at all, so this is the one that is
/// known to exist rather than the one that is larger.
pub const BIG_PAGE: u64 = 64 * 1024;

/// What one dual directory entry covers, and the size of the page it
/// is when it is a leaf.
pub const TWO_MEG: u64 = 2 * 1024 * 1024;

/// Whether an address can be mapped with a two-megabyte page.
///
/// The dual directory's entries can themselves be leaves - the format
/// has `IS_PTE` at bit zero at every level - so a two-megabyte region
/// needs no page table under it at all. That saves a table per two
/// megabytes, which for a framebuffer is the difference between a
/// handful of entries and a thousand.
pub fn two_meg_possible(va: u64, physical: u64, bytes: u64) -> bool {
    va % TWO_MEG == 0 && physical % TWO_MEG == 0 && bytes >= TWO_MEG
}

/// Field positions in the instance block, in dwords from its start.
///
/// The block is one 4 KiB page. The first 128 dwords are the host's
/// own state; the page directory pointer begins immediately after.
pub mod instance {
    pub const SIZE: usize = 4096;
    /// `NV_RAMIN_RAMFC` occupies dwords 0 through 127.
    pub const RAMFC_DWORDS: usize = 128;
    /// `NV_RAMIN_PAGE_DIR_BASE_*` begins here.
    pub const PAGE_DIR_LO: usize = 128;
    pub const PAGE_DIR_HI: usize = 129;
    /// In the low dword: target in 1:0, volatile in 2, the new table
    /// format in 10, the big page size in 11, and the address from 12.
    pub const TARGET: u32 = 0;
    pub const VOL: u32 = 2;
    pub const USE_VER2: u32 = 10;
    pub const BIG_PAGE_SIZE: u32 = 11;
    /// 0 means 128 KiB, 1 means 64 KiB. Backwards from what anyone
    /// would guess, which is why it is written out.
    pub const BIG_128K: u32 = 0;
    pub const BIG_64K: u32 = 1;
}

/// The two dwords that point an instance block at a page directory.
pub fn page_directory(address: u64, aperture: Aperture, big_64k: bool) -> (u32, u32) {
    // The address field is bits 31:12 of this dword, so it holds the
    // low thirty-two bits of the address with the bottom twelve
    // dropped - not the page number shifted back up, which is the same
    // thing for small addresses and overflows to zero at four
    // gigabytes. Found by working the expected value out by hand
    // before writing the check, which is the only reason it was found
    // at all: the wrong version produces a perfectly valid-looking
    // pointer to page zero.
    let low = (aperture as u32)
        | (1 << instance::USE_VER2)
        | ((if big_64k { instance::BIG_64K } else { instance::BIG_128K })
            << instance::BIG_PAGE_SIZE)
        | ((address as u32) & 0xFFFF_F000);
    let high = (address >> 32) as u32;
    (low, high)
}

// ---- building a table ------------------------------------------------

use alloc::collections::BTreeMap;
use alloc::vec::Vec;

/// A page table being built, in ordinary memory.
///
/// Built here and written out by `write_out` once the whole structure
/// exists, rather than through an aperture entry by entry - a
/// half-written table that the card walks is worse than no table at
/// all, so it is finished before the card is told it exists. This
/// comment once promised that copy while nothing performed it, which
/// is its own lesson: a comment is a claim, and claims get checked.
pub struct Table {
    /// Which level this is, as an index into the walk.
    pub level: usize,
    /// Where it will live once it is handed over.
    pub at: u64,
    /// The entries, in order.
    pub entries: Vec<u64>,
    /// Which address range this table is responsible for. Kept so that
    /// a mapping can find the table it belongs in rather than being
    /// told, which is the sort of thing a caller gets wrong once.
    pub covers: u64,
    /// Whether an entry has changed since it was last written out
    /// (`write_changed`). Set by every write to `entries` this file
    /// makes, and by being new.
    pub dirty: bool,
}

/// A whole hierarchy under construction.
pub struct Builder {
    /// Which page size the leaves use everywhere: big when set.
    pub big: bool,
    /// Where the leaves are big when `big` is not set: a 2 MiB-aligned
    /// range of the card's address space - the window programs' VRAM is
    /// placed in - whose 2 MiB regions take 64 KiB leaves, or are one
    /// 2 MiB page each. Everything outside it takes 4 KiB leaves. One
    /// 2 MiB region is only ever one of the two, so a dual directory
    /// entry carries a big-table pointer or a small-table pointer and
    /// never both: nothing depends on how the unit falls through from
    /// an invalid big entry to a small table, which nothing published
    /// specifies.
    pub big_window: Option<(u64, u64)>,
    pub tables: Vec<Table>,
    /// How many entries were refused because something above them
    /// could not be allocated.
    pub refused: u64,
    /// Which table is at (level, covers): its index in `tables`, which
    /// only ever grows, so an index stays right. A program with
    /// gigabytes of card memory has thousands of tables, and finding
    /// one by walking them all - five times a page, for every page of a
    /// 256 MiB allocation - had become the cost of mapping.
    index: BTreeMap<(usize, u64), usize>,
}

impl Builder {
    pub fn new(big: bool) -> Builder {
        Builder { big, big_window: None, tables: Vec::new(), refused: 0, index: BTreeMap::new() }
    }

    /// Small leaves, except in `[lo, hi)` - 2 MiB-aligned at both ends,
    /// or refused - where they are big.
    pub fn with_big_window(lo: u64, hi: u64) -> Option<Builder> {
        if lo % TWO_MEG != 0 || hi % TWO_MEG != 0 || hi <= lo {
            return None;
        }
        let mut b = Builder::new(false);
        b.big_window = Some((lo, hi));
        Some(b)
    }

    /// Whether the leaves at `va` are big.
    pub fn big_at(&self, va: u64) -> bool {
        self.big || self.big_window.is_some_and(|(lo, hi)| va >= lo && va < hi)
    }

    /// The table at `level` responsible for addresses whose higher
    /// indices are `covers`, if it has been made.
    pub fn find(&self, level: usize, covers: u64) -> Option<usize> {
        self.index.get(&(level, covers)).copied()
    }

    fn covers(&self, level: usize, va: u64) -> u64 {
        let walk = self.walk(va);
        let above = walk[level].shift + walk[level].bits;
        if above >= 64 { 0 } else { va >> above << above }
    }

    /// The walk for `va`. The two walks agree above the leaf, so every
    /// directory is the same table whichever leaf size is under it.
    fn walk(&self, va: u64) -> &'static [Level; 5] {
        if self.big_at(va) { &BIG_WALK } else { &SMALL_WALK }
    }

    /// The page size the leaves of this hierarchy map, outside any big
    /// window.
    pub fn page(&self) -> u64 {
        if self.big { BIG_PAGE } else { SMALL_PAGE }
    }

    /// The leaf page size at `va`.
    pub fn page_at(&self, va: u64) -> u64 {
        if self.big_at(va) { BIG_PAGE } else { SMALL_PAGE }
    }

    /// Find or make the table at `level` responsible for `va`.
    ///
    /// `place` is asked for memory when a new table is needed, and is
    /// given the size and alignment. It returns a physical address or
    /// nothing; nothing means the mapping cannot be made, which is
    /// reported rather than worked around.
    fn table_for(
        &mut self,
        level: usize,
        va: u64,
        place: &mut dyn FnMut(usize, u64) -> Option<u64>,
    ) -> Option<usize> {
        let walk = self.walk(va);
        // Everything above this level's index is what identifies the
        // table: two addresses share a table exactly when their higher
        // indices agree.
        let above = walk[level].shift + walk[level].bits;
        let covers = if above >= 64 { 0 } else { va >> above << above };

        if let Some(i) = self.find(level, covers) {
            return Some(i);
        }
        // A table is aligned to its own size, which for everything but
        // the big-page leaf is a page.
        let size = walk[level].table;
        let at = place(size, size as u64)?;
        self.tables.push(Table {
            level,
            at,
            // Sized to the whole physical table in qwords, not the
            // entry count: a dual level's entries are sixteen bytes,
            // two qwords each, and sizing by count alone made this Vec
            // half the table - the guard below then silently dropped
            // any dual write past the halfway index while map()
            // reported success.
            // At most one table.
            entries: alloc::vec![INVALID;
                walk[level].entries() * (walk[level].entry / 8)],
            covers,
            dirty: true,
        });
        self.index.insert((level, covers), self.tables.len() - 1);
        Some(self.tables.len() - 1)
    }

    /// Map one page.
    ///
    /// Walks from the root down, making tables as it goes, and writes
    /// the leaf. Directory entries are written on the way back up,
    /// once the table they point at exists - because an entry pointing
    /// at a table that has not been allocated is a valid-looking
    /// pointer into whatever is there.
    pub fn map(
        &mut self,
        va: u64,
        physical: u64,
        aperture: Aperture,
        writable: bool,
        privileged: bool,
        place: &mut dyn FnMut(usize, u64) -> Option<u64>,
    ) -> bool {
        self.map_kind(va, physical, aperture, writable, privileged, KIND_GENERIC, place)
    }

    /// The same with the leaf's kind given: how the card's memory system
    /// is to see the page - generic memory, or a depth format's.
    #[allow(clippy::too_many_arguments)]
    pub fn map_kind(
        &mut self,
        va: u64,
        physical: u64,
        aperture: Aperture,
        writable: bool,
        privileged: bool,
        kind: u64,
        place: &mut dyn FnMut(usize, u64) -> Option<u64>,
    ) -> bool {
        self.map_leaf(va, physical, aperture, writable, true, privileged, kind, place)
    }

    /// The same with the leaf's VOL bit given. Volatile - not cached in
    /// the card's L2 - is what system memory the processor also writes
    /// needs; the card's own memory is mapped without it, or every
    /// access the card makes to it misses the cache it has.
    #[allow(clippy::too_many_arguments)]
    pub fn map_leaf(
        &mut self,
        va: u64,
        physical: u64,
        aperture: Aperture,
        writable: bool,
        volatile: bool,
        privileged: bool,
        kind: u64,
        place: &mut dyn FnMut(usize, u64) -> Option<u64>,
    ) -> bool {
        let page = self.page_at(va);
        if va % page != 0 || physical % page != 0 {
            self.refused += 1;
            return false;
        }
        // A region that is one 2 MiB page has no leaf table to put a
        // smaller page in.
        if self.huge_at(va) {
            self.refused += 1;
            return false;
        }
        let walk = self.walk(va);
        let big = self.big_at(va);
        let depth = walk.len();
        // Allocate the whole chain first. Any failure leaves the
        // tables that were made in place - they are still correct,
        // merely unreferenced - and reports rather than half-maps.
        // At most five levels.
        let mut chain = Vec::with_capacity(depth);
        for level in 0..depth {
            match self.table_for(level, va, place) {
                Some(i) => chain.push(i),
                None => {
                    self.refused += 1;
                    return false;
                }
            }
        }

        // The leaf. Its table must be the size this walk's leaf is - a
        // small table found where a big one belongs means two page
        // sizes in one region, which is refused rather than written.
        let leaf = chain[depth - 1];
        if self.tables[leaf].entries.len() != walk[depth - 1].entries() {
            self.refused += 1;
            return false;
        }
        let index = walk[depth - 1].index(va);
        self.tables[leaf].entries[index] =
            entry(physical, aperture, writable, volatile, privileged, kind);
        self.tables[leaf].dirty = true;

        // And the directories above it, each pointing at the next.
        for level in (0..depth - 1).rev() {
            let (here, below) = (chain[level], chain[level + 1]);
            let target = self.tables[below].at;
            let index = walk[level].index(va);
            // The level above the leaves holds dual entries: a
            // big-page pointer and a small-page pointer in sixteen
            // bytes. Which half is written depends on the leaf size,
            // and writing the wrong one produces a table the card
            // walks into and finds nothing.
            if walk[level].entry == 16 {
                let (low, high) = if big {
                    dual_directory(Some((target, Aperture::SystemCoherent)), None)
                } else {
                    dual_directory(None, Some((target, Aperture::SystemCoherent)))
                };
                // Stored as two eight-byte entries side by side. The
                // low half gets no valid bit, for the same reason as
                // the single form: there is no such field in a dual
                // PDE, and bit zero set would make this level's entry
                // a 2 MiB leaf.
                let slot = index * 2;
                if slot + 1 >= self.tables[here].entries.len() {
                    // Out of range is a bug in the sizing above, and
                    // it must refuse rather than succeed with a hole -
                    // the silent form of this guard shipped a map()
                    // that said yes and built a table that said no.
                    self.refused += 1;
                    return false;
                }
                self.tables[here].entries[slot] = low;
                self.tables[here].entries[slot + 1] = high;
            } else {
                self.tables[here].entries[index] = directory(target, Aperture::SystemCoherent);
            }
            self.tables[here].dirty = true;
        }
        true
    }

    /// How much memory the tables take.
    /// Take one page's leaf entry away. The tables stay: they cost a
    /// page each and are reused by whatever is mapped near here next.
    /// False when nothing was ever mapped there.
    pub fn unmap(&mut self, va: u64) -> bool {
        if self.huge_at(va) {
            let Some(t) = self.find(3, self.covers(3, va)) else { return false };
            let slot = SMALL_WALK[3].index(va) * 2;
            self.tables[t].entries[slot] = INVALID;
            self.tables[t].entries[slot + 1] = INVALID;
            self.tables[t].dirty = true;
            return true;
        }
        let walk = self.walk(va);
        let level = walk.len() - 1;
        let Some(t) = self.find(level, self.covers(level, va)) else {
            return false;
        };
        let index = walk[level].index(va);
        self.tables[t].entries[index] = INVALID;
        self.tables[t].dirty = true;
        true
    }

    /// Whether `va`'s 2 MiB region is mapped as one 2 MiB page.
    pub fn huge_at(&self, va: u64) -> bool {
        let Some(t) = self.find(3, self.covers(3, va)) else { return false };
        let slot = SMALL_WALK[3].index(va) * 2;
        self.tables[t].entries.get(slot).is_some_and(|e| e & 1 != 0)
    }

    /// Map one 2 MiB page: the dual directory entry is itself the leaf.
    /// The format allows a PTE at that level (RM's GP10x format sets
    /// `bPageTable` on it): bit zero set - which is what makes it a
    /// PTE and not a pointer - the PTE's fields in the low quadword, a
    /// 2 MiB-aligned address, and the high quadword zero.
    ///
    /// Only inside the big window, both addresses 2 MiB-aligned, and
    /// only where no leaf table is under the entry: a region is one
    /// 2 MiB page or a table of 64 KiB ones. Turning a pointer into a
    /// PTE or back needs an invalidate of every level, which is the
    /// caller's, as every invalidate is.
    #[allow(clippy::too_many_arguments)]
    pub fn map_huge(
        &mut self,
        va: u64,
        physical: u64,
        aperture: Aperture,
        writable: bool,
        volatile: bool,
        privileged: bool,
        kind: u64,
        place: &mut dyn FnMut(usize, u64) -> Option<u64>,
    ) -> bool {
        if va % TWO_MEG != 0 || physical % TWO_MEG != 0 || self.big || !self.big_at(va) {
            self.refused += 1;
            return false;
        }
        let mut chain = [0usize; 4];
        for (level, slot) in chain.iter_mut().enumerate() {
            match self.table_for(level, va, place) {
                Some(i) => *slot = i,
                None => {
                    self.refused += 1;
                    return false;
                }
            }
        }
        let slot = SMALL_WALK[3].index(va) * 2;
        let (low, high) = (self.tables[chain[3]].entries[slot], self.tables[chain[3]].entries[slot + 1]);
        let pointer = low & 1 == 0 && ((low >> 1) & 3 != 0 || (high >> 1) & 3 != 0);
        // A pointer is in the way only while a page under it is live:
        // `unmap` clears leaves and leaves the directory pointing at the
        // emptied table, so a region whose 64 KiB pages were all freed
        // still holds a big-table pointer - and the next allocation to
        // land there as a 2 MiB page was refused. An empty big table is
        // replaced; the invalidate after the map covers every level.
        let live = |b: &Self| b.find(4, b.covers(4, va))
            .is_some_and(|t| b.tables[t].entries.iter().any(|e| *e != INVALID));
        if pointer && ((high >> 1) & 3 != 0 || live(self)) {
            self.refused += 1;
            return false;
        }
        self.tables[chain[3]].entries[slot] =
            entry(physical, aperture, writable, volatile, privileged, kind);
        self.tables[chain[3]].entries[slot + 1] = INVALID;
        self.tables[chain[3]].dirty = true;
        for level in (0..3).rev() {
            let (here, below) = (chain[level], chain[level + 1]);
            let target = self.tables[below].at;
            let index = SMALL_WALK[level].index(va);
            self.tables[here].entries[index] = directory(target, Aperture::SystemCoherent);
            self.tables[here].dirty = true;
        }
        true
    }

    pub fn bytes(&self) -> usize {
        self.tables.iter().map(|t| t.entries.len() * 8).sum()
    }

    /// Where the root is, which is what an instance block is told.
    pub fn root(&self) -> Option<u64> {
        self.tables.iter().find(|t| t.level == 0).map(|t| t.at)
    }

    /// Write every built table into the memory the card will walk.
    ///
    /// The builder works entirely in its own heap: `place` hands out
    /// the physical pages, but the entries live in `Vec`s until this
    /// runs. For four hardware boots nothing ran it - it did not
    /// exist - and the card walked the zeroed pages, faulting PDE on
    /// the first fetch while every check in the emulator passed,
    /// because the checks read the same heap the builder wrote. The
    /// blueprint was verified; the building was never built.
    ///
    /// `find` turns a table's physical address back into a pointer the
    /// kernel can write through; a table whose page cannot be found is
    /// returned as the error, because writing nowhere is how this
    /// started. Ordering - the fence, and doing this before anything
    /// tells the card the tables exist - is the caller's business.
    pub fn write_out(
        &self,
        mut find: impl FnMut(u64) -> Option<*mut u64>,
    ) -> Result<usize, u64> {
        let mut written = 0;
        for table in &self.tables {
            let Some(page) = find(table.at) else {
                return Err(table.at);
            };
            for (i, entry) in table.entries.iter().enumerate() {
                unsafe { core::ptr::write_volatile(page.add(i), *entry) };
            }
            written += table.entries.len();
        }
        Ok(written)
    }

    /// Write the tables changed since the last `mark_written` - every
    /// table, the first time - the way `write_out` writes them all.
    ///
    /// `write_out` rewrote a whole hierarchy on every change, which was
    /// nothing while a channel's tables were a few dozen pages; with
    /// gigabytes mapped they are thousands, in uncached memory, and
    /// every allocation and free paid for all of them twice (the write
    /// and the read-back). Nothing about the tables that did not change
    /// is different in the card's copy, so this writes the ones that
    /// did. Their dirty marks stay until the caller has read them back
    /// and calls `mark_written`.
    pub fn write_changed(
        &self,
        mut find: impl FnMut(u64) -> Option<*mut u64>,
    ) -> Result<usize, u64> {
        let mut written = 0;
        for table in self.tables.iter().filter(|t| t.dirty) {
            let Some(page) = find(table.at) else {
                return Err(table.at);
            };
            for (i, entry) in table.entries.iter().enumerate() {
                unsafe { core::ptr::write_volatile(page.add(i), *entry) };
            }
            written += table.entries.len();
        }
        Ok(written)
    }

    /// Every table's changes are in the card's copy, read back.
    pub fn mark_written(&mut self) {
        for t in self.tables.iter_mut() {
            t.dirty = false;
        }
    }

    /// Resolve an address the way the card would, for checking.
    ///
    /// Walks the tables that have been built and returns the physical
    /// address a leaf entry gives. This is the only way to find out
    /// whether a table is right without a card to walk it, and it is
    /// deliberately written from the entry formats rather than from
    /// the code that built them - so a mistake in the builder does not
    /// also appear here.
    pub fn resolve(&self, va: u64) -> Option<u64> {
        let walk = self.walk(va);
        let big = self.big_at(va);
        let mut level = 0;
        loop {
            let above = walk[level].shift + walk[level].bits;
            let covers = if above >= 64 { 0 } else { va >> above << above };
            let t = self.tables.iter().find(|t| t.level == level && t.covers == covers)?;
            let index = walk[level].index(va);
            if level == walk.len() - 1 {
                // A leaf table of the other size here is not one this
                // walk reads.
                if t.entries.len() != walk[level].entries() {
                    return None;
                }
                let e = *t.entries.get(index)?;
                let (page, _) = decode(e)?;
                return Some(page + (va % self.page_at(va)));
            }
            // A directory entry is valid when its aperture is not
            // INVALID - there is no valid bit in any PDE form, and the
            // first version of this checked an invented one at bit
            // zero, which the builder had also invented, so the two
            // agreed with each other and not with the hardware.
            //
            // For a dual entry the aperture examined is the one in the
            // half being followed: bits 2:1 of the low half for the
            // big-page pointer, bits 66:65 of the whole entry - 2:1 of
            // the high half - for the small one.
            let half = if walk[level].entry == 16 {
                let slot = index * 2;
                // Bit zero of the low half: this entry is a 2 MiB page.
                // Only where 2 MiB pages may be, and with the high half
                // empty, or it is not something this builder makes.
                let low = *t.entries.get(slot)?;
                if low & 1 != 0 {
                    if !big || self.big || *t.entries.get(slot + 1)? != INVALID {
                        return None;
                    }
                    let (page, _) = decode(low)?;
                    if page % TWO_MEG != 0 {
                        return None;
                    }
                    return Some(page + va % TWO_MEG);
                }
                if big {
                    low
                } else {
                    *t.entries.get(slot + 1)?
                }
            } else {
                *t.entries.get(index)?
            };
            if (half >> 1) & 0x3 == 0 {
                return None;
            }
            // And nothing outside the named fields may be set. Bit
            // zero is a PTE's valid bit, not a PDE's, and a stray bit
            // here is not cosmetic - on this part the middle levels
            // may legally hold PTEs, so a stray bit zero turns a
            // pointer into a huge page. The address field differs by
            // half: 53:4 for a dual entry's big pointer (shifted by 8,
            // so a 256-byte-aligned big page table fits), 53:8 for the
            // small pointer and the single form (shifted by 12).
            let named = if walk[level].entry == 16 && big {
                0b1110 | (((1u64 << 50) - 1) << 4)
            } else {
                0b1110 | (((1u64 << 46) - 1) << 8)
            };
            if half & !named != 0 {
                return None;
            }
            level += 1;
        }
    }
}

/// A directory entry pointing at the next level down, single form.
///
/// **No valid bit.** A directory entry's validity is its aperture
/// field being nonzero - `kgmmuFmtInitPde_GP10X` gives a PDE aperture,
/// address and volatile fields and nothing else, and `INVALID` is
/// aperture value zero. Bit zero belongs to the *PTE* format, where it
/// is `NV_MMU_VER2_PTE_VALID` - and on GA10x the 512 MiB and 2 MiB
/// levels are allowed to hold PTEs (`bPageTable` is set on them), so a
/// directory entry with bit zero set is read by the hardware as a
/// huge-page leaf whose "address" is a table pointer. This function
/// used to set it. The first submitted work faulted the MMU on its
/// first fetch, because the walk ended three levels early at what the
/// card correctly read as a 512 MiB page of garbage. The emulator
/// resolver checked the same invented bit, which is why two readings
/// agreed with each other and not with the silicon.
pub fn directory(address: u64, aperture: Aperture) -> u64 {
    (aperture.in_directory() << 1) | (aperture.volatile_bit() << 3)
        | ((address >> ADDRESS_SHIFT) << 8)
}
