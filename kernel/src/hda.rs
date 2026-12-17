//! Intel High Definition Audio - the controller, and asking a codec
//! who it is.
//!
//! ## Why this is a relief after the graphics card
//!
//! HD Audio is *published*. Intel's specification is public, it has
//! been stable since 2004, and every sound device in a PC since then
//! speaks it - Intel's, AMD's, NVIDIA's HDMI audio, and the emulator's.
//! Nothing here was reverse engineered; it is written from a document.
//!
//! ## The shape of it
//!
//! Two layers, and keeping them apart is most of understanding this.
//!
//! The **controller** is the PCI device. It owns registers, DMA
//! engines, and two ring buffers in main memory: `CORB`, which carries
//! commands out, and `RIRB`, which carries responses back. It knows
//! nothing about sound.
//!
//! The **codecs** are on a serial link behind the controller, up to
//! fifteen of them. A codec is a tree of *widgets* - converters,
//! pins, mixers - and every question and instruction is a 32-bit
//! *verb* naming a codec, a widget, a command and a payload. The
//! controller just carries them.
//!
//! So the first real milestone is not sound. It is a verb going out
//! through `CORB` and an answer coming back through `RIRB`, which
//! proves the rings are built, the DMA addresses are the ones the
//! device sees, and a codec is alive on the far end.
//!
//! ## What the rings are
//!
//! Both are circular buffers in memory the device reads and writes
//! directly. The controller holds a read pointer for `CORB` and a
//! write pointer for `RIRB`; software holds the other end of each. A
//! command is written at the write pointer, the pointer is advanced,
//! and the controller notices. The response appears in `RIRB` with the
//! codec's address attached, because responses can arrive out of order
//! and unsolicited ones arrive with no command at all.

use crate::aperture::{self, Aperture, Caching};
use crate::dma;
use alloc::vec::Vec;

/// Global capabilities, read-only. How many streams the controller has.
const GCAP: u64 = 0x00;
/// Global control. Bit 0 is the reset, held low until released.
const GCTL: u64 = 0x08;
/// Which codecs answered after reset, one bit each.
const STATESTS: u64 = 0x0E;
/// CORB: address, size, write pointer, read pointer, control.
const CORBLBASE: u64 = 0x40;
const CORBUBASE: u64 = 0x44;
const CORBWP: u64 = 0x48;
const CORBRP: u64 = 0x4A;
const CORBCTL: u64 = 0x4C;
const CORBSIZE: u64 = 0x4E;
/// RIRB: the same, the other way.
const RIRBLBASE: u64 = 0x50;
const RIRBUBASE: u64 = 0x54;
const RIRBWP: u64 = 0x58;
const RIRBCNT: u64 = 0x5A;
const RIRBCTL: u64 = 0x5C;
const RIRBSIZE: u64 = 0x5E;
/// RIRB status. Bit 0 is set when a response has arrived, and it is
/// write-one-to-clear. Left set, some controllers stop delivering -
/// which looks exactly like a codec that answered once and died.
const RIRBSTS: u64 = 0x5D;

/// `CORBCTL`/`RIRBCTL` bit 1: let the engine run.
const RUN: u8 = 1 << 1;
/// `CORBRP` bit 15: reset the read pointer, then wait for it to read
/// back set, then clear it and wait for that. A handshake rather than
/// a write, because the controller has to see it.
const PTR_RESET: u16 = 1 << 15;

/// Verbs this uses. A verb is `(codec << 28) | (widget << 20) |
/// (command << 8) | payload`, with the command twelve bits and the
/// payload eight - or the command four bits and the payload sixteen,
/// which is why `SET_` commands come in two shapes.
const GET_PARAMETER: u32 = 0xF00;
/// Parameters, the payload to `GET_PARAMETER`.
pub const VENDOR_ID: u8 = 0x00;
pub const REVISION_ID: u8 = 0x02;
pub const SUBORDINATE_NODE_COUNT: u8 = 0x04;
pub const FUNCTION_GROUP_TYPE: u8 = 0x05;

pub struct Controller {
    pub regs: Aperture,
    corb: dma::Buffer,
    rirb: dma::Buffer,
    /// Where the next command goes.
    corb_wp: u16,
    /// Where the next response will be.
    rirb_rp: u16,
    /// How many entries each ring holds.
    entries: u16,
    /// Which codec addresses answered after reset.
    pub present: u16,
}

