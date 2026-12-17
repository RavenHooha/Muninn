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

/// Field positions, straight from the reference.
mod pte {
    pub const VALID: u32 = 0;
    pub const APERTURE: u32 = 1; // 2:1
    pub const VOL: u32 = 3;
    pub const PRIVILEGE: u32 = 5;
    pub const READ_ONLY: u32 = 6;
    pub const ATOMIC_DISABLE: u32 = 7;
    pub const ADDRESS: u32 = 8; // 53:8 for system, 32:8 for video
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
    // 53:8 is the widest the address field gets, in the system case.
    let page = (e >> pte::ADDRESS) & ((1 << 46) - 1);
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
        low |= (aperture as u64) << 1;
        low |= (address >> 8) << 4;
    }
    let mut high = 0u64;
    if let Some((address, aperture)) = small {
        // Bits 66:65 and 117:72 of the whole entry, which are bits
        // 2:1 and 53:8 of its second half.
        high |= (aperture as u64) << 1;
        high |= (address >> ADDRESS_SHIFT) << 8;
    }
    (low, high)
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
