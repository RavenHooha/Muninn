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
//! ## And then the stream
//!
//! Verbs are the control path and carry no audio. Samples travel a
//! second, separate road: a *stream*, which is one of the controller's
//! DMA engines walking a **buffer descriptor list** - a short table of
//! address-and-length pairs, in memory, that the engine reads in a
//! circle forever.
//!
//! Nothing in that engine knows which codec it is feeding. The two
//! ends are joined by a number. The descriptor gets a *stream tag* in
//! the top nibble of its control register; a converter inside the
//! codec is told the same tag; and from then on the samples the engine
//! fetches come out of that converter. Get the number wrong on either
//! side and everything still runs, reports healthy, and is silent.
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

/// Stream descriptors start here, one every `STRIDE` bytes: every
/// input stream first, then every output stream, then the
/// bidirectional ones. `GCAP` says how many of each, so the index of
/// the first output descriptor is the number of input streams and not
/// a constant.
const STREAM: u64 = 0x80;
const STRIDE: u64 = 0x20;

/// Offsets inside one stream descriptor.
///
/// Control is three bytes and status is the fourth, which is why the
/// two are written a byte at a time here: a 32-bit write to offset
/// zero would clear status bits as a side effect of setting control
/// ones, and those bits are write-one-to-clear.
const SD_CTL: u64 = 0x00;
const SD_STS: u64 = 0x03;
/// Link position in buffer: how far through the cycle the engine is.
/// The one register that answers "is this actually playing".
const SD_LPIB: u64 = 0x04;
/// Cyclic buffer length, in bytes. Must equal the descriptor lengths
/// added up, or the engine and the list disagree about where the end
/// is.
const SD_CBL: u64 = 0x08;
/// Last valid index: the highest descriptor the engine should walk
/// before wrapping. Counted from zero, so one less than the number of
/// descriptors.
const SD_LVI: u64 = 0x0C;
const SD_FIFOS: u64 = 0x10;
/// Stream format, the same sixteen bits the codec's converter is
/// given. They have to match.
const SD_FMT: u64 = 0x12;
const SD_BDPL: u64 = 0x18;
const SD_BDPU: u64 = 0x1C;

/// `SD_CTL` bit 0: stream reset, held and released as a handshake.
const SRST: u8 = 1 << 0;
/// `SD_CTL` bit 1: let this engine fetch.
const SD_RUN: u8 = 1 << 1;
/// `SD_CTL` bit 2: interrupt when a descriptor that asked to be noticed
/// is done.
const SD_IOCE: u8 = 1 << 2;

/// Interrupt control. Bit 31 lets any out at all, and below it each
/// stream has a bit by its index.
const INTCTL: u64 = 0x20;
const INT_GLOBAL: u32 = 1 << 31;

/// `SD_STS` bits, all write-one-to-clear.
///
/// `BCIS` is set when the engine finishes a descriptor that asked to
/// be noticed - whether or not interrupts are enabled, which is what
/// makes it readable from a driver that polls. `FIFOE` means the
/// engine ran out of samples, `DESE` that it could not read the list
/// at all; either one says the memory handed over is not being read
/// the way it was meant to be.
const BCIS: u8 = 1 << 2;
const FIFOE: u8 = 1 << 3;
const DESE: u8 = 1 << 4;
/// Either of the two that mean something is wrong.
pub const TROUBLE: u8 = FIFOE | DESE;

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
/// What kind of widget a node is, and what it is capable of.
pub const WIDGET_CAPS: u8 = 0x09;
/// Which sample rates and widths a converter will accept.
pub const SUPPORTED_RATES: u8 = 0x0A;
/// Whether a pin can drive a speaker, sense a plug, or carry HDMI.
pub const PIN_CAPS: u8 = 0x0C;
/// The range and step of an input amplifier, per connection.
pub const AMP_IN_CAP: u8 = 0x0D;
/// How many other widgets feed this one.
pub const CONNECTION_LIST_LENGTH: u8 = 0x0E;
/// The range and step of an output amplifier.
pub const AMP_OUT_CAP: u8 = 0x12;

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
    /// Whether this code reset the controller, or found it running.
    pub fresh: bool,
    /// Whether a codec said who it was when the controller was opened.
    pub answers: bool,
    /// What its rings' registers held before any of them was written here.
    found: Found,
}

