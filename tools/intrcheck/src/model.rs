//! A model of the card's interrupt block, with no card in it.
//!
//! The semantics are the ones `nvintr.rs` documents, and they are
//! written here from the documentation rather than from the driver, so
//! that a driver which disagrees with the documentation fails instead
//! of agreeing with itself:
//!
//! - `LEAF(i)` is **write-one-to-clear**. A write clears the bits that
//!   are set in it and leaves the rest. A write of zero does nothing.
//! - `LEAF_EN_SET(i)` sets enables; `LEAF_EN_CLEAR(i)` clears them.
//!   Both are write-one; neither affects status.
//! - The enables gate **delivery**, not latching. A vector that is not
//!   enabled still sets its status bit.
//! - `TOP` is read-only and derived: subtree *n* is pending when any
//!   bit is both set and enabled in leaf *2n* or leaf *2n+1*.
//! - `TOP_EN_SET` / `TOP_EN_CLEAR` gate whether a pending subtree can
//!   deliver a message, and do not change what `TOP` reads.
//! - `LEAF_TRIGGER` takes a twelve-bit vector and sets its status bit,
//!   as an engine would.
//!
//! Plus the two things outside the block that the driver has to get
//! right, modelled so that forgetting them is a failure here rather
//! than a silent card:
//!
//! - the PCI re-arm. Message-signalled delivery is **once per edge**;
//!   the model will not deliver a second message until the re-arm
//!   register is written.
//! - the engine's retrigger, which re-sends the engine's message.

use std::collections::BTreeMap;
use std::sync::Mutex;

pub const BASE: u64 = 0x00b8_0000;
pub const LEAVES: usize = 8;
pub const SUBTREES: usize = 4;

/// Where the driver's two outboard registers live, so the model can
/// tell "the driver re-armed" from "the driver wrote somewhere".
pub const REARM: u64 = 0x0008_8704;
pub const RETRIGGER: u64 = 0x0011_03e8;
/// The falcon's IRQSCLR, the source under leaf 4 bit 27.
pub const IRQSCLR: u64 = 0x0011_0004;

#[derive(Default)]
pub struct Block {
    pub status: [u32; LEAVES],
    pub enabled: [u32; LEAVES],
    pub top_enabled: u32,
    /// The falcon cause, as a bitmask. Only SWGEN0 (bit 6) is modelled.
    pub source: u32,
    /// Whether the PCI side will carry another message.
    pub pci_armed: bool,
    /// Counters, so a test can assert on behaviour rather than state.
    pub rearms: u64,
    pub retriggers: u64,
    pub delivered: u64,
    pub writes: BTreeMap<u64, u64>,
    /// Set when the driver writes a leaf bit it does not own. The
    /// harness decides what that means; the model only notices.
    pub foreign_clears: u64,
    pub owned_by_driver: [u32; LEAVES],
    /// Set when a vector was enabled while the driver had not yet
    /// claimed it. The window is a few instructions wide and cannot be
    /// seen from outside the driver - but it can be seen from *inside
    /// the write that opens it*, which is here.
    pub enabled_unclaimed: u64,
    /// A source that re-asserts its leaf bit whenever it is cleared
    /// while the cause is still set - the level reading of SWGEN0, kept
    /// so a test can run the driver against the model it does *not*
    /// believe and see what happens.
    pub level_source: bool,
}

static BLOCK: Mutex<Option<Block>> = Mutex::new(None);

pub fn reset() {
    let mut b = Block::default();
    b.pci_armed = true;
    *BLOCK.lock().unwrap() = Some(b);
}

pub fn with<R>(f: impl FnOnce(&mut Block) -> R) -> R {
    let mut guard = BLOCK.lock().unwrap();
    f(guard.as_mut().expect("model::reset() first"))
}

fn leaf_index(offset: u64, base: u64) -> Option<usize> {
    let rel = offset.checked_sub(BASE + base)?;
    if rel % 4 != 0 {
        return None;
    }
    let i = (rel / 4) as usize;
    if i < LEAVES { Some(i) } else { None }
}

