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
    // Corrected by the card itself. This was recorded as Cezanne,
    // Vega, GFX9 from the device id alone; the discovery table then
    // reported GC version 10.3.3 and a display unit at 3.1.3, which is
    // RDNA2 and DCN 3.1 - a different architecture and a considerably
    // faster one. An identifier looked up in a table of names is worth
    // less than a version number read out of the silicon.
    match id {
        0x1681 => "Rembrandt - Radeon 680M, RDNA2 (GC 10.3), DCN 3.1",
        0x1638 => "Cezanne - Radeon Vega, GFX9",
        0x164C => "Lucienne - Radeon Vega, GFX9",
        0x15E7 => "Barcelo - Radeon Vega, GFX9",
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

// ---- what the card says it is made of --------------------------------

/// The signature of the table inside the binary, as opposed to the
/// binary's own.
///
/// Two signatures, and the confusion between them cost a boot. The
/// outer header starts with `0x28211407`; the IP discovery table
/// *inside* it starts with `0x53445049`, which does spell `IPDS`. The
/// first search looked for the inner one at the outer one's address.
pub const TABLE_SIGNATURE: u32 = 0x5344_5049;

/// One block of the chip, as it describes itself.
pub struct Block {
    /// What kind of block. The numbering is AMD's and is stable across
    /// generations, which is the whole point of it.
    pub hw_id: u16,
    /// Which one of them, where there is more than one.
    pub instance: u8,
    pub major: u8,
    pub minor: u8,
    pub revision: u8,
    /// Where its registers are. More than one because a block can be
    /// reached through several windows - a privileged one and an
    /// unprivileged one, typically.
    pub bases: Vec<u64>,
}

impl Block {
    pub fn name(&self) -> &'static str {
        match self.hw_id {
            1 => "MP1, a microcontroller",
            2 => "MP2, a microcontroller",
            3 => "THM, thermal",
            4 => "SMUIO, the system management interface",
            5 => "FUSE",
            6 => "CLKA, a clock block",
            10 => "PWR, power",
            11 => "GC, the graphics core",
            12 => "VCN, video encode and decode",
            13 => "AUDIO_AZ, the display audio",
            14 => "ACP, the audio co-processor",
            15 => "DCI, display",
            16 => "DCO, display",
            18 => "DCEAZ, display audio",
            21 => "VPE, video processing",
            24 => "IOHC, the host bridge",
            28 => "L2IMU",
            34 => "MMHUB, the memory hub",
            35 => "ATHUB, the address translation hub",
            36 => "DBGU_NBIO",
            37 => "DFX",
            38 => "DBGU0",
            39 => "DBGU1",
            40 => "OSSSYS",
            41 => "HDP, the host data path",
            42 => "SDMA0, a copy engine",
            43 => "SDMA1, a copy engine",
            44 => "ISP, the image signal processor",
            45 => "DBGU_IO",
            46 => "DF, the data fabric",
            47 => "CLKB, a clock block",
            48 => "FCH, the chipset",
            49 => "DFX_DAP",
            50 => "L1IMU_PCIE",
            51 => "L1IMU_NBIF",
            52 => "L1IMU_IOAGR",
            67 => "FCH_USB_PD, the Type-C power delivery controller",
            68 => "SDMA2, a copy engine",
            69 => "SDMA3, a copy engine",
            70 => "PCIE",
            80 => "PCS",
            89 => "DDCL",
            90 => "SST",
            91 => "LSDMA",
            100 => "IOAGR",
            108 => "NBIF, the bus interface",
            124 => "IOAPIC",
            128 => "SYSTEMHUB",
            150 => "UMC, the memory controller",
            168 => "SATA",
            170 => "USB",
            200 => "XGMI",
            216 => "XGBE, the network interface",
            255 => "MP0, the platform security processor",
            271 => "DMU, the display management unit",
            272 => "DIO, display I/O",
            274 => "DAZ, display audio",
            294 => "ATU",
            295 => "AIGC",
            _ => "unknown",
        }
    }
}

/// What the card said about itself.
pub struct Description {
    pub major: u16,
    pub minor: u16,
    pub size: u16,
    /// Where each of the seven tables sits, as (offset, size). Zero
    /// offset means the card does not carry that one.
    pub tables: [(u16, u16); 7],
    pub table_version: u16,
    pub dies: u16,
    pub blocks: Vec<Block>,
}