/// The command and answer rings' registers as whoever ran before this left
/// them, with the function's command word on the bus.
///
/// Read before the first write to any of them, and said only when no codec
/// answers. By then they hold this code's own values, and what was there -
/// a ring left running on memory that is nobody's any more, a pointer in the
/// middle of being reset - is what one would most like to see.
#[derive(Clone, Copy, Default)]
struct Found {
    bus: u32,
    control: u32,
    /// Where the ring is, its write and read pointers, then its control,
    /// status and size bytes.
    corb: (u64, u16, u16, u8, u8, u8),
    /// The same for the answers, with the interrupt count where the read
    /// pointer would be: this ring's read pointer is software's.
    rirb: (u64, u16, u16, u8, u8, u8),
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
        // Only if it is down.
        //
        // A controller already out of reset is one somebody else
        // brought up, and resetting it throws away everything behind
        // it - the codec's power states, its pin settings and its
        // private registers, which on a laptop is where the
        // board-specific half of a working audio setup lives. Driving
        // a reset into hardware that is already running is how this
        // kernel spent a day resetting a display's audio controller
        // for no reason at all.
        //
        // It also makes possible the one experiment that is not
        // possible otherwise: boot the vendor's own operating system,
        // let its driver configure the codec, reboot without cutting
        // power, and read back what it left. A reset here erases the
        // evidence before the prompt appears.
        if self.r32(GCTL) & 1 == 0 {
            self.w32(GCTL, self.r32(GCTL) & !1);
            if !self.wait(|c| c.r32(GCTL) & 1 == 0) {
                return false;
            }
            self.w32(GCTL, self.r32(GCTL) | 1);
            if !self.wait(|c| c.r32(GCTL) & 1 == 1) {
                return false;
            }
            self.fresh = true;
            // The codecs need time to answer; STATESTS accumulates them.
            crate::time::spin_ms(1);
        }
        self.present = self.r16(STATESTS);
        true
    }

    /// Whether a codec says who it is.
    fn anybody(&mut self) -> bool {
        self.codecs().into_iter().any(|codec| {
            matches!(self.parameter(codec, 0, VENDOR_ID), Some(id) if id != 0 && id != u32::MAX)
        })
    }

    /// A reset after all, for a controller found running behind which
    /// nobody answers. Twice in some two hundred boots the laptop's codec
    /// did not, on 2026-12-28 and 2026-12-30, and there was no sound for as
    /// long as the machine was on. What `reset` keeps by leaving the
    /// controller alone is worth nothing then.
    ///
    /// One reset was not always enough: on 2026-12-31 the codec said it was
    /// there after it and answered nothing, three boots in seven. So the
    /// link is held down longer each time and the codec given longer to
    /// come up, six times at the most, and what the controller's rings say
    /// of a command that went unanswered is written down.
    ///
    /// Six times only while it may be the codec that is slow. In five starts
    /// of twelve the command was still in the ring after each reset, never
    /// read by the controller: such a command has not been on the link, the
    /// codec has had nothing to be slow about, and after the second reset
    /// that finds it so the link is left alone.
    ///
    /// `asked` is for `why`, which does this to a controller that works.
    fn start_over(&mut self, asked: bool) -> bool {
        let mut good = false;
        for attempt in 0..6u32 {
            let ms = 1u64 << attempt;
            // Nothing may be under way: neither the rings nor a stream.
            self.w8(CORBCTL, 0);
            self.w8(RIRBCTL, 0);
            let (o, i, b) = self.streams();
            for s in 0..o + i + b {
                self.engine(s).run(false);
            }
            self.w16(STATESTS, 0x7FFF);
            self.w32(GCTL, self.r32(GCTL) & !1);
            if !self.wait(|c| c.r32(GCTL) & 1 == 0) {
                return false;
            }
            // The link's clock has to have been off for a hundred
            // microseconds; a millisecond the first time, and twice as
            // long each time after.
            crate::time::spin_ms(ms);
            self.w32(GCTL, self.r32(GCTL) | 1);
            if !self.wait(|c| c.r32(GCTL) & 1 == 1) {
                return false;
            }
            // They have 521 microseconds to say that they are there, and
            // are given longer; and longer again before they are asked.
            crate::time::spin_ms(ms);
            self.wait(|c| c.r16(STATESTS) != 0);
            self.present = self.r16(STATESTS);
            self.fresh = true;
            good = self.rings();
            crate::time::spin_ms(ms * 4 - 4);
            let anybody = good && self.anybody();
            crate::serial_println!("  hda: {}; reset {} (the link down {} ms, {} ms before asking), codecs {:#06x}: {}",
                if asked { "asked for" } else { "no codec answered on a controller found running" },
                attempt + 1, ms, ms * 5 - 4, self.present,
                match (anybody, asked) {
                    (true, false) => "one does now",
                    (true, true) => "one answers",
                    (false, _) => "still none",
                });
            self.answers = anybody;
            if anybody {
                break;
            }
            let (corb_wp, corb_rp, rirb_wp, rirb_sts, corb_ctl, rirb_ctl) = pointers(self);
            crate::serial_println!("  hda:   its rings: commands written to {} and read to {}, answers written to {}; running {:#04x} and {:#04x}, status {:#04x}",
                corb_wp, corb_rp, rirb_wp, corb_ctl, rirb_ctl, rirb_sts);
            if corb_rp != corb_wp && attempt >= 1 {
                crate::serial_println!("  hda:   the command was never read out of the ring, so it is not the link that is wanting: no more resets of it");
                break;
            }
        }
        good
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
        // Stop both engines before touching their addresses, and see them
        // stopped. The specification says of each run bit that the engine
        // may not stop at once, that the bit reads 0 when it truly has,
        // and that software must read that 0; and of each base address
        // that it must not be written while the engine runs. A controller
        // found running has rings that somebody else started.
        self.w8(CORBCTL, 0);
        self.w8(RIRBCTL, 0);
        self.wait(|c| (c.r8(CORBCTL) | c.r8(RIRBCTL)) & RUN == 0);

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
        self.send(codec, widget, ((command & 0xFFF) << 8) | (payload & 0xFF))
    }

    /// The same, for the handful of commands that take a wide payload.
    ///
    /// A verb has twenty bits for the command and its argument, split
    /// one of two ways: twelve bits of command and eight of payload,
    /// or four and sixteen. Setting a converter's format needs all
    /// sixteen - sample rate, width and channel count are packed into
    /// one word - and so does a gain, which carries two channel
    /// selects, an index and a mute alongside the number.
    pub fn verb16(&mut self, codec: u8, widget: u8, command: u32, payload: u32) -> Option<u32> {
        self.send(codec, widget, ((command & 0xF) << 16) | (payload & 0xFFFF))
    }

    /// Put one command on the ring and wait for its answer.
    fn send(&mut self, codec: u8, widget: u8, body: u32) -> Option<u32> {
        let verb = ((codec as u32 & 0xF) << 28)
            | ((widget as u32 & 0xFF) << 20)
            | (body & 0x000F_FFFF);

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
    /// `STATESTS` is write-one-to-clear and latches at a reset, so a
    /// controller that was already running may have had its bits read
    /// and cleared by whoever brought it up. Empty there means "nobody
    /// has asked recently", not "nothing is there" - so address zero
    /// is tried anyway and the caller's vendor-id read is what decides.
    pub fn codecs(&self) -> Vec<u8> {
        let found: Vec<u8> = (0..15u8).filter(|i| self.present & (1 << i) != 0).collect();
        if found.is_empty() { alloc::vec![0] } else { found }
    }

    /// Whether the controller can be handed an address above four
    /// gigabytes.
    ///
    /// Worth asking rather than assuming. If this is false and a
    /// buffer landed high in memory, the engine reads the bottom
    /// thirty-two bits of it - some entirely different page - and
    /// plays whatever is there. That failure is silent, which is why
    /// it is checked before the addresses are written and not after.
    pub fn wide_addresses(&self) -> bool {
        self.r16(GCAP) & 1 != 0
    }

    /// One of its DMA engines on its own: what an interrupt handler can
    /// hold without the rings and the codec behind them.
    pub fn engine(&self, index: u8) -> Engine {
        Engine { regs: self.regs.virt, index }
    }

    /// The descriptor index of the first output stream.
    ///
    /// Input descriptors come first in the register map, so this is
    /// however many input streams the controller has.
    pub fn first_output(&self) -> u8 {
        self.streams().1
    }

    /// Stops the command rings and gives their memory back. The controller
    /// is left out of reset, with the codec as it is.
    pub fn close(
        self,
        mapper: &mut impl x86_64::structures::paging::Mapper<x86_64::structures::paging::Size4KiB>,
    ) {
        self.w8(CORBCTL, 0);
        self.w8(RIRBCTL, 0);
        // Seen to have stopped, or the memory stays with the controller.
        if self.wait(|c| (c.r8(CORBCTL) | c.r8(RIRBCTL)) & RUN == 0) {
            unsafe {
                dma::free(self.corb, mapper);
                dma::free(self.rirb, mapper);
            }
        }
    }

    /// Point a stream engine at a buffer descriptor list.
    pub fn arm(&mut self, s: &Stream) -> bool {
        self.engine(s.index).arm(s)
    }

    pub fn run_stream(&mut self, index: u8, on: bool) {
        self.engine(index).run(on);
    }

    /// How far through the cycle the engine has read, in bytes.
    pub fn position(&self, index: u8) -> u32 {
        self.engine(index).position()
    }

    /// Acknowledge everything latched in a stream's status.
    pub fn clear_status(&mut self, index: u8) {
        self.engine(index).clear_status();
    }

    /// Whether the engine has finished a descriptor at least once.
    pub fn completed(&self, index: u8) -> bool {
        self.engine(index).status() & BCIS != 0
    }

    /// Whether it ran dry or could not read its list - either of which
    /// means the memory it was given is not reaching it.
    pub fn starved(&self, index: u8) -> (bool, bool) {
        let s = self.engine(index).status();
        (s & FIFOE != 0, s & DESE != 0)
    }

    /// How many bytes the engine buffers ahead of the codec.
    pub fn fifo(&self, index: u8) -> u16 {
        self.engine(index).fifo()
    }
}

