//! The GA100-and-later interrupt tree, and the one MSI that feeds it.
//!
//! ## Why a tree
//!
//! Before Ampere a graphics card had one status register, `PMC_INTR`,
//! with a bit per engine. A GA100 has more engines than a register has
//! bits, so the status was split: two hundred and fifty-six vectors in
//! eight *leaf* registers of thirty-two, grouped in pairs into four
//! *subtrees*, with a single `TOP` register saying which subtrees have
//! anything in them. A handler reads `TOP` once and only touches the
//! leaves it names.
//!
//! Each leaf has three registers at three different offsets:
//!
//! - `LEAF(i)` - status. Reads pending bits; writing a one **clears**
//!   that bit. Writing a zero does nothing, so a read-modify-write is
//!   not needed and would be wrong.
//! - `LEAF_EN_SET(i)` - writing a one *enables* that vector. Writing a
//!   zero does nothing.
//! - `LEAF_EN_CLEAR(i)` - writing a one *disables* it.
//!
//! The enable registers gate *delivery*, not latching. A vector that
//! is not enabled still sets its bit in `LEAF`; it simply never raises
//! the interrupt. This is why leaf 5 on this card reads `0x000001ef`
//! forever in a trace of the working driver and is never written: those
//! are real pending bits for engines nouveau has not enabled, and
//! clearing them is not its business.
//!
//! Names and offsets are from NVIDIA's own
//! `src/common/inc/swref/published/ampere/ga100/dev_vm.h`, which is MIT
//! licensed. The block is `NV_VIRTUAL_FUNCTION_PRIV`, based at
//! `0xb80000` in BAR0.
//!
//! ## What a working driver does with it, observed
//!
//! From `trace-2026-12-18`, an mmiotrace of nouveau bringing this exact
//! card up. Thirty thousand accesses in this block; the whole of its
//! behaviour is four shapes.
//!
//! Setting up, once:
//!
//! ```text
//! W 0x0b81610 0x0000000f      TOP_EN_CLEAR, all four subtrees off
//! W 0x0b81400 0xffffffff      LEAF_EN_CLEAR(0), all 32 vectors off
//! W 0x0b81200 0x00000000      LEAF_EN_SET(0), nothing on
//!   ... the same pair for leaves 1 through 7 ...
//! W 0x0b81608 0x0000000f      TOP_EN_SET, all four subtrees on
//! ```
//!
//! The write of zero to each `EN_SET` does nothing to the hardware. It
//! is kept here because the trace has it and because a reader comparing
//! the two will otherwise go looking for the difference.
//!
//! Arming one vector:
//!
//! ```text
//! W 0x0b81010 0x08000000      LEAF(4) = bit 27, clearing it if stale
//! W 0x0b81210 0x08000000      LEAF_EN_SET(4) = bit 27, arming it
//! ```
//!
//! Servicing, five thousand one hundred and twenty-seven times:
//!
//! ```text
//! W 0x0b81610 0x0000000f      mask the whole tree
//! R 0x0b81600 -> 0x00000004   TOP: subtree 2
//! R 0x0b81010 -> 0x04000040   LEAF(4): bits 26 and 6
//! R 0x0b81014 -> 0x000001ef   LEAF(5): the masked ones, read anyway
//! W 0x0b81010 0x04000000      clear bit 26 and nothing else
//! W 0x0b81608 0x0000000f      unmask
//! ```
//!
//! Both leaves of a pending subtree are read whether or not either has
//! enabled bits, and only the bits the driver owns are written back.
//!
//! ## Which vector is the firmware processor's
//!
//! Not a constant, and the trace proves it is not: nouveau armed leaf 4
//! bit 27 at one point and leaf 4 bit 26 eight hundred milliseconds
//! later, and bit 26 is the one that fired five thousand times while
//! bit 27 never fired at all. Our own boot latched bit 27 and not bit
//! 26. Two drivers, one card, different bits.
//!
//! The assignment comes from the firmware. `MC_ENGINE_IDX_GSP` is 49,
//! and `NV2080_CTRL_CMD_INTERNAL_INTR_GET_KERNEL_TABLE` returns, per
//! engine, a stalling vector and a non-stalling one. So this file does
//! not name a vector: `gsp::vectors` asks, and whoever calls `arm` is
//! told rather than guessing.
//!
//! ## Proving the path without the firmware
//!
//! `LEAF_TRIGGER` at `0xb81640` takes a twelve-bit vector number and
//! raises it in hardware, exactly as an engine would. So the whole path
//! - leaf status, enable, subtree, `TOP`, MSI, APIC, IDT, handler - can
//! be tested end to end on a cold card with no firmware running and no
//! engine doing anything, which is the only way to tell "the interrupt
//! never arrived" from "the interrupt never happened".

