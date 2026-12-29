//! Whether the card's memory may be compressed, and what that takes.
//!
//! A render target in VRAM seen through a compressible PTE kind is
//! compressed as the ROPs and the L2 write it, and the card moves less
//! memory a frame. The notes of 2026-12 left this out because "comptags
//! belong to RM". They do, and RM has already dealt with them: NVIDIA's
//! open kernel modules (535.183.01, MIT; file and line in
//! design/COMPRESSION.md) say that on a card driven by GSP firmware
//!
//! - the firmware sets up the backing store for the tags at boot, at the
//!   bottom of the card's memory, and reports it as a reserved region
//!   (`memmgrCalculateHeapOffsetWithGSP_TU102`) - region 0 here, which
//!   nothing of this kernel's is put in, but which the picture the UEFI
//!   left on the screen is in (`in_the_way`);
//! - in "raw mode" the card finds a page's tags from its physical address
//!   by itself: the host allocates none, and only writes the kind;
//! - whether either is so is in the answer to one control,
//!   `INTERNAL_MEMSYS_GET_STATIC_CONFIG`, which CPU-RM asks at boot and
//!   this kernel now does too.
//!
//! So nothing here turns anything on in the card. It reads the answer,
//! and `gpu::vram_alias` refuses a compressible kind unless every line of
//! it is as it must be. What each kind is for: nvmmu's
//! `kind_compressible`; how the memory is used: the Vulkan driver's
//! image.rs.
//!
//! Compiled on the build machine as well (tools/memcheck), so nothing
//! here may name the rest of the kernel.

use core::sync::atomic::{AtomicU32, Ordering};

/// `NV2080_CTRL_CMD_INTERNAL_MEMSYS_GET_STATIC_CONFIG` (ctrl2080internal.h,
/// 535.113.01). Internal: asked of the firmware's own subdevice.
pub const GET_STATIC_CONFIG: u32 = 0x2080_0a1c;

/// `NV2080_CTRL_INTERNAL_MEMSYS_GET_STATIC_CONFIG_PARAMS`, all answer:
///
/// ```c
/// NvBool bOneToOneComptagLineAllocation;         //  0
/// NvBool bUseOneToFourComptagLineAllocation;     //  1
/// NvBool bUseRawModeComptaglineAllocation;       //  2
/// NvBool bDisableCompbitBacking;                 //  3
/// NvBool bDisablePostL2Compression;              //  4
/// NvBool bEnabledEccFBPA;                        //  5
/// NvBool bL2PreFill;                             //  6
/// NvU64  l2CacheSize;                            //  8
/// NvBool bReservedMemAtBottom;                   // 16
/// NvBool bFbpaPresent;                           // 17
/// NvU32  comprPageSize;                          // 20
/// NvU32  comprPageShift;                         // 24
/// NvU16  maximumBlacklistPages;                  // 28
/// NvU32  ramType;                                // 32
/// NvU32  ltcCount;                               // 36
/// NvU32  ltsPerLtcCount;                         // 40
/// NvBool bDisablePlcForCertainOffsetsBug3046774; // 44
/// NvU64  fbOverrideStartKb;                      // 48
/// ```
///
/// NvBool is a byte (nvtypes.h).
pub const BYTES: usize = 56;

/// What of the answer matters here.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Config {
    pub one_to_one: bool,
    pub one_to_four: bool,
    pub raw_mode: bool,
    pub no_backing: bool,
    pub no_plc: bool,
    pub l2_bytes: u64,
    pub page: u32,
    pub page_shift: u32,
    pub ram_type: u32,
    pub slices: u32,
    pub plc_bug: bool,
}

impl Config {
    pub fn read(answer: &[u8]) -> Option<Config> {
        if answer.len() < BYTES {
            return None;
        }
        let flag = |at: usize| answer[at] != 0;
        let word = |at: usize| u32::from_le_bytes([answer[at], answer[at + 1], answer[at + 2], answer[at + 3]]);
        Some(Config {
            one_to_one: flag(0),
            one_to_four: flag(1),
            raw_mode: flag(2),
            no_backing: flag(3),
            no_plc: flag(4),
            l2_bytes: word(8) as u64 | (word(12) as u64) << 32,
            page: word(20),
            page_shift: word(24),
            ram_type: word(32),
            slices: word(36).saturating_mul(word(40)),
            plc_bug: flag(44),
        })
    }

    /// What compressed memory must keep to on this card, or why there can
    /// be none. `region` is whether the firmware says the memory programs
    /// are given can be compressed (the region table's supportCompressed).
    pub fn terms(&self, region: bool) -> Result<Terms, &'static str> {
        if self.no_backing {
            return Err("the firmware set no memory aside for compression tags");
        }
        if !self.raw_mode {
            // One to one: the host works a tag line out for every page and
            // scrubs through a compressible mapping. RM does; this does not.
            return Err("the card does not find compression tags by itself (no raw mode)");
        }
        if !region {
            return Err("the firmware says the pool's memory cannot be compressed");
        }
        if !(12..=21).contains(&self.page_shift) || self.page != 1 << self.page_shift {
            return Err("the compression page size and its shift do not agree");
        }
        Ok(Terms { page: self.page.max(BIG_PAGE), plc: !self.no_plc && !self.plc_bug })
    }
}