/// One DMA engine's registers.
///
/// `Copy` and without a lock because it is only an address. Who may use
/// it when is for whoever holds it to know (`sound.rs`).
#[derive(Clone, Copy)]
pub struct Engine {
    regs: u64,
    index: u8,
}

impl Engine {
    fn at(&self, o: u64) -> u64 {
        self.regs + STREAM + self.index as u64 * STRIDE + o
    }
    fn r8(&self, o: u64) -> u8 {
        unsafe { core::ptr::read_volatile(self.at(o) as *const u8) }
    }
    fn w8(&self, o: u64, v: u8) {
        unsafe { core::ptr::write_volatile(self.at(o) as *mut u8, v) }
    }
    fn r16(&self, o: u64) -> u16 {
        unsafe { core::ptr::read_volatile(self.at(o) as *const u16) }
    }
    fn r32(&self, o: u64) -> u32 {
        unsafe { core::ptr::read_volatile(self.at(o) as *const u32) }
    }
    fn w16(&self, o: u64, v: u16) {
        unsafe { core::ptr::write_volatile(self.at(o) as *mut u16, v) }
    }
    fn w32(&self, o: u64, v: u32) {
        unsafe { core::ptr::write_volatile(self.at(o) as *mut u32, v) }
    }
    fn wait(&self, done: impl Fn() -> bool) -> bool {
        let until = crate::time::cycles() + crate::time::hz() / 10;
        while crate::time::cycles() < until {
            if done() {
                return true;
            }
            core::hint::spin_loop();
        }
        false
    }

    /// Stop a stream engine and put it back into a known state.
    ///
    /// Reset here is the same handshake as everywhere else in this
    /// device: set the bit, wait for the controller to echo it,
    /// clear it, wait for that too. Writing it and carrying on leaves
    /// a descriptor that may still hold a previous owner's addresses -
    /// and the firmware does play a chime through one of these.
    fn quiesce(&self) -> bool {
        self.w8(SD_CTL, self.r8(SD_CTL) & !SD_RUN);
        if !self.wait(|| self.r8(SD_CTL) & SD_RUN == 0) {
            return false;
        }
        self.w8(SD_CTL, SRST);
        if !self.wait(|| self.r8(SD_CTL) & SRST != 0) {
            return false;
        }
        self.w8(SD_CTL, 0);
        self.wait(|| self.r8(SD_CTL) & SRST == 0)
    }

    /// Point a stream engine at a buffer descriptor list.
    ///
    /// Everything the engine needs to know, and in an order that
    /// matters only in one respect: it must not be running while any
    /// of it is written.
    pub fn arm(&self, s: &Stream) -> bool {
        if !self.quiesce() {
            return false;
        }

        self.w32(SD_CBL, s.cyclic);
        self.w16(SD_LVI, s.last);
        self.w16(SD_FMT, s.format);
        self.w32(SD_BDPL, s.bdl.phys as u32);
        self.w32(SD_BDPU, (s.bdl.phys >> 32) as u32);

        // The tag lives in bits 23:20 of the control register, which
        // is the top nibble of its third byte. This is the join
        // between the DMA engine and the codec, and it is the single
        // easiest thing in audio to get wrong without any complaint:
        // tag zero means "not assigned", and an engine with no tag
        // runs perfectly and feeds nobody.
        self.w8(SD_CTL + 2, (s.tag & 0xF) << 4);

        // Clear whatever was latched before this owned the descriptor.
        self.w8(SD_STS, BCIS | FIFOE | DESE);
        true
    }

    /// Start or stop fetching.
    pub fn run(&self, on: bool) {
        let ctl = self.r8(SD_CTL);
        self.w8(SD_CTL, if on { ctl | SD_RUN } else { ctl & !SD_RUN });
    }

    /// Whether to interrupt each time it finishes a descriptor.
    ///
    /// The status bit that says one is done is set either way, so a
    /// driver that polls sees everything an interrupt would have
    /// announced.
    pub fn announce(&self, on: bool) {
        let ctl = self.r8(SD_CTL);
        self.w8(SD_CTL, if on { ctl | SD_IOCE } else { ctl & !SD_IOCE });
        let all = (self.regs + INTCTL) as *mut u32;
        let mine = 1u32 << self.index;
        unsafe {
            let was = all.read_volatile();
            all.write_volatile(if on { was | INT_GLOBAL | mine } else { was & !mine });
        }
    }

    /// Whether it has stopped fetching, waiting for it to have if it was
    /// only just told to: from then on its memory is not read.
    pub fn stopped(&self) -> bool {
        self.wait(|| self.r8(SD_CTL) & SD_RUN == 0)
    }

    /// How far through the cycle it has read, in bytes.
    pub fn position(&self) -> u32 {
        unsafe { core::ptr::read_volatile(self.at(SD_LPIB) as *const u32) }
    }

    /// What it is complaining about, if anything.
    pub fn status(&self) -> u8 {
        self.r8(SD_STS)
    }

    pub fn clear_status(&self) {
        self.w8(SD_STS, BCIS | FIFOE | DESE);
    }