use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

/// `NV_VIRTUAL_FUNCTION_PRIV`, in BAR0.
pub const BASE: u64 = 0x00b8_0000;

/// `NV_VIRTUAL_FUNCTION_PRIV_CPU_INTR_LEAF(i)`.
pub const fn leaf(i: usize) -> u64 {
    BASE + 0x1000 + (i as u64) * 4
}
/// `NV_VIRTUAL_FUNCTION_PRIV_CPU_INTR_LEAF_EN_SET(i)`.
pub const fn leaf_en_set(i: usize) -> u64 {
    BASE + 0x1200 + (i as u64) * 4
}
/// `NV_VIRTUAL_FUNCTION_PRIV_CPU_INTR_LEAF_EN_CLEAR(i)`.
pub const fn leaf_en_clear(i: usize) -> u64 {
    BASE + 0x1400 + (i as u64) * 4
}
/// `NV_VIRTUAL_FUNCTION_PRIV_CPU_INTR_TOP(0)`.
pub const TOP: u64 = BASE + 0x1600;
/// `NV_VIRTUAL_FUNCTION_PRIV_CPU_INTR_TOP_EN_SET(0)`.
pub const TOP_EN_SET: u64 = BASE + 0x1608;
/// `NV_VIRTUAL_FUNCTION_PRIV_CPU_INTR_TOP_EN_CLEAR(0)`.
pub const TOP_EN_CLEAR: u64 = BASE + 0x1610;
/// `NV_VIRTUAL_FUNCTION_PRIV_CPU_INTR_LEAF_TRIGGER`, which raises a
/// vector in hardware. Twelve bits of vector number.
pub const LEAF_TRIGGER: u64 = BASE + 0x1640;

/// `NV_VIRTUAL_FUNCTION_PRIV_CPU_INTR_LEAF__SIZE_1`.
pub const LEAVES: usize = 8;
/// Two leaves to a subtree, so four of them cover the eight leaves this
/// part has. The field is wide enough for sixty-four.
pub const SUBTREES: usize = LEAVES / 2;
pub const VECTORS: usize = LEAVES * 32;
/// Every subtree this part has, which is what the working driver masks
/// and unmasks around a service pass.
pub const ALL_SUBTREES: u32 = (1 << SUBTREES) - 1;

pub const fn leaf_of(vector: usize) -> usize {
    vector / 32
}
pub const fn bit_of(vector: usize) -> u32 {
    1u32 << (vector % 32)
}
pub const fn subtree_of(leaf: usize) -> usize {
    leaf / 2
}

/// `MC_ENGINE_IDX_GSP` from NVIDIA's `engine_idx.h`. Used to pick this
/// card's firmware processor out of the table it sends us.
pub const ENGINE_GSP: u16 = 49;

/// A few engine indices worth naming when the table is printed. Not all
/// one hundred and sixty-seven: the ones this driver has reason to
/// recognise, plus the ones whose absence would be surprising.
pub fn engine_name(index: u16) -> &'static str {
    match index {
        0 => "null", 1 => "timer", 2 => "display", 3 => "framebuffer",
        4 => "fifo", 7 => "bus", 8 => "power manager", 11 => "bif",
        13 => "privring", 14 => "pmu", 15..=24 => "copy engine",
        35 => "vic", 36 => "isohub", 41 => "c2c", 42 => "ltc",
        43 => "fbhub", 44 => "hda codec", 45 => "gmmu", 46 => "sec2",
        47 => "fsp", 48 => "nvlink", 49 => "firmware processor (gsp)",
        58 => "replayable fault", 59 => "access counter",
        60 => "non-replayable fault", 63 => "info fault",
        _ => "",
    }
}

// ---- what the handler needs, and nothing it can wait on -------------

/// BAR0's virtual address, or zero if the tree is not up.
///
/// The handler cannot be given an argument - `claim_vector` takes a
/// bare `fn()`, because the processor does not tell a handler which
/// vector it was entered for and the table that makes them distinct is
/// built at compile time. So the window it needs is here, and the
/// handler reads it rather than being handed it.
static WINDOW: AtomicU64 = AtomicU64::new(0);

