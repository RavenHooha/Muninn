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

/// Where the card's own ROM appears inside its register window.
///
/// Not a guess and not read out of a document - found in a log this
/// kernel had already written. The register sweep samples one dword
/// per four kilobytes across the whole sixteen megabytes of `BAR0`,
/// and the run beginning here reported `0xeb7faa55`. Little-endian
/// that is `55 AA 7f eb`: the option ROM signature, a length of 127
/// blocks of 512 bytes, and the jump instruction every option ROM
/// starts with.
///
/// So the video ROM is reachable by reading the window this kernel
/// already maps, with no configuration write, no aperture to enable,
/// and nothing touching a card that may be driving the screen. An hour
/// went into an ACPI method for bytes that were already on disk, which
/// is an argument for reading your own logs before writing anything.
pub const ROM_WINDOW: u64 = 0x0030_0000;
/// How far it runs.
///
/// 512 KiB, and the first guess of 256 was wrong in a way that was
/// invisible until the image was parsed: the dump had a valid header,
/// a PCIR structure and a BIT table, and looked complete. Its own
/// pointers then reached 0x7e141 - past the end of what had been read
/// - so every table it indexed resolved to nothing and the board
/// strings came back empty.
///
/// 512 was wrong too, and for the third time in the same way. The
/// image parsed, the BIT table parsed, the board strings came back -
/// and the falcon ucode table, the one thing this is now needed for,
/// was not in it. Its pointer reads 0x7e0db, which looked like it
/// fitted inside 512 KiB and does not: that pointer is relative to the
/// expansion ROM, which on this card starts 0x14800 further in, so the
/// table is at roughly 0x928db.
///
/// The sweep settles the real length, and had already settled it
/// before any of these guesses. Data runs from 0x300000 to 0x391fff,
/// the page after that reads zero, and from 0x393000 nothing answers
/// at all. So the ROM window is 0x93000 bytes - 588 KiB - and the last
/// page of it is read because the table sits at the very end of what
/// answers, not comfortably inside it.
///
/// What all three mistakes share: a dump that parses is not a dump
/// that is complete, and every one of them was a pointer reaching past
/// the end of what had been read. The length is not in the header -
/// the 65024 it states describes only the first chained image.
pub const ROM_SPAN: u64 = 0x93000;

pub struct Card {
    pub regs: Aperture,
    pub boot0: u32,
}

/// NVIDIA's answer when a register read does not land.
///
/// The host interface returns `0xBADF____` rather than failing, with
/// the low bits saying something about why. This machine produces at
/// least three: `0xBADF5040`, `0xBADF1100` and `0xBADF2024`.
///
/// It matters because `0xBADF5040` looks exactly like data. Printing
/// it as a register value invites reasoning about bits that were
/// never read, which is worse than printing nothing.
///
/// ## What it does not mean
///
/// It was called "not powered" here, and that was wrong. Sweeping
/// this card's register space in both multiplexer modes settled it:
/// with the panel on the discrete card - the card demonstrably awake
/// and scanning out a display - the same addresses return the same
/// sentinel. Of 4,096 sampled addresses, six changed between the two
/// modes, all of them in the display block, and none of them changed
/// between answering and not.
///
/// So this is about access and not about power. The likely mechanism
/// is the privilege ring refusing reads to blocks a driver has not
/// brought up, which is a thing a running card does as readily as a
/// sleeping one. Said as "no answer" below, because what is actually
/// known is that the read did not land.
pub const NO_ANSWER: u32 = 0xBADF_0000;

pub fn answered(v: u32) -> bool {
    v & 0xFFFF_0000 != NO_ANSWER
}