impl Controller {
    fn r8(&self, o: u64) -> u8 {
        unsafe { core::ptr::read_volatile((self.regs.virt + o) as *const u8) }
    }
    fn w8(&self, o: u64, v: u8) {
        unsafe { core::ptr::write_volatile((self.regs.virt + o) as *mut u8, v) }
    }
    fn r16(&self, o: u64) -> u16 {
        unsafe { core::ptr::read_volatile((self.regs.virt + o) as *const u16) }
    }
    fn w16(&self, o: u64, v: u16) {
        unsafe { core::ptr::write_volatile((self.regs.virt + o) as *mut u16, v) }
    }
    fn r32(&self, o: u64) -> u32 {
        self.regs.read32(o)
    }
    fn w32(&self, o: u64, v: u32) {
        self.regs.write32(o, v)
    }

    /// How many output, input and bidirectional streams it has.
    pub fn streams(&self) -> (u8, u8, u8) {
        let g = self.r16(GCAP);
        (((g >> 12) & 0xF) as u8, ((g >> 8) & 0xF) as u8, ((g >> 3) & 0x1F) as u8)
    }

    /// Bring the controller out of reset.
    ///
    /// The reset bit is low while held and the controller clears it
    /// itself when ready, so this is a wait and not a delay. The
    /// specification asks for at least 521 microseconds after it comes
    /// up before the codecs have finished announcing themselves, which
    /// is what `STATESTS` collects.
    fn reset(&mut self) -> bool {
        // Into reset, and wait for it to be believed.
        self.w32(GCTL, self.r32(GCTL) & !1);
        if !self.wait(|c| c.r32(GCTL) & 1 == 0) {
            return false;
        }
        // Out of reset, and wait for the controller to say so.
        self.w32(GCTL, self.r32(GCTL) | 1);
        if !self.wait(|c| c.r32(GCTL) & 1 == 1) {
            return false;
        }
        // The codecs need time to answer; STATESTS accumulates them.
        crate::time::spin_ms(1);
        self.present = self.r16(STATESTS);
        true
    }

    fn wait(&self, done: impl Fn(&Controller) -> bool) -> bool {
        let until = crate::time::cycles() + crate::time::hz() / 10;
        while crate::time::cycles() < until {
            if done(self) {
                return true;
            }
            core::hint::spin_loop();
        }
        false
    }

    /// Build the command and response rings.
    ///
    /// Size is negotiated rather than chosen: the controller says in
    /// the top bits of `CORBSIZE` which sizes it supports, and 256
    /// entries is what everything real offers. Each `CORB` entry is
    /// four bytes and each `RIRB` entry is eight.
    fn rings(&mut self) -> bool {
        // Stop both engines before touching their addresses.
        self.w8(CORBCTL, 0);
        self.w8(RIRBCTL, 0);

        let corb_phys = self.corb.phys;
        let rirb_phys = self.rirb.phys;
        self.w32(CORBLBASE, corb_phys as u32);
        self.w32(CORBUBASE, (corb_phys >> 32) as u32);
        self.w32(RIRBLBASE, rirb_phys as u32);
        self.w32(RIRBUBASE, (rirb_phys >> 32) as u32);

        // 256 entries, which is value 2 in the low two bits.
        self.w8(CORBSIZE, (self.r8(CORBSIZE) & !0x03) | 0x02);
        self.w8(RIRBSIZE, (self.r8(RIRBSIZE) & !0x03) | 0x02);
        self.entries = 256;

        // The read pointer reset is a handshake: set the bit, wait for
        // the controller to echo it, clear it, wait for that too.
        // Writing it and moving on leaves the pointer wherever it was.
        self.w16(CORBRP, PTR_RESET);
        if !self.wait(|c| c.r16(CORBRP) & PTR_RESET != 0) {
            return false;
        }
        self.w16(CORBRP, 0);
        if !self.wait(|c| c.r16(CORBRP) & PTR_RESET == 0) {
            return false;
        }

        self.w16(CORBWP, 0);
        self.corb_wp = 0;
        // Writing the write pointer back to itself with bit 15 set
        // clears RIRB's, which is a different convention for no reason
        // anyone has written down.
        self.w16(RIRBWP, PTR_RESET);
        self.rirb_rp = 0;
        // How many responses before the controller raises an
        // interrupt - and, less obviously, how many it will accept
        // before deciding the response ring is full and refusing to
        // fetch any more commands.
        //
        // This was 1, meaning "tell me about every response", which
        // for a driver that polls is the worst possible choice: the
        // controller delivered one answer, considered the ring full,
        // and stopped reading CORB. The symptom was a codec that
        // answered the first question and went silent, with CORBRP
        // frozen one behind CORBWP while both engines reported
        // running.
        //
        // Nothing waits on the interrupt here, so the count is set
        // high. The ring holds 256 and software empties it as it goes.
        self.w16(RIRBCNT, 0xFF);

        self.w8(CORBCTL, RUN);
        self.w8(RIRBCTL, RUN);
        true
    }