/// Which bits in each leaf this driver has armed, and will therefore
/// clear. Bits outside this are read and reported and left alone: they
/// belong to engines nobody has enabled, and clearing them would be
/// taking something that is not ours.
static OWNED: [AtomicU32; LEAVES] = [const { AtomicU32::new(0) }; LEAVES];

/// How many times each vector has been serviced.
static COUNTS: [AtomicU64; VECTORS] = [const { AtomicU64::new(0) }; VECTORS];

/// Every bit ever seen pending in each leaf, owned or not.
static SEEN: [AtomicU32; LEAVES] = [const { AtomicU32::new(0) }; LEAVES];
/// What each leaf read on the most recent pass.
static LAST: [AtomicU32; LEAVES] = [const { AtomicU32::new(0) }; LEAVES];
/// Every subtree ever seen pending in `TOP`.
static TOP_SEEN: AtomicU32 = AtomicU32::new(0);
/// Passes that found nothing of ours pending. One or two is a race with
/// a poll; a stream of them is an interrupt nothing acknowledges, which
/// on a level-triggered source is a live-lock.
static EMPTY_PASSES: AtomicU64 = AtomicU64::new(0);
/// Passes in total.
static PASSES: AtomicU64 = AtomicU64::new(0);
/// Empty passes in a row. Reset by any pass that clears something.
static EMPTY_IN_A_ROW: AtomicU64 = AtomicU64::new(0);
/// Set when the subtrees were turned off to stop a storm.
static STORMED: AtomicU32 = AtomicU32::new(0);

/// How many passes in a row may find nothing of ours before the tree is
/// turned off.
///
/// A source behind an armed vector that cannot be cleared re-asserts
/// the moment the subtrees are enabled at the end of a pass, which
/// delivers another message, which starts another pass. The main thread
/// does make progress between them - the handler is short and returns -
/// but it makes it at a few instructions per interrupt, which from
/// outside is indistinguishable from a hang with no cause.
///
/// So the tree gives up instead. A thousand is far above anything a
/// working card produces: the whole of nouveau's trace is five thousand
/// one hundred and twenty-seven passes across three seconds, every one
/// of them with something in it.
const STORM: u64 = 1000;

/// A cap on passes in total, for a storm the one above cannot see.
///
/// `EMPTY_IN_A_ROW` catches a vector nobody can acknowledge. It does
/// not catch the opposite: a vector this driver *does* clear in the leaf
/// while whatever raised it is still asserting underneath. Every pass
/// then reports having handled something, the counter above never
/// accumulates, and the machine delivers interrupts at the rate the
/// card can send them while the main thread advances a few instructions
/// between each.
///
/// That is exactly the shape of routing `SWGEN0` into the tree without
/// also clearing it in the falcon. `also_clear` is the fix; this is the
/// floor under the fix being wrong.
///
/// A hundred thousand against nouveau's 5,127 in three seconds of
/// driver load. Nothing legitimate in a boot of this length comes near
/// it.
const TOTAL_STORM: u64 = 100_000;

/// A register to clear when one particular vector is serviced, and the
/// bits to write into it.
///
/// The tree's leaf bit is downstream of whatever actually raised it. On
/// the firmware processor that is `SWGEN0` in the falcon's own
/// `IRQSTAT`, which is level-triggered: clearing the leaf alone leaves
/// the source asserting and the leaf sets again immediately.
///
/// One vector's worth, because one is what is needed and an array of
/// 256 would be 6 KiB of mostly zero. Stored as the vector plus one so
/// that zero means "nothing registered".
static ACK_VECTOR: AtomicU32 = AtomicU32::new(0);
static ACK_AT: AtomicU64 = AtomicU64::new(0);
static ACK_BITS: AtomicU32 = AtomicU32::new(0);

/// Have the handler clear `bits` at BAR0 offset `at` whenever `vector`
/// is serviced, before it clears the leaf.
pub fn also_clear(vector: usize, at: u64, bits: u32) {
    ACK_AT.store(at, Ordering::SeqCst);
    ACK_BITS.store(bits, Ordering::SeqCst);
    ACK_VECTOR.store(vector as u32 + 1, Ordering::SeqCst);
}