    /// How many bytes it buffers ahead of the codec.
    pub fn fifo(&self) -> u16 {
        unsafe { core::ptr::read_volatile(self.at(SD_FIFOS) as *const u16) }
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
    // Check the window before touching anything, not after.
    //
    // This used to sit below `wake` and `enable`, which meant a device
    // that was never going to answer still had its power state and its
    // command register written on the way to finding that out. Asking
    // a question should not change the thing being asked.
    //
    // A device that is on the bus but not answering - a graphics
    // card's audio function with the card powered down, which is a
    // real state on this laptop - reads back all ones from its
    // configuration space. All ones has the low bit set, which means
    // "I/O port", and taken at face value it becomes a memory mapping
    // of 0xFFFFFFFC: the firmware's flash. Writing a reset bit there
    // is the one thing in this file that could do lasting damage.
    let raw = d.at.read(0x10);
    if raw & 1 != 0 || raw == u32::MAX {
        return None;
    }
    let phys = d.bar(0)?;
    let size = d.bar_size(0)?;
    // The register file runs to 0x80 and the first stream descriptor
    // sits just past it. Anything smaller is not this device.
    if phys < 0x10_0000 || size < 0x180 {
        return None;
    }

    // The command word as it was left, for `Found`: the next two lines
    // change it.
    let on_the_bus = d.at.read(0x04);
    d.wake();
    // Bus master, because the rings are in main memory and the
    // controller fetches them itself. Without it the commands sit
    // there and nothing ever answers.
    d.enable();
    let regs = aperture::map(phys, size, Caching::Uncached, mapper, frames)?;

    // 256 four-byte commands and 256 eight-byte responses. Uncached,
    // because both sides write them and neither should be reading a
    // cache line the other has not seen. The specification wants each
    // aligned to 128 bytes.
    let corb = dma::alloc(256 * 4, 128, dma::Caching::Uncached, mapper)?;
    let rirb = dma::alloc(256 * 8, 128, dma::Caching::Uncached, mapper)?;

    let mut c = Controller {
        regs, corb, rirb,
        corb_wp: 0, rirb_rp: 0, entries: 256, present: 0, fresh: false,
        answers: false, found: Found::default(),
    };
    c.found = c.as_found(on_the_bus);
    if !c.reset() {
        return None;
    }
    // Rings that will not start are no reason to give up on a controller
    // found running. On the laptop's bad starts the second opening of it,
    // with the first one's command still unread in the ring, said nothing
    // at all, and giving up here is the only way it could have - and that
    // is the controller `revive` is for.
    let up = c.rings();
    if !up && c.fresh {
        return None;
    }
    c.answers = up && c.anybody();
    if !c.answers && !revive(&mut c, d, false, up) {
        return None;
    }
    Some(c)
}

/// What `open` does and says when no codec answers, done to a controller
/// whose codec does.
///
/// For two things. The fault this is for cannot be had in the emulator,
/// where a codec answers or is not there at all (`MUNINN_CODEC=none`), so
/// this and that are the only ways any of it runs before the start on
/// which it matters. And on the laptop, on a good start, it is the other
/// half of every line a bad start prints: what the same registers hold
/// when nothing is wrong.
///
/// It resets the link and takes the controller's power away and gives it
/// back, so nothing may be playing; whoever holds the controller opens it
/// again afterwards.
pub fn why(c: &mut Controller, d: &crate::pci::Device) -> bool {
    revive(c, d, true, true)
}

/// Everything that is tried when no codec answers, the cheapest first, and
/// everything that is said about it.
///
/// ## What is known (2026-12-31)
///
/// On the laptop, in five starts of twelve, each a restart from Windows:
/// the controller is found out of reset, its link's clock runs, the codec
/// announces itself after every reset of the link, both rings say they
/// run - and the first command is never read out of its ring. No error
/// bit in any register of the controller's; on the bus, bit 13 of its
/// status, which may be old. Six resets of the link changed nothing, and
/// nor did D3 and D0 through the function's own power register, which
/// has No_Soft_Reset set and so resets nothing. Opened a second time with
/// the first time's command still in the ring, the rings would not start
/// at all, which nothing said.
///
/// A controller that announces a codec has a working link; one that never
/// reads its ring, and then cannot be made to let go of it, has an engine
/// waiting for memory that does not come. Nothing in the function reaches
/// that. What does is outside
/// it: on AMD the controller sits in the power domain of the audio
/// coprocessor beside it, which the firmware gates when both are in D3 -
/// as Windows has them when nothing plays and when it shuts down - and
/// takes off again through `_PS0` (`soundpower.rs`). Linux has this
/// controller's codec fail to answer "at the early boot" on "a few recent
/// AMD systems" too, cause unknown, and asks again every second for a
/// minute (its commit c0f1886de7e1); and on another laptop with these two
/// functions it is left unresponsive when their two power methods run at
/// once. That is the best account there is, and it is not proved.
///
/// ## So, in order
///
/// 1. What was found is said, before anything changes it.
/// 2. The codec is asked by hand, through the immediate command registers
///    and no ring. An answer there means the link and the codec are well
///    and only the fetching of memory is not; none means the fault is on
///    the link after all.
/// 3. The link is reset, as before, for a codec that is only slow.
/// 4. The bus's own error bits are wiped and one more command sent: a
///    fetch that was refused on the way to memory sets them again.
/// 5. The power is taken away and given back, by the function's own
///    register and by the firmware's methods for the domain around it.
/// 6. The coprocessor's clock is asked for directly, which the methods
///    may not have done (`soundpower.rs`).
/// 7. The function is reset by the bus, if the bus can.
/// 8. If none of it helped, the same things are said again as they are at
///    the end.
///
/// False only if at the end of it the controller would not come out of
/// reset or start its rings, as `open` has always said it. `up` is whether
/// the rings started before this was called. `asked` does all of it
/// whether or not a codec answers, for `why`.
fn revive(c: &mut Controller, d: &crate::pci::Device, asked: bool, mut up: bool) -> bool {
    let was_running = !c.fresh;
    say_found(c, d);
    up = c.say_link("as it was found", up);

    // A codec that is only slow to come up, behind a controller somebody
    // else started. One this code reset a moment ago has had that. It
    // comes before the rest because a ring stopped with a command still
    // in it may not start again until the link has been reset, and the
    // rest wants a ring.
    if (asked || !c.answers) && was_running {
        up = c.start_over(asked);
    }
    say_bus(c, d, up);
    say_translator(d);
    if up && !c.answers {
        look_in_caches(c, d);
    }

    // Resetting the link did not bring anybody: the controller never so
    // much as read the command out of its ring, whatever the link was made
    // to wait. What it says of itself is written down, and then its power
    // is taken away and given back, which is the one thing left that does
    // not go through the part that is stuck.
    if asked || !c.answers {
        say_why(c, d, "before its power is taken");
        if power_cycle(c, d) {
            up = c.reset() && c.rings();
            c.answers = up && c.anybody();
            if up && !c.answers {
                up = c.start_over(asked);
            }
            crate::serial_println!("  hda: the controller's power taken away and given back: {}",
                match (c.answers, asked) {
                    (true, false) => "a codec answers now",
                    (true, true) => "a codec answers",
                    (false, _) => "still none",
                });
        }
    }

    // The firmware's methods choose between the coprocessor's clock and
    // its power gate by how they find it, and after a restart they find
    // it so that they choose the gate. If it is the clock that is
    // wanting, it is asked for the way the firmware's other branch asks.
    if !c.answers {
        lay_down(c);
        if let Some((before, after)) = crate::soundpower::clock_by_hand(d) {
            up = c.reset() && c.rings();
            c.answers = up && c.anybody();
            crate::serial_println!("  hda: the coprocessor's clock asked for by hand (its register {:#06x} before and {:#06x} after): {}",
                before, after, if c.answers { "a codec answers now" } else { "still none" });
        } else {
            up = c.reset() && c.rings();
        }
    }

    // Last, the bus's own reset for one function, which starts the whole
    // of it from nothing and not only what is behind the link. Last, and
    // not for `why` on a controller that works: AMD's sound controller in
    // its desktop processors (1022:1487) is on the list Linux keeps of
    // functions that say they have this reset and can hang in it, and
    // nothing says whether this one is another.
    if !c.answers {
        if function_reset(c, d) {
            up = c.reset() && c.rings();
            c.answers = up && c.anybody();
            crate::serial_println!("  hda: the function reset by the bus: {}",
                if c.answers { "a codec answers now" } else { "still none" });
        } else {
            crate::serial_println!("  hda:   the bus has no reset for this function alone");
        }
    }
    if asked || !c.answers {
        say_why(c, d, "after it");
        up = c.say_link("at the end", up);
    }
    up
}

/// The immediate command registers: a command written to the first is
/// sent when the busy bit of the third is set, and its answer is latched
/// in the second. No ring and no memory of ours is in it, which is why
/// firmware uses it, and why it can tell a link that is dead from a
/// controller that will not fetch.
const ICW: u64 = 0x60;
const IRR: u64 = 0x64;
const ICS: u64 = 0x68;
/// `ICS` bit 0: a command is on its way. Bit 1: an answer is latched,
/// written with a one to clear.
const ICB: u16 = 1 << 0;
const IRV: u16 = 1 << 1;

impl Controller {
    fn as_found(&self, bus: u32) -> Found {
        let wide = |low: u64, high: u64| self.r32(low) as u64 | (self.r32(high) as u64) << 32;
        Found {
            bus,
            control: self.r32(GCTL),
            corb: (wide(CORBLBASE, CORBUBASE), self.r16(CORBWP), self.r16(CORBRP),
                self.r8(CORBCTL), self.r8(CORBSTS), self.r8(CORBSIZE)),
            rirb: (wide(RIRBLBASE, RIRBUBASE), self.r16(RIRBWP), self.r16(RIRBCNT),
                self.r8(RIRBCTL), self.r8(RIRBSTS), self.r8(RIRBSIZE)),
        }
    }

