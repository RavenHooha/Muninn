//! The Radeon, read-only to begin with.
//!
//! ## Why this chip and not the other one
//!
//! Two graphics devices are in this laptop and the discrete one is
//! what a game needs. This is the other one, and it is first for a
//! single reason: AMD publishes the register definitions and the
//! instruction set, and `amdgpu` is readable when something does not
//! behave. Every fact in this file can be checked against a document.
//! Nothing about the Ampere card can, beyond what it answers when
//! asked.
//!
//! What is learned here transfers. A command ring, a page table for a
//! device, a fence, and a memory manager that knows the difference
//! between what the processor can see and what the card can see are the
//! same four problems on both.
//!
//! ## Why there is no write function in this file
//!
//! This chip may be scanning out the screen you are reading. Earlier
//! today this kernel reset an audio controller that happened to live
//! inside a display device, and an external monitor stopped being
//! detected until the machine was drained of standby power.
//!
//! The lesson taken was not "be careful". It was that a guard you
//! have to remember is not a guard. So this module exposes reads and
//! no writes at all: there is nothing here to get wrong. A write path
//! arrives when there is something specific to write, and it arrives
//! with a refusal for the display block built into it rather than
//! beside it.
//!
//! ## What the register window is
//!
//! `BAR5`, 512 KiB, which on this generation holds every block's
//! registers at an offset assigned per intellectual-property block -
//! the graphics core, the memory hub, the display core, the
//! microcontrollers. AMD's own headers address them in units of four
//! bytes, so a register documented at `0x263F` is at byte `0x98FC`.
//! That factor of four is the single easiest thing to get wrong here
//! and it is wrong silently, so it is named rather than inlined.

use crate::aperture::{self, Aperture, Caching};
use alloc::string::String;
use alloc::vec::Vec;

/// AMD's headers count registers in dwords. Multiply.
pub const DWORD: u64 = 4;

/// The indirect access pair, at the very bottom of the register window.
///
/// Two registers that between them reach anything the card can address,
/// including its own memory: an address goes in `INDEX`, and `DATA`
/// then reads or writes whatever is there. Setting the top bit of the
/// address selects device memory rather than register space, and
/// `INDEX_HI` carries the bits above thirty-one.
///
/// This is the only write in this file, and it is a write to an
/// address register rather than to the device proper - nothing is put
/// anywhere, something is pointed at. `DATA` is read and never
/// written, so there is no path here that can change the card's state
/// beyond which address it would read next. That distinction is the
/// whole reason this is acceptable while the display write path is
/// still absent.
const MM_INDEX: u64 = 0x00;
const MM_DATA: u64 = 0x04;
const MM_INDEX_HI: u64 = 0x18;
/// The bit that means "device memory", not "register".
const INDIRECT_VRAM: u32 = 0x8000_0000;

/// What the discovery table begins with.
///
/// Searched for rather than computed, because finding where the card's
/// memory ends needs a register whose offset is in the discovery table
/// - which is the thing being looked for. A signature breaks that
/// circle: it is four bytes that will not appear by accident, and the
/// structure behind it says where everything else is.
///
/// This was `0x53445049` on the reasoning that the signature spelled
/// `IPDS`. It does not spell anything. The right value turned up in
/// the output of the search that was looking for the wrong one: a scan
/// of the plausible memory sizes printed what it found at each, and
/// `0x28211407` sat at exactly the documented offset below 512 MiB
/// while everything above read as all ones. Printing what was there
/// rather than only whether it matched is the only reason that was
/// visible.
pub const DISCOVERY_SIGNATURE: u32 = 0x2821_1407;

/// How far below the top of the card's memory the table sits.
pub const DISCOVERY_BELOW_TOP: u64 = 64 * 1024;

pub struct Card {
    /// `BAR5`: the register window.
    pub regs: Aperture,
    /// `BAR0`: the window onto the card's own memory. Not mapped -
    /// 256 MiB of it, and nothing yet needs to look through it.
    pub frame_aperture: u64,
    pub frame_size: u64,
    /// `BAR2`: the doorbells a command ring is rung through.
    pub doorbells: u64,
    pub doorbell_size: u64,
    pub id: u16,
}

impl Card {
    /// One register, by byte offset.
    pub fn read(&self, off: u64) -> u32 {
        if off + 4 > self.regs.len {
            return u32::MAX;
        }
        self.regs.read32(off)
    }

    /// One register, by the dword index AMD's documentation uses.
    pub fn reg(&self, index: u64) -> u32 {
        self.read(index * DWORD)
    }

    /// Read one dword of the card's own memory, through the indirect
    /// pair.
    ///
    /// # Why this is not a general-purpose accessor
    /// It writes two address registers and reads one data register,
    /// and there is deliberately no counterpart that writes `DATA`.
    /// Reaching the card's memory to read it is a different act from
    /// being able to change it, and only the first is wanted yet.
    pub fn read_memory(&self, at: u64) -> u32 {
        self.regs.write32(MM_INDEX_HI, (at >> 31) as u32);
        self.regs.write32(MM_INDEX, (at as u32 & 0x7FFF_FFFF) | INDIRECT_VRAM);
        self.regs.read32(MM_DATA)
    }

    pub fn describe(&self) -> String {
        alloc::format!(
            "{} - registers {} KiB, memory window {} MiB, doorbells {} KiB",
            part(self.id),
            self.regs.len / 1024,
            self.frame_size / (1024 * 1024),
            self.doorbell_size / 1024
        )
    }
}