/// A register value, or why there is none.
pub fn show(v: u32) -> String {
    if answered(v) {
        format!("{:#010x}", v)
    } else {
        format!("{:#010x} (no answer - the read did not land)", v)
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

/// The card's own temperature sensor, in PTHERM. Published for no card
/// of this family: the address and the fields are facts from nouveau's
/// Pascal support, which later cards were found to keep. Bits 16:3 are
/// the temperature in 32nds of a degree - so the integer degrees begin
/// at bit 8 - bit 29 says the sensor has a reading, and bit 30 that the
/// reading is a shadow of it: what this card gives, bits 31 and 30 with
/// no 29 (2026-12-28: 0xc0004ed0 to 0xc0005720, 78.8 degrees rising to
/// hold at 86 or so under load, moving every time). Only ever read.
pub const THERM_SENSOR: u64 = 0x02_0460;

/// Tenths of a degree Celsius from the sensor's register, or None for a
/// read that did not land, a sensor with nothing to say, or a number no
/// running card has.
pub const fn sensor_tenths(v: u32) -> Option<u32> {
    if v & 0xFFFF_0000 == NO_ANSWER || v == u32::MAX || v & (3 << 29) == 0 {
        return None;
    }
    let tenths = (v & 0x1_FFF8) * 10 / 256;
    if tenths >= 50 && tenths <= 1250 { Some(tenths) } else { None }
}

const _: () = {
    // 61.5 degrees; 86.5, as this card says it; one with no reading; no
    // answer at all.
    assert!(matches!(sensor_tenths(0x2000_3D80), Some(615)));
    assert!(matches!(sensor_tenths(0xC000_5690), Some(865)));
    assert!(sensor_tenths(0x0000_3D80).is_none());
    assert!(sensor_tenths(0xBADF_5040).is_none());
    assert!(sensor_tenths(u32::MAX).is_none());
};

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

    /// Write a register.
    ///
    /// The first write this kernel has ever made to a graphics card,
    /// and it is deliberately unguarded here rather than wrapped in a
    /// list of permitted offsets - a whitelist in this function would
    /// be a second place to keep the same knowledge, and the place
    /// that knows which register may be written is the code that knows
    /// why it is writing it.
    ///
    /// What that means for a caller: there is no undo. This card is
    /// driving a display. A write to the wrong offset does not
    /// usually fault, it changes something - a clock, a power gate, a
    /// memory timing - and the first sign of it is a machine that has
    /// stopped. Every call to this is preceded by a read that proves
    /// the offset is what it is believed to be.
    pub fn write(&self, off: u64, v: u32) {
        self.regs.write32(off, v);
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
    // BAR1, the window onto the card's memory, write-combining: what the
    // kernel checks its BAR1 tables through, and what a program's
    // CPU-visible VRAM is mapped from (VRAM.md, BAR1). Write-combining
    // here as everywhere it is mapped, so no page has two cache types.
    if let (Some(p1), Some(s1)) = (d.bar(1), d.bar_size(1)) {
        if let Some(a) = aperture::map(p1, s1, Caching::WriteCombining, mapper, frames) {
            BAR1_PHYS.store(a.phys, core::sync::atomic::Ordering::Release);
            BAR1_VIRT.store(a.virt, core::sync::atomic::Ordering::Release);
            BAR1_LEN.store(a.len, core::sync::atomic::Ordering::Release);
        }
    }
    Some(Card { regs, boot0 })
}

static BAR1_PHYS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
static BAR1_VIRT: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
static BAR1_LEN: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// The card's BAR1 as mapped at open: (physical, kernel address, bytes).
pub fn bar1() -> Option<(u64, u64, u64)> {
    use core::sync::atomic::Ordering::Acquire;
    let (p, v, l) = (BAR1_PHYS.load(Acquire), BAR1_VIRT.load(Acquire), BAR1_LEN.load(Acquire));
    (p != 0 && v != 0 && l != 0).then_some((p, v, l))
}

impl Card {
    /// The card's ROM, read a byte at a time out of the register
    /// window.
    ///
    /// Read as dwords because the window is a register aperture and a
    /// byte read of one is not guaranteed to be honoured - some blocks
    /// return the containing dword regardless of the size asked for,
    /// which turns a byte-wise copy into every fourth byte repeated.
    pub fn rom(&self, want: usize) -> alloc::vec::Vec<u8> {
        let mut out = alloc::vec::Vec::with_capacity(want);
        let mut at = 0u64;
        while out.len() < want && ROM_WINDOW + at + 4 <= self.regs.len {
            let word = self.read(ROM_WINDOW + at);
            out.extend_from_slice(&word.to_le_bytes());
            at += 4;
        }
        out.truncate(want);
        out
    }

    /// How long the ROM says it is, from its own header: a signature,
    /// then a length in units of 512 bytes.
    pub fn rom_length(&self) -> Option<usize> {
        let head = self.read(ROM_WINDOW);
        if head & 0xFFFF != 0xAA55 {
            return None;
        }
        let blocks = ((head >> 16) & 0xFF) as usize;
        if blocks == 0 { None } else { Some(blocks * 512) }
    }
}

/// What a sampled address answered.
#[derive(Clone, Copy, PartialEq)]
pub enum Answer {
    /// A value. Something is there and powered.
    Data(u32),
    /// Zero, which is a legal value and also what an undriven bus
    /// reads, so it is counted apart from data rather than with it.
    Zero,
    /// `0xBADF____`. The read did not land. Not necessarily a block
    /// that is off: this card answers the same way for much of its
    /// register space while it is awake and driving a display.
    NoAnswer(u32),
    /// All ones. Nothing decodes this address at all.
    Nothing,
}

impl Answer {
    fn of(v: u32) -> Answer {
        if v == u32::MAX {
            Answer::Nothing
        } else if !answered(v) {
            Answer::NoAnswer(v)
        } else if v == 0 {
            Answer::Zero
        } else {
            Answer::Data(v)
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Answer::Data(_) => "data",
            Answer::Zero => "zero",
            Answer::NoAnswer(_) => "no answer",
            Answer::Nothing => "nothing",
        }
    }

    fn same_kind(self, other: Answer) -> bool {
        core::mem::discriminant(&self) == core::mem::discriminant(&other)
    }
}

/// One stretch of the register space that answered the same way.
pub struct Run {
    pub from: u64,
    pub to: u64,
    pub kind: Answer,
    /// The first value in the run, for a run of data.
    pub first: u32,
}

/// The names nouveau gives the blocks of NVIDIA's register space.
///
/// Approximate on purpose: these are the classic base addresses and
/// the boundaries have moved between generations. They are here to
/// make a map readable, not to be relied on.
pub fn block(off: u64) -> &'static str {
    match off {
        0x000000..=0x000FFF => "PMC, master control",
        0x001000..=0x0017FF => "PBUS",
        0x002000..=0x002FFF => "PFIFO, old",
        0x009000..=0x009FFF => "PTIMER",
        0x00A000..=0x00AFFF => "PRMIO",
        0x00C800..=0x00CFFF => "PRIV ring",
        0x010000..=0x01FFFF => "PGPIO and friends",
        0x020000..=0x020FFF => "PTHERM",
        0x021000..=0x021FFF => "PTHERM",
        0x022400..=0x0227FF => "PFUSE",
        0x070000..=0x070FFF => "PFLUSH",
        0x088000..=0x08FFFF => "PPCI, configuration mirror",
        // Order matters here and did not use to. A match takes the
        // first arm that fits, so the PMU falcon's line sat below a
        // range that already covered it and never once printed - every
        // sweep labelled the power microcontroller as part of the
        // memory controller. The narrow ranges go first.
        0x10A000..=0x10AFFF => "PMU falcon",
        0x100000..=0x10FFFF => "PFB, memory controller",
        // Named from the headers, because these are now read on
        // purpose: four pages of the firmware processor, the RISC-V
        // half one page in, and the register the card's own firmware
        // reports its boot progress through.
        0x110000..=0x110FFF => "GSP falcon",
        0x111000..=0x111FFF => "GSP risc-v",
        0x112000..=0x113FFF => "GSP, rest of the window",
        0x118000..=0x118FFF => "GFW boot progress",
        0x114000..=0x11FFFF => "PFB",
        0x120000..=0x12FFFF => "PCOUNTER",
        0x137000..=0x137FFF => "PCLOCK",
        0x400000..=0x4FFFFF => "PGRAPH",
        0x600000..=0x6FFFFF => "PDISPLAY",
        0x700000..=0x7FFFFF => "PRAMIN window",
        _ => "",
    }
}

/// Where in each page the sweep probes.
///
/// Offset zero alone is not enough, and the cost of learning that was
/// a wrong map. `NV_FALCON2_GSP_BASE` is at 0x111000 and the lowest
/// register in that window is `MOD_SEL` at 0x180 - offset zero is a
/// hole, and a hole answers `0xbadf....` exactly as an unpowered block
/// does. So the sweep called the firmware processor's second page
/// dead, and that reading went into an argument about where the
/// processor was. The page was live the whole time; reading 0x111180
/// at the prompt returned `rsa-3k`, which is a register answering.
///
/// A page is called dead only if every one of these is silent. They
/// are spread across the page rather than bunched at the start,
/// because a window's registers cluster wherever its designer put
/// them and the first 256 bytes are a common place to put nothing.
const PROBES: [u64; 4] = [0x000, 0x100, 0x180, 0x380];

/// Sample the register space and report what answered where.
///
/// A handful of reads per `step` bytes rather than per register.
/// Sixteen megabytes is four million registers, each an uncached round
/// trip across PCIe, which would be minutes - and reading every
/// register a card has is a way to find the ones with side effects. A
/// few samples per page give the shape of what is alive, which is the
/// question.
///
/// Runs of the same answer are collapsed, so the result is a map of a
/// dozen regions rather than four thousand lines.
pub fn sweep(card: &Card, step: u64) -> alloc::vec::Vec<Run> {
    let mut runs: alloc::vec::Vec<Run> = alloc::vec::Vec::new();
    let mut at = 0u64;
    while at + 4 <= card.regs.len {
        // The first probe that answers with data decides the page. If
        // none does, the page is reported as the first probe saw it,
        // which keeps the old behaviour for genuinely dead blocks and
        // preserves the value that says so.
        let mut answer = Answer::of(card.read(at));
        for off in PROBES.iter().skip(1) {
            if matches!(answer, Answer::Data(_)) {
                break;
            }
            let probe = at + off;
            if probe + 4 > card.regs.len || *off >= step {
                continue;
            }
            let seen = Answer::of(card.read(probe));
            if matches!(seen, Answer::Data(_)) {
                answer = seen;
            }
        }
        match runs.last_mut() {
            Some(r) if r.kind.same_kind(answer) && r.to + step == at => r.to = at,
            _ => runs.push(Run {
                from: at,
                to: at,
                kind: answer,
                first: match answer {
                    Answer::Data(v) | Answer::NoAnswer(v) => v,
                    _ => 0,
                },
            }),
        }
        at += step;
    }
    runs
}