    /// One command sent by hand: its answer, the status register as it
    /// was left, and whether the rings stopped when told to. They are
    /// stopped for it and left stopped: the two ways share the link.
    ///
    /// An engine that does not stop is one in the middle of something it
    /// cannot finish, which for the command ring can only be a fetch.
    fn by_hand(&mut self, verb: u32) -> (Option<u32>, u16, bool) {
        self.w8(CORBCTL, 0);
        self.w8(RIRBCTL, 0);
        let stopped = self.wait(|c| (c.r8(CORBCTL) | c.r8(RIRBCTL)) & RUN == 0);
        // Nothing on its way, and no old answer latched.
        self.wait(|c| c.r16(ICS) & ICB == 0);
        self.w16(ICS, IRV);
        self.w32(ICW, verb);
        self.w16(ICS, ICB);
        // An answer comes in the frame after the command's, which is 42
        // microseconds; this waits a tenth of a second.
        let answered = self.wait(|c| c.r16(ICS) & IRV != 0);
        let status = self.r16(ICS);
        let answer = answered.then(|| self.r32(IRR));
        // The answer acknowledged, or the command given up.
        self.w16(ICS, if answered { IRV } else { 0 });
        (answer, status, stopped)
    }

    /// Three things the rings' pointers cannot say, each in a line: whether
    /// the codec answers a command sent by hand; whether the controller
    /// takes a command for a codec that is not there out of its ring,
    /// which says whether its read pointer waits for an answer; and
    /// whether the codec goes on announcing itself once it has been heard.
    ///
    /// `up` is whether the rings were running, and what comes back is
    /// whether they are now: they are stopped for the first and started
    /// again for the second.
    fn say_link(&mut self, when: &str, up: bool) -> bool {
        let codec = self.codecs()[0];
        let ask = GET_PARAMETER << 8 | VENDOR_ID as u32;
        let before = (self.r8(CORBCTL), self.r8(RIRBCTL));
        let (answer, status, stopped) = self.by_hand((codec as u32) << 28 | ask);
        crate::serial_println!("  hda: {}, codec {} asked by hand, through no ring: {}; the rings, told to stop for it, {}",
            when, codec,
            match answer {
                Some(a) => alloc::format!("it answers {:#010x}", a),
                None => alloc::format!("no answer (status {:#06x})", status),
            },
            if stopped { alloc::string::String::from("stopped") } else {
                alloc::format!("did not in a tenth of a second ({:#04x} and {:#04x}, from {:#04x} and {:#04x})",
                    self.r8(CORBCTL), self.r8(RIRBCTL), before.0, before.1)
            });
        let started = self.rings();
        if !started {
            crate::serial_println!("  hda:   the rings would not start{}: the command ring's read pointer {:#06x}, its control {:#04x}, the answer ring's {:#04x}",
                if up { " again" } else { "" }, self.r16(CORBRP), self.r8(CORBCTL), self.r8(RIRBCTL));
        } else if let Some(nobody) = (0..15u8).rev().find(|i| self.present & (1 << i) == 0) {
            let answer = self.send(nobody, 0, ask);
            let (corb_wp, corb_rp, ..) = pointers(self);
            crate::serial_println!("  hda:   a command for codec {}, which is not there: {}, {}", nobody,
                if corb_rp == corb_wp { "read out of the ring" } else { "left in the ring" },
                match answer {
                    Some(a) => alloc::format!("answered {:#010x}", a),
                    None => alloc::string::String::from("not answered"),
                });
        }
        let seen = self.r16(STATESTS);
        self.w16(STATESTS, seen);
        crate::time::spin_ms(2);
        crate::serial_println!("  hda:   codecs announced {:#06x}; wiped, and 2 ms later {:#06x}",
            seen, self.r16(STATESTS));
        started
    }
}

/// What was found: the rings' registers and the command word before this
/// wrote to them, and every stream that is set up - which only somebody
/// else can have done, at the time `open` says this.
fn say_found(c: &Controller, d: &crate::pci::Device) {
    let f = &c.found;
    crate::serial_println!("  hda: {:02x}:{:02x}.{} as it was left: on the bus {:#010x}, control {:#010x}; \
        commands at {:#x}, written to {:#06x} and read to {:#06x}, running {:#04x}, status {:#04x}, size {:#04x}; \
        answers at {:#x}, written to {:#06x}, one told in {}, running {:#04x}, status {:#04x}, size {:#04x}",
        d.at.bus, d.at.device, d.at.function, f.bus, f.control,
        f.corb.0, f.corb.1, f.corb.2, f.corb.3, f.corb.4, f.corb.5,
        f.rirb.0, f.rirb.1, f.rirb.2, f.rirb.3, f.rirb.4, f.rirb.5);
    let (o, i, b) = c.streams();
    let mut any = false;
    for s in 0..o + i + b {
        let e = c.engine(s);
        let control = e.r32(SD_CTL);
        let (length, list) = (e.r32(SD_CBL), e.r32(SD_BDPL) as u64 | (e.r32(SD_BDPU) as u64) << 32);
        if control & 0x00FF_FFFF != 0 || length != 0 || list != 0 {
            any = true;
            crate::serial_println!("  hda:   stream {}: control {:#08x}, status {:#04x}, at {} of {}, its list at {:#x}, format {:#06x}",
                s, control & 0x00FF_FFFF, control >> 24, e.position(), length, list, e.r16(SD_FMT));
        }
    }
    if !any {
        crate::serial_println!("  hda:   no stream is set up");
    }
}

/// What the bus holds against the function, wiped, and what it holds after
/// one more command.
///
/// The status half of the command word has a bit for a request of the
/// function's own that was refused (13, "received master abort") and one
/// for a request that was broken off (12). On the laptop bit 13 was set
/// when the controller read nothing - 0x2010 - and whether that is a fetch
/// of the ring refused on its way to memory or something left from before
/// is what wiping it and looking again says. PCI Express keeps its own
/// four, in the device status, and beside them a bit that is not an error
/// and cannot be wiped: 0x0020, "transactions pending", which is the
/// function saying it has asked for something and is still waiting.
fn say_bus(c: &mut Controller, d: &crate::pci::Device, up: bool) {
    let before = d.at.read(0x04);
    // The command half as it is; the error bits are cleared by ones.
    d.at.write(0x04, (before & 0xFFFF) | 0xF900_0000);
    let express = d.capability(0x10);
    let express_before = express.map(|off| {
        let word = d.at.read(off + 8);
        // The low half is the device's control and goes back as it was.
        d.at.write(off + 8, word);
        word >> 16
    });
    // With rings that will not start there is no command to send, and a
    // tenth of a second is what one would have been waited for.
    if up {
        c.answers = c.anybody();
    } else {
        crate::time::spin_ms(100);
    }
    let said = |v: Option<u32>| v.map_or(alloc::string::String::from("none"), |v| alloc::format!("{:#06x}", v));
    crate::serial_println!("  hda:   held against it on the bus: status {:#06x}, PCI Express status {}; \
        wiped, and after {} {:#06x} and {}",
        before >> 16, said(express_before),
        match (up, c.answers) {
            (false, _) => "a tenth of a second",
            (true, true) => "one more command (answered)",
            (true, false) => "one more command (not answered)",
        },
        d.at.read(0x04) >> 16, said(express.map(|off| d.at.read(off + 8) >> 16)));
}

/// Whether anything stands between the function and memory.
///
/// AMD's translator of devices' addresses is function 2 of the first
/// device. Switched on, it refuses every fetch by a device it has been
/// given no table for, and a firmware that switched it on and left it so
/// for some devices would look exactly like this fault. Its control
/// register's first bit says whether it is on, and its table has four
/// words for each function.
fn say_translator(d: &crate::pci::Device) {
    let at = crate::pci::Address { bus: 0, device: 0, function: 2 };
    // AMD's, and of the class "IOMMU".
    if at.read(0x00) & 0xFFFF != 0x1022 || at.read(0x08) >> 16 != 0x0806 {
        return;
    }
    let Some(off) = at.capability(0x0F) else { return };
    let (low, high) = (at.read(off + 4), at.read(off + 8));
    let base = (low & 0xFFFF_C000) as u64 | (high as u64) << 32;
    // Everything under four gigabytes is mapped, memory or not.
    let reach = |at: u64| at != 0 && at < 0xFFFF_0000;
    if low & 1 == 0 || !reach(base) {
        crate::serial_println!("  hda:   the translator of devices' addresses has no registers to read ({:#010x} {:#010x})", low, high);
        return;
    }
    let read = |at: u64| unsafe {
        core::ptr::read_volatile((crate::memory::phys_offset() + at).as_ptr::<u64>())
    };
    let (table, control) = (read(base), read(base + 0x18));
    if control & 1 == 0 {
        crate::serial_println!("  hda:   the translator of devices' addresses is off (control {:#x}): nothing stands between it and memory", control);
        return;
    }
    let id = (d.at.bus as u64) << 8 | (d.at.device as u64) << 3 | d.at.function as u64;
    let entry = (table & 0x000F_FFFF_FFFF_F000) + id * 32;
    if reach(entry) {
        crate::serial_println!("  hda:   the translator of devices' addresses is ON (control {:#x}), and holds {:#018x} {:#018x} for this function",
            control, read(entry), read(entry + 8));
    } else {
        crate::serial_println!("  hda:   the translator of devices' addresses is ON (control {:#x}), with its table at {:#x}", control, table);
    }
}

/// Asks the controller to look in the processor's caches for what it
/// fetches, and asks the codec again if it took the setting.
///
/// AMD's older controllers have this in the byte at 0x42, and Linux sets
/// it for this one too, every time. A fetch that went past the caches
/// would bring back what memory held before the command was written -
/// which is not a fetch that never happens, so this is not expected to be
/// it, and is put back if it is not.
fn look_in_caches(c: &mut Controller, d: &crate::pci::Device) {
    if !matches!(d.vendor, 0x1022 | 0x1002) {
        return;
    }
    let was = d.at.read(0x40);
    d.at.write(0x40, (was & !0x0007_0000) | 0x0002_0000);
    let now = d.at.read(0x40);
    if now == was {
        crate::serial_println!("  hda:   it keeps no setting for looking in the processor's caches (0x40 stays {:#010x})", was);
        return;
    }
    c.answers = c.anybody();
    crate::serial_println!("  hda:   told to look in the processor's caches (0x40 {:#010x}, was {:#010x}): {}",
        now, was, if c.answers { "a codec answers now" } else { "still none" });
    if !c.answers {
        d.at.write(0x40, was);
    }
}

/// The controller's global status, its interrupts' control and status, its
/// wall clock and the command ring's status.
const GSTS: u64 = 0x10;
const INTSTS: u64 = 0x24;
const WALCLK: u64 = 0x30;
const CORBSTS: u64 = 0x4D;

/// What a controller that sends nothing says of itself. The wall clock is
/// the link's own, one count for each bit of its 24 MHz clock: one that
/// stands still is a link with no clock, and a command ring that reports a
/// memory error is a controller that could not reach the ring. Either is
/// an answer the rings' pointers do not give.
fn say_why(c: &Controller, d: &crate::pci::Device, when: &str) {
    let first = c.r32(WALCLK);
    crate::time::spin_ms(2);
    let second = c.r32(WALCLK);
    crate::serial_println!("  hda: {}: control {:#010x}, status {:#06x}, codecs seen {:#06x}; interrupts {:#010x} and {:#010x}; \
        the wall clock went {} in 2 ms (a running link counts 48000 in that); the command ring's status {:#04x}",
        when, c.r32(GCTL), c.r16(GSTS), c.r16(STATESTS), c.r32(INTCTL), c.r32(INTSTS),
        second.wrapping_sub(first), c.r8(CORBSTS));
    let power = d.capability(0x01).map(|off| d.at.read(off + 4));
    crate::serial_println!("  hda:   on the bus: command and status {:#010x}, power control {}, its own words at 0x40 {:#010x} {:#010x} {:#010x} {:#010x}",
        d.at.read(0x04),
        power.map_or(alloc::string::String::from("none"), |p| alloc::format!("{:#010x}", p)),
        d.at.read(0x40), d.at.read(0x44), d.at.read(0x48), d.at.read(0x4C));
}

/// What of its configuration a function may lose to a reset or to its
/// power going: where its registers are, its interrupt line, its command
/// word.
const KEPT: [u8; 5] = [0x10, 0x14, 0x0C, 0x3C, 0x04];

/// What those hold, with the status half of the command word left out:
/// that half is cleared by writing ones to it.
fn keep(d: &crate::pci::Device) -> [u32; 5] {
    let mut kept = [0u32; 5];
    for (k, at) in KEPT.iter().enumerate() {
        kept[k] = d.at.read(*at);
    }
    kept[4] &= 0xFFFF;
    kept
}

fn put_back(d: &crate::pci::Device, kept: &[u32; 5]) {
    for (k, at) in KEPT.iter().enumerate() {
        d.at.write(*at, kept[k]);
    }
}

/// Nothing under way and the link in reset: how an operating system
/// leaves a controller it is about to reset or switch off.
fn lay_down(c: &mut Controller) {
    c.w8(CORBCTL, 0);
    c.w8(RIRBCTL, 0);
    let (o, i, b) = c.streams();
    for s in 0..o + i + b {
        c.engine(s).run(false);
    }
    c.w32(GCTL, c.r32(GCTL) & !1);
    c.wait(|c| c.r32(GCTL) & 1 == 0);
}

/// Resets the function the way PCI Express has for it: a bit in the
/// device's control that resets that function and no other, for a
/// function that says it has one. False if it has not.
///
/// The link's reset is the controller resetting what is behind it, and
/// the power register resets nothing here; this is the bus resetting the
/// controller, its engines and whatever they were in the middle of.
fn function_reset(c: &mut Controller, d: &crate::pci::Device) -> bool {
    let Some(off) = d.capability(0x10) else { return false };
    // Bit 28 of the device's capabilities: it can be reset alone.
    if d.at.read(off + 4) & (1 << 28) == 0 {
        return false;
    }
    lay_down(c);
    let kept = keep(d);
    // The low half is the control; the high half is status, untouched by
    // zeroes. Bit 15 starts the reset.
    let control = d.at.read(off + 8) & 0x7FFF;
    d.at.write(off + 8, control | 1 << 15);
    // A hundred milliseconds before the function may be spoken to.
    crate::time::spin_ms(100);
    d.at.write(off + 8, control);
    put_back(d, &kept);
    true
}

/// Takes the controller's power away and gives it back, with everything a
/// function may lose on the way written back. False if there is no way to.
///
/// Two ways, one inside the other, as an operating system does it: D3hot
/// in the function's own power register, then the firmware's `_PS3`; the
/// firmware's `_PS0`, then D0. The first alone was tried on the laptop on
/// 2026-12-31 and changed nothing, since the function says of itself that
/// it is not reset by it (No_Soft_Reset). The second is what reaches the
/// domain the function sits in (`soundpower.rs`).
///
/// The link is put in reset first. That is how an operating system leaves
/// a controller it is about to switch off, and the firmware's methods
/// have only ever been run on one left so.
fn power_cycle(c: &mut Controller, d: &crate::pci::Device) -> bool {
    let own = d.capability(0x01);
    let mut firmware = crate::soundpower::Firmware::of(d);
    if own.is_none() && firmware.is_err() {
        crate::serial_println!("  hda: the controller has no power state to take away, and {}",
            firmware.err().unwrap_or("nothing else"));
        return false;
    }
    crate::serial_println!("  hda:   before: {}", crate::soundpower::domain_said());

    lay_down(c);
    let kept = keep(d);
    // Bit 15 of the power word is cleared by writing a one too, and is
    // left as it is.
    let power = own.map(|off| (off, d.at.read(off + 4) & !(1 << 15)));
    if let Some((off, power)) = power {
        d.at.write(off + 4, power | 0b11);
        crate::time::spin_ms(20);
    }
    let by_firmware = match firmware.as_mut() {
        Ok(f) => {
            let off = f.off();
            crate::time::spin_ms(20);
            let gated = crate::soundpower::domain_said();
            let on = f.on();
            crate::serial_println!("  hda:   while off: {}", gated);
            match off.and(on) {
                Ok(()) => alloc::format!("by the firmware's _PS3 and _PS0, {}",
                    if f.shared() { "its own and the coprocessor's" } else { "its own: the firmware has none for a coprocessor" }),
                Err(why) => alloc::format!("not by the firmware: {}", why),
            }
        }
        Err(why) => alloc::format!("not by the firmware: {}", why),
    };
    if let Some((off, power)) = power {
        d.at.write(off + 4, power & !0b11);
        // Ten milliseconds before anything else means anything; twenty.
        crate::time::spin_ms(20);
    }
    put_back(d, &kept);
    crate::serial_println!("  hda:   its power taken {}, and {}",
        if power.is_some() { "by its own power register" } else { "by no register of its own" }, by_firmware);
    crate::serial_println!("  hda:   after: {}", crate::soundpower::domain_said());
    true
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

/// How many descriptors one stream's list is cut into.
///
/// The specification wants at least two, and the reason is not
/// arbitrary: with one the engine would have to wrap in the same
/// moment it signals completion, and there would be no window in
/// which software could refill anything. Two gives a half to write
/// into while the other half plays, which is enough for a buffer that
/// repeats. The mixer asks for one a period (`sound.rs`).
const SLICES: usize = 2;
/// Bytes in one descriptor entry: a 64-bit address, a length, flags.
const ENTRY: usize = 16;

/// A DMA engine, the list it walks, and the samples the list points at.
pub struct Stream {
    /// Which descriptor, counted from the first input stream.
    pub index: u8,
    /// The number the engine and the codec's converter share, 1-15.
    pub tag: u8,
    /// The buffer descriptor list.
    bdl: dma::Buffer,
    /// The samples.
    pub samples: dma::Buffer,
    /// How many bytes of `samples` the list actually describes, which
    /// is not the same as how many were allocated: buffers come in
    /// whole pages and a cycle rarely is one.
    pub cyclic: u32,
    /// Highest descriptor index the engine walks before wrapping.
    pub last: u16,
    pub format: u16,
}

impl Stream {
    /// The samples, as something that can be written.
    ///
    /// # Safety
    /// The engine may be reading these. Writing them while it runs is
    /// exactly what a player does; writing the half it is currently
    /// reading is a glitch.
    pub unsafe fn frames(&mut self) -> &mut [i16] {
        unsafe {
            core::slice::from_raw_parts_mut(
                self.samples.at.as_mut_ptr::<i16>(),
                self.cyclic as usize / 2,
            )
        }
    }

    pub fn phys(&self) -> (u64, u64) {
        (self.bdl.phys, self.samples.phys)
    }

    /// Gives its memory back.
    ///
    /// # Safety
    /// The engine must have been stopped and seen to stop.
    pub unsafe fn free(
        self,
        mapper: &mut impl x86_64::structures::paging::Mapper<x86_64::structures::paging::Size4KiB>,
    ) {
        unsafe {
            dma::free(self.samples, mapper);
            dma::free(self.bdl, mapper);
        }
    }
}

/// Pack a sample rate, width and channel count into the sixteen bits
/// both the controller and the codec are told.
///
/// Rates are not a list in the hardware. They are a base of 48 or
/// 44.1 kHz, a multiplier of one to four and a divisor of one to
/// eight, which between them produce every rate HD Audio supports and
/// nothing else - so rather than carry a table, this searches the
/// small space for an exact answer and returns nothing when there
/// isn't one. 32 kHz is 48 doubled and divided by three; 11.025 is
/// 44.1 divided by four.
pub fn format(rate: u32, bits: u8, channels: u8) -> Option<u16> {
    let width = match bits {
        8 => 0u16,
        16 => 1,
        20 => 2,
        24 => 3,
        32 => 4,
        _ => return None,
    };
    if channels == 0 || channels > 16 {
        return None;
    }
    for (base_bit, base) in [(0u16, 48_000u32), (1, 44_100)] {
        for mult in 1..=4u32 {
            for div in 1..=8u32 {
                if base * mult % div == 0 && base * mult / div == rate {
                    return Some(
                        (base_bit << 14)
                            | ((mult as u16 - 1) << 11)
                            | ((div as u16 - 1) << 8)
                            | (width << 4)
                            | (channels as u16 - 1),
                    );
                }
            }
        }
    }
    None
}

/// Take a stream: memory for the samples, a list describing it, and a
/// descriptor pointed at the list. For a buffer that repeats.
pub fn stream(
    c: &mut Controller,
    mapper: &mut impl x86_64::structures::paging::Mapper<x86_64::structures::paging::Size4KiB>,
    index: u8,
    tag: u8,
    fmt: u16,
    bytes: usize,
) -> Option<Stream> {
    stream_in(c, mapper, index, tag, fmt, bytes, SLICES, dma::Caching::Uncached)
}

/// Take a stream: memory for the samples, a list describing it, and a
/// descriptor pointed at the list.
///
/// `bytes` is the length of one trip round the buffer. It is cut into
/// `slices` equal descriptors, so it has to divide evenly - and each
/// slice should be a whole number of frames, or the engine will wrap
/// mid-sample and the two channels swap for the rest of eternity.
pub fn stream_in(
    c: &mut Controller,
    mapper: &mut impl x86_64::structures::paging::Mapper<x86_64::structures::paging::Size4KiB>,
    index: u8,
    tag: u8,
    fmt: u16,
    bytes: usize,
    slices: usize,
    caching: dma::Caching,
) -> Option<Stream> {
    if tag == 0 || tag > 15 || bytes == 0 || !(2..=256).contains(&slices)
        || bytes % (slices * 128) != 0
    {
        return None;
    }

    // The list is uncached: the engine reads it once and never again, so
    // it is not worth a cache line, and a stale one would be a silence or
    // a screech with nothing to point at. How the samples are cached is
    // the caller's to say, since it depends on how they are written.
    let samples = dma::alloc(bytes, 128, caching, mapper)?;
    let bdl = dma::alloc(slices * ENTRY, 128, dma::Caching::Uncached, mapper)?;

    // Refuse rather than truncate. A controller that cannot address
    // high memory, handed a high buffer, would play a different page
    // without a word of complaint.
    let high = samples.phys | bdl.phys;
    if high > u32::MAX as u64 && !c.wide_addresses() {
        return None;
    }

    let per = bytes / slices;
    unsafe {
        let e = bdl.at.as_mut_ptr::<u32>();
        for i in 0..slices {
            let a = samples.phys + (i * per) as u64;
            core::ptr::write_volatile(e.add(i * 4), a as u32);
            core::ptr::write_volatile(e.add(i * 4 + 1), (a >> 32) as u32);
            core::ptr::write_volatile(e.add(i * 4 + 2), per as u32);
            // Bit 0 asks to be noticed at the end of this descriptor: an
            // interrupt if they are on, and a status bit either way.
            core::ptr::write_volatile(e.add(i * 4 + 3), 1);
        }
    }

    let s = Stream {
        index,
        tag,
        bdl,
        samples,
        cyclic: bytes as u32,
        last: slices as u16 - 1,
        format: fmt,
    };
    if !c.arm(&s) {
        return None;
    }
    Some(s)
}