pub fn clears_too() -> Option<(usize, u64, u32)> {
    match ACK_VECTOR.load(Ordering::Relaxed) {
        0 => None,
        v => Some((v as usize - 1, ACK_AT.load(Ordering::Relaxed),
                   ACK_BITS.load(Ordering::Relaxed))),
    }
}

#[inline]
fn read_at(window: u64, offset: u64) -> u32 {
    // Safety: `window` is only ever set by `start`, from a mapped
    // aperture that outlives it, and every offset in this file is
    // inside the first sixteen megabytes of BAR0.
    unsafe { core::ptr::read_volatile((window + offset) as *const u32) }
}

#[inline]
fn write_at(window: u64, offset: u64, value: u32) {
    // Safety: as above.
    unsafe { core::ptr::write_volatile((window + offset) as *mut u32, value) }
}

/// The interrupt handler.
///
/// Runs with interrupts off, from the IDT, and must not take a lock or
/// allocate. It reads the tree, clears the bits this driver owns, and
/// counts. Waking whoever is waiting is the counter: a waiter watches
/// `events` and does not need to be touched from in here.
pub fn serviced() {
    let window = WINDOW.load(Ordering::Relaxed);
    if window == 0 {
        return;
    }
    PASSES.fetch_add(1, Ordering::Relaxed);

    // Mask the whole tree for the pass, as the working driver does.
    // Not for mutual exclusion - this core already has interrupts off -
    // but because the sources are level-triggered behind it: a second
    // engine raising its bit between the read of TOP and the write of
    // LEAF would otherwise deliver a message for something this pass is
    // about to clear.
    write_at(window, TOP_EN_CLEAR, ALL_SUBTREES);

    let top = read_at(window, TOP);
    TOP_SEEN.fetch_or(top, Ordering::Relaxed);

    let mut handled = false;
    for subtree in 0..SUBTREES {
        if top & (1 << subtree) == 0 {
            continue;
        }
        for leaf_index in [subtree * 2, subtree * 2 + 1] {
            let raw = read_at(window, leaf(leaf_index));
            SEEN[leaf_index].fetch_or(raw, Ordering::Relaxed);
            LAST[leaf_index].store(raw, Ordering::Relaxed);
            let ours = raw & OWNED[leaf_index].load(Ordering::Relaxed);
            if ours == 0 {
                continue;
            }
            let mut bits = ours;
            while bits != 0 {
                let bit = bits.trailing_zeros() as usize;
                bits &= bits - 1;
                COUNTS[leaf_index * 32 + bit].fetch_add(1, Ordering::Relaxed);
                // The source under the leaf, where one is registered.
                // Before the leaf, because clearing the leaf first
                // leaves a window in which the still-asserting source
                // sets it again and the write below clears a bit that
                // was set after it was read.
                let want = ACK_VECTOR.load(Ordering::Relaxed);
                if want != 0 && want as usize - 1 == leaf_index * 32 + bit {
                    write_at(window, ACK_AT.load(Ordering::Relaxed),
                             ACK_BITS.load(Ordering::Relaxed));
                }
            }
            // Write-one-to-clear, and only ours. A read-modify-write
            // here would clear every pending bit in the leaf including
            // the ones belonging to engines this driver has not
            // enabled.
            write_at(window, leaf(leaf_index), ours);
            handled = true;
        }
    }

    if PASSES.load(Ordering::Relaxed) >= TOTAL_STORM {
        STORMED.store(1, Ordering::Relaxed);
        return;
    }
    if handled {
        EMPTY_IN_A_ROW.store(0, Ordering::Relaxed);
    } else {
        EMPTY_PASSES.fetch_add(1, Ordering::Relaxed);
        if EMPTY_IN_A_ROW.fetch_add(1, Ordering::Relaxed) + 1 >= STORM {
            // Left masked deliberately. Whoever brought the tree up can
            // see `stormed` and say so; turning it back on from here
            // would just do this again.
            STORMED.store(1, Ordering::Relaxed);
            return;
        }
    }
    write_at(window, TOP_EN_SET, ALL_SUBTREES);
}

// ---- bringing it up -------------------------------------------------