/// What the device id says it is.
///
/// Only the parts this machine could have. A table of every Radeon
/// would be a table copied from somewhere, and the one entry that
/// matters here was read off the bus.
pub fn part(id: u16) -> &'static str {
    match id {
        0x1681 => "Cezanne - Radeon Vega, GFX9, DCN 2.1",
        0x1638 => "Renoir - Radeon Vega, GFX9, DCN 2.1",
        0x164C => "Lucienne",
        0x15E7 => "Barcelo",
        _ => "an AMD display adapter",
    }
}

/// Map the register window. Reads only.
pub fn open<M>(
    d: &crate::pci::Device,
    mapper: &mut M,
    frames: &mut (impl x86_64::structures::paging::FrameAllocator<
        x86_64::structures::paging::Size4KiB> + ?Sized),
) -> Option<Card>
where
    M: x86_64::structures::paging::Mapper<x86_64::structures::paging::Size4KiB>
        + x86_64::structures::paging::Mapper<x86_64::structures::paging::Size2MiB>
        + x86_64::structures::paging::Mapper<x86_64::structures::paging::Size1GiB>,
{
    // No `wake` and no `enable`. The firmware has this device in D0
    // with memory decode and bus master already on - it is driving
    // something - and changing its power state to find out whether we
    // can is the kind of experiment that costs a display.
    let phys = d.bar(5)?;
    let size = d.bar_size(5)?;
    if phys < 0x10_0000 || size < 0x1000 {
        return None;
    }
    let regs = aperture::map(phys, size, Caching::Uncached, mapper, frames)?;

    Some(Card {
        regs,
        frame_aperture: d.bar(0).unwrap_or(0),
        frame_size: d.bar_size(0).unwrap_or(0),
        doorbells: d.bar(2).unwrap_or(0),
        doorbell_size: d.bar_size(2).unwrap_or(0),
        id: d.id,
    })
}

/// What a sampled address answered.
///
/// Fewer kinds than the Ampere card needs, because this one does not
/// have a sentinel for "the read did not land" - a block that is not
/// powered or not permitted reads as zero or as ones here, which is
/// less informative and at least is not mistakable for data.
#[derive(Clone, Copy, PartialEq)]
pub enum Answer {
    Data(u32),
    Zero,
    Nothing,
}

impl Answer {
    fn of(v: u32) -> Answer {
        match v {
            0 => Answer::Zero,
            u32::MAX => Answer::Nothing,
            _ => Answer::Data(v),
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Answer::Data(_) => "data",
            Answer::Zero => "zero",
            Answer::Nothing => "all ones",
        }
    }
}

pub struct Run {
    pub from: u64,
    pub to: u64,
    pub kind: Answer,
    pub first: u32,
}

/// Where the card's description of itself begins, if it can be found.
///
/// Walked from a given point downwards in strides, looking for the
/// signature. The table lives near the top of the card's memory, and
/// how much memory there is would normally be read from a register
/// whose address is in the table - so the search starts from a
/// supposed size and works down rather than assuming either.
///
/// Returns the address the signature was found at, and how many
/// places were looked.
pub fn find_discovery(card: &Card, top: u64, back: u64, stride: u64) -> (Option<u64>, u64) {
    let mut looked = 0u64;
    let mut at = top;
    while at > top.saturating_sub(back) && at >= stride {
        if card.read_memory(at) == DISCOVERY_SIGNATURE {
            return (Some(at), looked + 1);
        }
        looked += 1;
        at -= stride;
    }
    (None, looked)
}

/// Find where the card's memory ends, by reading it.
///
/// Not from a register - the register that says so is identified by
/// the discovery table, which is below the end. So: read a dword near
/// the top of each size an integrated adapter is plausibly given and
/// see which ones answer. Memory that is there returns something;
/// memory that is not returns all ones, because nothing decodes it.
///
/// Measured rather than assumed, and the measurement is cheap.
pub fn memory_size(card: &Card) -> u64 {
    const MIB: u64 = 1024 * 1024;
    let mut biggest = 0u64;
    for mb in [128u64, 256, 512, 1024, 2048, 3072, 4096, 6144, 8192, 12288, 16384] {
        let top = mb * MIB;
        if card.read_memory(top - DISCOVERY_BELOW_TOP) != u32::MAX {
            biggest = top;
        }
    }
    biggest
}

/// Sample the register window and report it as runs.
///
/// The same instrument that was built for the other card, and for the
/// same reason: a register map is a thing to measure before it is a
/// thing to look up. Which regions answer, where the boundaries fall,
/// and what sits at the start of each is the shape of the device, and
/// it is available before any document is.
pub fn sweep(card: &Card, step: u64) -> Vec<Run> {
    let mut runs: Vec<Run> = Vec::new();
    let mut at = 0u64;
    while at + 4 <= card.regs.len {
        let kind = Answer::of(card.read(at));
        let value = card.read(at);
        match runs.last_mut() {
            // Runs of data are not merged on value, only on kind:
            // two different numbers are still two registers that
            // answered, and collapsing them by value would hide the
            // boundary between two blocks that both work.
            Some(last) if last.kind == kind || matches!((last.kind, kind),
                (Answer::Data(_), Answer::Data(_))) => {
                last.to = at;
            }
            _ => runs.push(Run { from: at, to: at, kind, first: value }),
        }
        at += step;
    }
    runs
}