/// Read and take apart the table the card carries describing itself.
///
/// Addresses here are offsets from the start of the table, which is
/// what the card's own pointers are relative to - not from the start
/// of its memory. Getting that wrong produces offsets that look
/// plausible and land in the middle of nothing.
pub fn describe(card: &Card, at: u64) -> Option<Description> {
    // Read by dwords through the indirect pair, into a buffer, because
    // taking a structure apart one indirect read at a time means two
    // register writes per field.
    let read = |off: u64| card.read_memory(at + off);
    let byte = |buf: &Vec<u32>, off: usize| -> u8 {
        ((buf[off / 4] >> ((off % 4) * 8)) & 0xFF) as u8
    };
    let half = |buf: &Vec<u32>, off: usize| -> u16 {
        byte(buf, off) as u16 | ((byte(buf, off + 1) as u16) << 8)
    };
    let word = |buf: &Vec<u32>, off: usize| -> u32 {
        half(buf, off) as u32 | ((half(buf, off + 2) as u32) << 16)
    };

    if read(0) != DISCOVERY_SIGNATURE {
        return None;
    }
    // The binary header is 0x0c bytes plus seven eight-byte entries.
    // Read enough for it and for the whole IP table, which its own
    // size field will confirm.
    let mut buf: Vec<u32> = Vec::new();
    for i in 0..(16 * 1024 / 4) {
        buf.push(read(i as u64 * 4));
    }

    let major = half(&buf, 4);
    let minor = half(&buf, 6);
    let size = half(&buf, 10);
    // Seven slots are declared, and this card fills three. The rest
    // are not zero - the first table begins immediately after the ones
    // that are used, so reading all seven walks into it and reports
    // its signature bytes as a table at 0x5049. So: read until an
    // entry would start at or past the first table's own offset.
    let mut tables = [(0u16, 0u16); 7];
    let mut first = u16::MAX;
    for (i, t) in tables.iter_mut().enumerate() {
        let e = 12 + i * 8;
        if e as u16 >= first {
            break;
        }
        let at = half(&buf, e);
        *t = (at, half(&buf, e + 4));
        if at != 0 && at < first {
            first = at;
        }
    }

    // Table zero is the IP discovery table.
    let table = tables[0].0 as usize;
    if table == 0 || word(&buf, table) != TABLE_SIGNATURE {
        return Some(Description {
            major, minor, size, tables,
            table_version: 0, dies: 0, blocks: Vec::new(),
        });
    }
    let table_version = half(&buf, table + 4);
    // Signature, version, size, *id*, then the die count. The id is a
    // four-byte field and forgetting it reported 24527 dies, which is
    // the top half of the id read as a count.
    let dies = half(&buf, table + 12);

    // Each die's header sits where the die list says, as an offset
    // from the start of the whole table rather than from the IP one.
    let mut blocks = Vec::new();
    for d in 0..dies.min(16) as usize {
        let entry = table + 14 + d * 4;
        let where_ = half(&buf, entry + 2) as usize;
        if where_ == 0 || where_ + 4 >= buf.len() * 4 {
            continue;
        }
        let count = half(&buf, where_ + 2);
        let mut off = where_ + 4;
        for _ in 0..count.min(256) {
            if off + 8 >= buf.len() * 4 {
                break;
            }
            let hw_id = half(&buf, off);
            let instance = byte(&buf, off + 2);
            let bases_n = byte(&buf, off + 3) as usize;
            let major_v = byte(&buf, off + 4);
            let minor_v = byte(&buf, off + 5);
            let revision = byte(&buf, off + 6);
            let mut bases = Vec::new();
            for b in 0..bases_n.min(16) {
                bases.push(word(&buf, off + 8 + b * 4) as u64);
            }
            // A record with no identity is the end of a malformed
            // list, and walking past it invents blocks.
            if hw_id == 0 && bases_n == 0 {
                break;
            }
            blocks.push(Block {
                hw_id, instance,
                major: major_v, minor: minor_v, revision,
                bases,
            });
            off += 8 + bases_n * 4;
        }
    }

    Some(Description { major, minor, size, tables, table_version, dies, blocks })
}
