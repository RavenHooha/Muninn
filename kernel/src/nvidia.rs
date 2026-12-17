//! Reading what the graphics card says about itself.
//!
//! ## Where this knowledge comes from
//!
//! NVIDIA publishes nothing. Every register name here was established
//! by the nouveau project over about twenty years of reverse
//! engineering, and the names are theirs. What is written below is the
//! *layout* of a few registers - which bits hold what - which is a
//! fact about silicon rather than anyone's expression of it, and the
//! code reading them is this kernel's own.
//!
//! ## `PMC_BOOT_0`
//!
//! Offset zero of the first register window, and the oldest register
//! NVIDIA has. It has held the chip's identity since the RIVA 128 in
//! 1997, which makes it the one register every driver reads first and
//! the only one whose format is certain across generations:
//!
//! ```text
//!   bits 28:20   chipset        0x176 is GA106
//!   bits 19:16   minor revision
//!   bits  7:0    revision
//! ```
//!
//! That it can be read at all proves a good deal: the aperture is
//! mapped at the right physical address, the mapping is uncached so
//! the read reaches the device, the card is in D0 with its memory
//! decode enabled, and the window is the register BAR rather than one
//! of the memory apertures. A wrong answer to any of those gives all
//! ones, all zeros, or nonsense - not a plausible chip id.
//!
//! ## What this does not do
//!
//! Nothing is written. Every register read here is one nouveau reads
//! during probing, before it touches anything, and reading them has no
//! effect on a card that is otherwise idle. This is the card
//! describing itself, not a driver starting it.

use crate::aperture::{self, Aperture, Caching};
use alloc::format;
use alloc::string::String;

/// The chip's identity. Offset zero, always.
pub const BOOT_0: u64 = 0x0000_0000;
/// Which engines are powered. Nouveau's `PMC_ENABLE`.
pub const PMC_ENABLE: u64 = 0x0000_0200;
/// Pending interrupts at the master controller.
pub const PMC_INTR: u64 = 0x0000_0100;
/// Whether those interrupts are allowed out.
pub const PMC_INTR_EN: u64 = 0x0000_0140;

pub struct Card {
    pub regs: Aperture,
    pub boot0: u32,
}

/// NVIDIA's answer when a register read does not land.
///
/// The host interface returns `0xBADF____` rather than failing, with
/// the low bits saying something about why. A block that is not
/// powered, a privilege ring that has not been started, an address
/// behind an engine that is asleep - all of them come back in this
/// family, and nouveau treats the whole of it as "no answer".
///
/// It matters because `0xBADF5040` looks exactly like data. Printing
/// it as a register value invites reasoning about bits that were
/// never read, which is worse than printing nothing.
pub const NO_ANSWER: u32 = 0xBADF_0000;

pub fn answered(v: u32) -> bool {
    v & 0xFFFF_0000 != NO_ANSWER
}

/// A register value, or why there is none.
pub fn show(v: u32) -> String {
    if answered(v) {
        format!("{:#010x}", v)
    } else {
        format!("{:#010x} (no answer - that block is not powered)", v)
    }
}

/// What the chipset number means.
///
/// Only the families whose numbering is settled. An unknown number is
/// reported as a number rather than guessed at - a card this does not
/// recognise is a fact worth seeing, and inventing a name for it would
/// hide exactly the case that matters.
pub fn family(chipset: u32) -> &'static str {
    match chipset {
        0x0C0..=0x0D9 => "Fermi",
        0x0E0..=0x0FF => "Kepler",
        0x100..=0x11F => "Kepler",
        0x120..=0x12F => "Maxwell",
        0x130..=0x13F => "Maxwell",
        0x140..=0x15F => "Pascal",
        0x160..=0x16F => "Volta or Turing",
        0x170..=0x17F => "Ampere",
        0x180..=0x18F => "Ada",
        _ => "unrecognised",
    }
}

/// The part number, for the ones that are known.
pub fn part(chipset: u32) -> Option<&'static str> {
    Some(match chipset {
        0x170 => "GA100",
        0x172 => "GA102",
        0x173 => "GA103",
        0x174 => "GA104",
        0x176 => "GA106",
        0x177 => "GA107",
        _ => return None,
    })
}

impl Card {
    pub fn chipset(&self) -> u32 {
        (self.boot0 & 0x1FF0_0000) >> 20
    }
    pub fn revision(&self) -> u32 {
        self.boot0 & 0xFF
    }
    pub fn minor(&self) -> u32 {
        (self.boot0 & 0x000F_0000) >> 16
    }

    /// Whether the number read looks like a chip rather than like a
    /// read that went nowhere.
    ///
    /// An unmapped or disabled device reads all ones; a mapped window
    /// with nothing behind it reads zero. Neither is a chipset.
    pub fn plausible(&self) -> bool {
        self.boot0 != 0 && self.boot0 != u32::MAX && self.chipset() >= 0x0C0
    }

    pub fn describe(&self) -> String {
        let c = self.chipset();
        match part(c) {
            // Revision in hex, which is how nouveau and NVIDIA's own
            // documentation write it - 0xa1, not 161.
            Some(p) => format!("{} ({}), revision {:#x}.{:#x}",
                p, family(c), self.minor(), self.revision()),
            None => format!("chipset {:#05x} ({}), revision {:#x}.{:#x}",
                c, family(c), self.minor(), self.revision()),
        }
    }

    pub fn read(&self, off: u64) -> u32 {
        self.regs.read32(off)
    }
}

/// Map a card's register window and ask it who it is.
///
/// Takes BAR0, which on every NVIDIA part is the register aperture -
/// 16 MiB on this one. The other two are memory windows and reading
/// offset zero of those would give whatever happens to be in video
/// memory, which is a convincing-looking number that means nothing.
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
    // D0, or the registers are powered down and read as ones.
    d.wake();
    let phys = d.bar(0)?;
    let size = d.bar_size(0)?;
    // Registers, so uncached: a cached read of a status bit answers
    // whatever it said the first time, for ever.
    let regs = aperture::map(phys, size, Caching::Uncached, mapper, frames)?;
    let boot0 = regs.read32(BOOT_0);
    Some(Card { regs, boot0 })
}