    /// Send one verb and wait for its answer.
    ///
    /// Polled. An interrupt would be better and is not needed to find
    /// out what a codec is - this runs a handful of times at startup,
    /// not per sample.
    pub fn verb(&mut self, codec: u8, widget: u8, command: u32, payload: u32) -> Option<u32> {
        let verb = ((codec as u32 & 0xF) << 28)
            | ((widget as u32 & 0xFF) << 20)
            | ((command & 0xFFF) << 8)
            | (payload & 0xFF);

        // Advance first, write at the new position: entry zero is
        // where the controller starts reading and writing it before
        // the pointer moves means sending it twice.
        self.corb_wp = (self.corb_wp + 1) % self.entries;
        unsafe {
            let slot = (self.corb.at.as_u64() + self.corb_wp as u64 * 4) as *mut u32;
            core::ptr::write_volatile(slot, verb);
        }
        self.w16(CORBWP, self.corb_wp);

        // The response arrives when the controller's write pointer
        // moves off ours.
        //
        // Waiting for it to equal exactly the next slot was wrong: if
        // two responses land - an unsolicited one, or any overlap -
        // the pointer passes that value and the comparison never comes
        // true again. Waiting for *different* cannot be stepped over.
        let was = self.rirb_rp;
        if !self.wait(|c| c.r16(RIRBWP) & 0xFF != was) {
            // Acknowledge even here. The status bit gates the
            // controller's willingness to fetch, so leaving it latched
            // after one timeout turns a slow answer into a dead
            // interface for every verb after it.
            self.w8(RIRBSTS, 0x05);
            return None;
        }
        self.rirb_rp = (self.rirb_rp + 1) % self.entries;
        let answer = unsafe {
            let slot = (self.rirb.at.as_u64() + self.rirb_rp as u64 * 8) as *const u32;
            core::ptr::read_volatile(slot)
        };
        // Acknowledge, or the next response never gets announced.
        self.w8(RIRBSTS, 0x05);
        Some(answer)
    }

    /// Ask a codec for one of its parameters.
    pub fn parameter(&mut self, codec: u8, widget: u8, which: u8) -> Option<u32> {
        self.verb(codec, widget, GET_PARAMETER, which as u32)
    }

    /// Every codec address that answered the reset.
    pub fn codecs(&self) -> Vec<u8> {
        (0..15u8).filter(|i| self.present & (1 << i) != 0).collect()
    }
}

/// Find the controller, map it, reset it and build its rings.
pub fn open<M>(
    d: &crate::pci::Device,
    mapper: &mut M,
    frames: &mut (impl x86_64::structures::paging::FrameAllocator<
        x86_64::structures::paging::Size4KiB> + ?Sized),
) -> Option<Controller>
where
    M: x86_64::structures::paging::Mapper<x86_64::structures::paging::Size4KiB>
        + x86_64::structures::paging::Mapper<x86_64::structures::paging::Size2MiB>
        + x86_64::structures::paging::Mapper<x86_64::structures::paging::Size1GiB>,
{
    d.wake();
    // Bus master, because the rings are in main memory and the
    // controller fetches them itself. Without it the commands sit
    // there and nothing ever answers.
    d.enable();

    let phys = d.bar(0)?;
    let size = d.bar_size(0)?;
    let regs = aperture::map(phys, size, Caching::Uncached, mapper, frames)?;

    // 256 four-byte commands and 256 eight-byte responses. Uncached,
    // because both sides write them and neither should be reading a
    // cache line the other has not seen. The specification wants each
    // aligned to 128 bytes.
    let corb = dma::alloc(256 * 4, 128, dma::Caching::Uncached, mapper)?;
    let rirb = dma::alloc(256 * 8, 128, dma::Caching::Uncached, mapper)?;

    let mut c = Controller {
        regs, corb, rirb,
        corb_wp: 0, rirb_rp: 0, entries: 256, present: 0,
    };
    if !c.reset() {
        return None;
    }
    if !c.rings() {
        return None;
    }
    Some(c)
}

/// The controller's own view of its rings, for when a verb goes
/// unanswered and guessing has already failed twice.
pub fn pointers(c: &Controller) -> (u16, u16, u16, u8, u8, u8) {
    (
        c.r16(CORBWP) & 0xFF,
        c.r16(CORBRP) & 0xFF,
        c.r16(RIRBWP) & 0xFF,
        c.r8(RIRBSTS),
        c.r8(CORBCTL),
        c.r8(RIRBCTL),
    )
}