/// Disable every vector and every subtree, then re-enable the subtrees.
///
/// The order matters: subtrees off first, so that clearing the leaves
/// cannot deliver anything half way through, and subtrees back on last,
/// when every leaf is known to be disabled. A card coming out of
/// firmware has bits latched from whatever the video BIOS and the
/// booter did.
pub fn quieten(card: &crate::nvidia::Card) {
    card.write(TOP_EN_CLEAR, ALL_SUBTREES);
    for index in 0..LEAVES {
        card.write(leaf_en_clear(index), 0xFFFF_FFFF);
        // Writing zero to a set register sets nothing. The working
        // driver does it and so does this, so that a trace of the two
        // can be compared without a missing line to account for.
        card.write(leaf_en_set(index), 0);
        OWNED[index].store(0, Ordering::Relaxed);
    }
    STORMED.store(0, Ordering::Relaxed);
    EMPTY_IN_A_ROW.store(0, Ordering::Relaxed);
    ACK_VECTOR.store(0, Ordering::Relaxed);
    card.write(TOP_EN_SET, ALL_SUBTREES);
}

/// Clear a vector if it is latched, then enable it.
pub fn arm(card: &crate::nvidia::Card, vector: usize) {
    if vector >= VECTORS {
        return;
    }
    let (index, bit) = (leaf_of(vector), bit_of(vector));
    card.write(leaf(index), bit);
    card.write(leaf_en_set(index), bit);
    OWNED[index].fetch_or(bit, Ordering::Relaxed);
}

/// Disable a vector. Does not clear it: a latched bit on a disabled
/// vector is information, and the next `arm` clears it anyway.
pub fn disarm(card: &crate::nvidia::Card, vector: usize) {
    if vector >= VECTORS {
        return;
    }
    let (index, bit) = (leaf_of(vector), bit_of(vector));
    card.write(leaf_en_clear(index), bit);
    OWNED[index].fetch_and(!bit, Ordering::Relaxed);
}

/// Raise a vector in hardware, as an engine would.
///
/// `NV_VIRTUAL_FUNCTION_PRIV_CPU_INTR_LEAF_TRIGGER_VECTOR` is twelve
/// bits. This is the only way to test the delivery path without an
/// engine's cooperation, and the only way to tell an interrupt that was
/// never delivered from one that was never raised.
pub fn trigger(card: &crate::nvidia::Card, vector: usize) {
    card.write(LEAF_TRIGGER, (vector as u32) & 0xFFF);
}

/// Hand the handler its window. Called once the card's BAR0 is mapped
/// and before the MSI is enabled.
///
/// Refuses a window too small to hold the block, which is the only
/// bounds check the handler gets: `Aperture::read32` asserts, and an
/// assert inside an interrupt handler turns a register at the wrong
/// offset into a panic with an interrupt frame on top of it. Checking
/// once here, where there is somebody to tell, is worth more than
/// checking on every access where there is not.
pub fn start(card: &crate::nvidia::Card) -> bool {
    let needed = LEAF_TRIGGER + 4;
    if card.regs.len < needed {
        return false;
    }
    WINDOW.store(card.regs.virt, Ordering::SeqCst);
    true
}

/// Take the window away, so a handler that arrives after the aperture
/// is gone reads nothing rather than unmapped memory.
pub fn stop() {
    WINDOW.store(0, Ordering::SeqCst);
}

pub fn events(vector: usize) -> u64 {
    if vector >= VECTORS {
        return 0;
    }
    COUNTS[vector].load(Ordering::Relaxed)
}
pub fn passes() -> u64 {
    PASSES.load(Ordering::Relaxed)
}
pub fn empty_passes() -> u64 {
    EMPTY_PASSES.load(Ordering::Relaxed)
}
pub fn seen(index: usize) -> u32 {
    SEEN.get(index).map_or(0, |s| s.load(Ordering::Relaxed))
}
pub fn last(index: usize) -> u32 {
    LAST.get(index).map_or(0, |s| s.load(Ordering::Relaxed))
}
pub fn owned(index: usize) -> u32 {
    OWNED.get(index).map_or(0, |s| s.load(Ordering::Relaxed))
}
pub fn top_seen() -> u32 {
    TOP_SEEN.load(Ordering::Relaxed)
}
/// Whether the tree was turned off to stop a storm of interrupts that
/// nothing could acknowledge.
pub fn stormed() -> bool {
    STORMED.load(Ordering::Relaxed) != 0
}

pub fn is_up() -> bool {
    WINDOW.load(Ordering::Relaxed) != 0
}