/// Which subtrees have something both pending and enabled.
pub fn top_of(b: &Block) -> u32 {
    let mut top = 0;
    for s in 0..SUBTREES {
        if (b.status[s * 2] & b.enabled[s * 2]) != 0
            || (b.status[s * 2 + 1] & b.enabled[s * 2 + 1]) != 0
        {
            top |= 1 << s;
        }
    }
    top
}

/// Whether the card would send a message right now.
pub fn would_deliver(b: &Block) -> bool {
    b.pci_armed && (top_of(b) & b.top_enabled) != 0
}

pub fn read(_window: u64, offset: u64) -> u32 {
    with(|b| {
        if let Some(i) = leaf_index(offset, 0x1000) {
            return b.status[i];
        }
        if let Some(i) = leaf_index(offset, 0x1200) {
            return b.enabled[i];
        }
        if let Some(i) = leaf_index(offset, 0x1400) {
            return b.enabled[i];
        }
        match offset {
            x if x == BASE + 0x1600 => top_of(b),
            x if x == BASE + 0x1608 || x == BASE + 0x1610 => b.top_enabled,
            IRQSCLR => b.source,
            _ => 0,
        }
    })
}

pub fn write(_window: u64, offset: u64, value: u32) {
    with(|b| {
        *b.writes.entry(offset).or_insert(0) += 1;
        if let Some(i) = leaf_index(offset, 0x1000) {
            // Write-one-to-clear, and notice anything cleared that the
            // driver never claimed.
            let foreign = value & !b.owned_by_driver[i];
            if foreign & b.status[i] != 0 {
                b.foreign_clears += 1;
            }
            b.status[i] &= !value;
            // The level reading, if a test asked for it: a cause still
            // asserted re-sets the bit at once.
            if b.level_source && b.source != 0 && i == 4 {
                b.status[4] |= 1 << 27;
            }
            return;
        }
        if let Some(i) = leaf_index(offset, 0x1200) {
            // The moment of truth for the claim ordering. If the driver
            // enables a vector it has not claimed, a message delivered
            // now finds nothing it owns: it would not clear the leaf,
            // would not count the pass as handled, and *would* re-arm
            // the PCI side - leaving TOP set and the next message
            // immediate.
            let newly = value & !b.enabled[i];
            if newly & !crate::nvintr::owned(i) != 0 {
                b.enabled_unclaimed += 1;
            }
            b.enabled[i] |= value;
            return;
        }
        if let Some(i) = leaf_index(offset, 0x1400) {
            b.enabled[i] &= !value;
            return;
        }
        match offset {
            x if x == BASE + 0x1608 => b.top_enabled |= value,
            x if x == BASE + 0x1610 => b.top_enabled &= !value,
            x if x == BASE + 0x1640 => {
                let v = (value & 0xFFF) as usize;
                if v < LEAVES * 32 {
                    b.status[v / 32] |= 1 << (v % 32);
                }
            }
            REARM => {
                b.pci_armed = true;
                b.rearms += 1;
            }
            RETRIGGER => {
                b.retriggers += 1;
                // Re-send the engine's message: if a cause is still
                // asserted, its leaf bit comes back.
                if b.source & (1 << 6) != 0 {
                    b.status[4] |= 1 << 27;
                }
            }
            IRQSCLR => b.source &= !value,
            _ => {}
        }
    })
}

/// The firmware raises its signal: the cause asserts and the leaf bit
/// latches, whether or not anything is enabled.
pub fn firmware_signals() {
    with(|b| {
        b.source |= 1 << 6;
        b.status[4] |= 1 << 27;
    });
}

/// Take one message off the wire, if the card would send one. Models
/// once-per-edge delivery: after this the PCI side is unarmed until the
/// driver re-arms it.
pub fn take_message() -> bool {
    with(|b| {
        if !would_deliver(b) {
            return false;
        }
        b.pci_armed = false;
        b.delivered += 1;
        true
    })
}