/// The smallest page a program's VRAM is mapped with, and RM's rule for
/// compressed memory that is not mapped in 4 KiB pages.
const BIG_PAGE: u32 = 0x1_0000;

/// What compressed memory keeps to.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Terms {
    /// What one tag covers, 64 KiB at least: RM aligns both the start and
    /// the size of a compressed surface to it.
    pub page: u32,
    /// Whether colour may use the kind with post-L2 compression (0x08)
    /// rather than the one without (0x09). Not on a card with bug 3046774:
    /// RM avoids it there page by page, this altogether.
    pub plc: bool,
}

/// `NV0080_CTRL_CMD_FB_GET_COMPBIT_STORE_INFO` (ctrl0080fb.h, 535.113.01),
/// asked of the device: where the tags are kept. Its answer:
///
/// ```c
/// NvU64 Size;                       //  0
/// NvU64 Address;                    //  8
/// NvU32 AddressSpace;               // 16, 2 for the card's memory
/// NvU32 MaxCompbitLine;             // 20
/// NvU32 comptagsPerCacheLine;       // 24
/// NvU32 cacheLineSize;              // 28
/// NvU32 cacheLineSizePerSlice;      // 32
/// NvU32 cacheLineFetchAlignment;    // 36
/// NvU64 backingStoreBase;           // 40
/// NvU32 gobsPerComptagPerSlice;     // 48
/// NvU32 backingStoreCbcBase;        // 52
/// NvU32 comptaglineAllocationPolicy;// 56, 3 for raw mode
/// NvU64 privRegionStartOffset;      // 64
/// ```
pub const GET_STORE_INFO: u32 = 0x80_1306;
pub const STORE_BYTES: usize = 72;

/// Where the tags are kept.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Store {
    pub at: u64,
    pub bytes: u64,
    pub space: u32,
    pub base: u64,
    pub cbc_base: u32,
    pub policy: u32,
}

impl Store {
    pub fn read(answer: &[u8]) -> Option<Store> {
        if answer.len() < STORE_BYTES {
            return None;
        }
        let word = |at: usize| u32::from_le_bytes([answer[at], answer[at + 1], answer[at + 2], answer[at + 3]]);
        let long = |at: usize| word(at) as u64 | (word(at + 4) as u64) << 32;
        Some(Store { at: long(8), bytes: long(0), space: word(16), base: long(40), cbc_base: word(52),
                     policy: word(56) })
    }
}

/// Whether the picture being shown lies in memory the firmware keeps, as
/// (first byte, bytes): `kept` are its reserved regions. The tags are in
/// one of them, and it does not say which. A picture there and the tags
/// are written over each other: black lines on the screen whatever is
/// compressed, and a picture wrong in the program (2026-12-28).
pub fn overlaps(picture: (u64, u64), kept: &[(u64, u64)]) -> bool {
    kept.iter().any(|&(at, bytes)| picture.0 < at + bytes && at < picture.0 + picture.1)
}

/// Set while it does. Nothing is offered then, whatever the switch says.
static IN_THE_WAY: AtomicU32 = AtomicU32::new(0);

pub fn set_in_the_way(yes: bool) {
    IN_THE_WAY.store(yes as u32, Ordering::Release);
}

pub fn in_the_way() -> bool {
    IN_THE_WAY.load(Ordering::Acquire) != 0
}

/// The terms, once the firmware has been asked and all is well: the page
/// size, bit 0 for PLC. Zero otherwise.
static TERMS: AtomicU32 = AtomicU32::new(0);
/// The groups render targets fall into for `gpu compress on <group>...`,
/// a bit each from the first: a program whose picture is wrong with all
/// of them compressed is run with one at a time. The Vulkan driver says
/// which group an image is in (`group`, image.rs).
pub const GROUPS: [&str; 5] = ["3d", "layers", "depth", "stored", "drawn"];
pub const ALL: u32 = (1 << GROUPS.len()) - 1;

/// `gpu compress on | off`: which groups programs are offered it for, none
/// being off. A program
/// asks once, when it makes its device. On from the start: what keeps it from
/// being offered too soon is `in_the_way`.
static ON: AtomicU32 = AtomicU32::new(ALL);

pub fn learned(t: Terms) {
    TERMS.store(t.page | t.plc as u32, Ordering::Release);
}

/// What the card can do, whatever the switch says.
pub fn possible() -> Option<Terms> {
    match TERMS.load(Ordering::Acquire) {
        0 => None,
        t => Some(Terms { page: t & !1, plc: t & 1 != 0 }),
    }
}

/// What programs are offered now.
pub fn offered() -> Option<Terms> {
    if is_on() && !in_the_way() { possible() } else { None }
}

/// The answer to a program: the page size, bit 32 for PLC, and from bit 33
/// the groups it is offered for. Zero for none.
pub fn answer() -> u64 {
    offered().map_or(0, |t| t.page as u64 | (t.plc as u64) << 32 | (groups() as u64) << 33)
}

pub fn set(on: bool) {
    set_groups(if on { ALL } else { 0 });
}

pub fn set_groups(groups: u32) {
    ON.store(groups & ALL, Ordering::Release);
}

pub fn groups() -> u32 {
    ON.load(Ordering::Acquire)
}

pub fn is_on() -> bool {
    groups() != 0
}
