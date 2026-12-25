//! What a shader that faulted was doing: the SM's own report of it.
//!
//! When a warp does something the SM refuses - an instruction it cannot
//! decode, a misaligned address, a register out of range - the SM
//! latches four things: the warp error (HWW_WARP_ESR: the error in
//! 15:0, the warp in 23:16), the global error (HWW_GLOBAL_ESR), and the
//! program counter of the warp (HWW_WARP_ESR_PC and _PC_HI). The
//! firmware's robust-channel recovery then takes the channel down and
//! posts a string, which is all this kernel used to say:
//!
//! ```text
//! "Graphics Exception: ESR 0x5057b0=0x2c0009 0x5057b4=0x0 0x5057a8=0xc81eb60 0x5057ac=0x1174"
//! ```
//!
//! Those are four registers of one SM, named by address. On GA10x (and
//! GV11B before it) an SM's error registers sit at
//! `0x500000 + GPC * 0x8000 + 0x4000 + TPC * 0x800 + SM * 0x80` plus
//! (NVIDIA's nvgpu headers `hw_gr_ga10b.h` and `hw_gr_gv11b.h`, MIT):
//!
//! | offset | register                         |
//! |--------|----------------------------------|
//! | 0x728  | HWW_WARP_ESR_REPORT_MASK         |
//! | 0x72c  | HWW_GLOBAL_ESR_REPORT_MASK       |
//! | 0x730  | HWW_WARP_ESR                     |
//! | 0x734  | HWW_GLOBAL_ESR                   |
//! | 0x738  | HWW_WARP_ESR_PC                  |
//! | 0x73c  | HWW_WARP_ESR_PC_HI               |
//!
//! So the string is GPC 0 TPC 2 SM 1's warp error (0x2c0009: error 9,
//! illegal instruction encoding, warp 0x2c), its global error (0), and
//! its two *report masks* - not a PC. 0xc81eb60 is exactly the sum of
//! the warp report bits nvgpu names (misaligned PC 0x20, PC overflow
//! 0x40, misaligned register 0x100, illegal encoding 0x200, illegal
//! parameter 0x800, register out of range 0x2000, address out of range
//! 0x4000, misaligned address 0x8000, invalid address space 0x10000, MMU
//! fault 0x800000, MMU nack 0x4000000, arrive 0x8000000), and 0x1174 of
//! the global ones (multiple warp errors 4, BPT_INT 0x10, BPT_PAUSE
//! 0x20, single step 0x40, error in trap 0x100, poison 0x1000). The
//! firmware's message never carries the PC; NVIDIA's own driver prints
//! the same string to dmesg, with no PC either.
//!
//! The PC is asked for two ways, and both answers are said:
//!
//! - **From the firmware**, through the debugger class GT200_DEBUGGER
//!   (0x83de): an object made on the lost channel's 3D object after the
//!   RC, `NV83DE_CTRL_CMD_DEBUG_READ_SINGLE_SM_ERROR_STATE` asked for
//!   every SM until one is refused, and the object freed. It is made
//!   only after the channel is lost and never before: a debugger
//!   registered for fatal exceptions - which is every debugger until it
//!   says otherwise - *defers* RC recovery (ctrl83dedebug.h), which
//!   would turn a channel the firmware cleanly took down into one that
//!   hangs. Its exception mask is set to none at once, so that for the
//!   few calls it lives a fault in any other channel is still recovered
//!   straight away, and each SM's state is cleared once read, so a later
//!   question does not find this fault again. The kernel makes it on its own client, on the lost
//!   channel's own 3D object, reads, and frees it; no program can name
//!   it or reach it, and it reads the SM state the firmware holds for
//!   that one channel.
//! - **From the SM's registers**, read through BAR0 by the firmware
//!   queue's reader the moment the message arrives: the warp error and
//!   its PC, at the addresses the message itself names (the warp ESR's,
//!   plus 8 and 0xc), and only when that address is an SM's warp ESR by
//!   the arithmetic above - never an address taken from the firmware
//!   unchecked. Pure reads of latched status registers. A register the
//!   processor may not read comes back 0xbadfxxxx and is said so.
//!
//! The PC is then placed in the program's code: a driver tells the
//! kernel where it put each shader (`note_code` - card address, bytes,
//! the header in front, its own name for it), and the kernel says "PC X
//! = the code at A + offset, instruction n" with the sixteen bytes it
//! finds there in the channel's memory.

use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

/// Where an SM's error registers start: GPC 0, TPC 0, SM 0's warp ESR.
pub const WARP_ESR0: u32 = 0x0050_4730;
const GPC_STRIDE: u32 = 0x8000;
const TPC_STRIDE: u32 = 0x800;
const SM_STRIDE: u32 = 0x80;
/// The PC registers, from the warp ESR.
const PC_LO: u32 = 8;
const PC_HI: u32 = 0xc;

/// The names of the warp errors (HWW_WARP_ESR 15:0), from nvgpu's
/// `hw_gr_ga10b.h` (MIT).
pub fn warp_error_name(e: u32) -> &'static str {
    match e & 0xffff {
        0x00 => "none",
        0x02 => "API stack error",
        0x05 => "misaligned PC",
        0x06 => "PC overflow",
        0x08 => "misaligned register",
        0x09 => "illegal instruction encoding",
        0x0b => "illegal instruction parameter",
        0x0d => "register out of range",
        0x0e => "address out of range",
        0x0f => "misaligned address",
        0x10 => "invalid address space",
        0x12 => "invalid constant address (LDC)",
        0x17 => "MMU fault",
        0x18 => "texture format",
        0x19 => "texture layout",
        0x20 => "MMU nack",
        0x21 => "arrive",
        _ => "an error nvgpu does not name",
    }
}

/// An SM by its place: graphics processing cluster, texture processing
/// cluster within it, SM within that.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Place {
    pub gpc: u8,
    pub tpc: u8,
    pub sm: u8,
}

impl Place {
    fn packed(self) -> u32 {
        (self.gpc as u32) << 16 | (self.tpc as u32) << 8 | self.sm as u32
    }
    fn unpacked(v: u32) -> Place {
        Place { gpc: (v >> 16) as u8, tpc: (v >> 8) as u8, sm: v as u8 }
    }
    /// This SM's warp ESR's address.
    pub fn warp_esr(self) -> u32 {
        WARP_ESR0 + self.gpc as u32 * GPC_STRIDE + self.tpc as u32 * TPC_STRIDE
            + self.sm as u32 * SM_STRIDE
    }
}

/// The SM whose warp ESR is at `addr`, or None when `addr` is not one.
/// Bounded to 8 GPCs, 8 TPCs a GPC and 2 SMs a TPC: past those the
/// strides would run into each other, and no Ampere part has more.
pub fn sm_of_warp_esr(addr: u32) -> Option<Place> {
    let off = addr.checked_sub(WARP_ESR0)?;
    let (gpc, rest) = (off / GPC_STRIDE, off % GPC_STRIDE);
    let (tpc, rest) = (rest / TPC_STRIDE, rest % TPC_STRIDE);
    let (sm, rest) = (rest / SM_STRIDE, rest % SM_STRIDE);
    (gpc < 8 && tpc < 8 && sm < 2 && rest == 0)
        .then_some(Place { gpc: gpc as u8, tpc: tpc as u8, sm: sm as u8 })
}

/// The firmware's "Graphics Exception: ESR a=v a=v ..." message: its
/// (address, value) pairs, at most four. None for any other text.
pub fn esr_pairs(text: &str) -> Option<([(u32, u32); 4], usize)> {
    let rest = text.strip_prefix("Graphics Exception: ESR ")?;
    let mut pairs = [(0u32, 0u32); 4];
    let mut n = 0;
    for item in rest.split(' ') {
        if item.is_empty() {
            continue;
        }
        if n == pairs.len() {
            break;
        }
        let (a, v) = item.split_once('=')?;
        let hex = |s: &str| u32::from_str_radix(s.strip_prefix("0x")?, 16).ok();
        pairs[n] = (hex(a)?, hex(v)?);
        n += 1;
    }
    (n > 0).then_some((pairs, n))
}

/// The SM a warp exception message names, with the warp and global
/// errors it reports: the first pair must be an SM's warp ESR.
pub fn sm_exception(text: &str) -> Option<(Place, u32, u32)> {
    let (pairs, n) = esr_pairs(text)?;
    let place = sm_of_warp_esr(pairs[0].0)?;
    let global = (n > 1 && pairs[1].0 == pairs[0].0 + 4).then_some(pairs[1].1).unwrap_or(0);
    Some((place, pairs[0].1, global))
}

/// Whether a register read came back as the priv ring's refusal
/// (0xbadfxxxx) rather than a value.
pub fn refused(v: u32) -> bool {
    v >> 16 == 0xbadf
}

/// Where an SM's report came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// The firmware's SM error state, through the debugger class.
    Firmware,
    /// The SM's registers, read through BAR0 when the message came.
    Registers,
}

/// One SM's report of a warp error.
#[derive(Clone, Copy, Debug)]
pub struct Report {
    /// Known from the registers' address; the firmware's answers are by
    /// SM id, whose place this file does not map (0xff when unknown).
    pub place: Option<Place>,
    pub sm_id: Option<u32>,
    pub warp_esr: u32,
    pub global_esr: u32,
    pub pc: u64,
    pub source: Source,
}

impl Report {
    pub fn say(&self) -> alloc::string::String {
        let at = match (self.place, self.sm_id) {
            (Some(p), _) => alloc::format!("GPC {} TPC {} SM {}", p.gpc, p.tpc, p.sm),
            (None, Some(id)) => alloc::format!("SM id {}", id),
            _ => alloc::string::String::from("an SM"),
        };
        alloc::format!("{}: warp ESR {:#x} (error {:#x}, {}; warp {:#x}), global ESR {:#x}, PC {:#x} ({})",
            at, self.warp_esr, self.warp_esr & 0xffff, warp_error_name(self.warp_esr),
            (self.warp_esr >> 16) & 0xff, self.global_esr, self.pc,
            match self.source {
                Source::Firmware => "the firmware's SM error state",
                Source::Registers => "the SM's registers",
            })
    }
}

// ---- what the queue's reader saw ----------------------------------------
//
// The reader runs with the firmware conversation held and takes no lock,
// so what it saw is kept in atomics: the data first, then `SEEN` with
// Release; whoever takes it swaps `SEEN` to 0 with Acquire and then reads
// the data. One record: the first SM exception since the last was taken.
// Two channels faulting in the same instant would share it; the place
// (GPC, TPC, SM) is said with it, so a mix-up would be visible.

static SEEN: AtomicU32 = AtomicU32::new(0);
const SEEN_VALID: u32 = 1 << 31;
/// Bit 30: the PC registers came back as values, not refusals.
const SEEN_READ: u32 = 1 << 30;
static SEEN_ESR: AtomicU32 = AtomicU32::new(0);
static SEEN_GLOBAL: AtomicU32 = AtomicU32::new(0);
static SEEN_PC: AtomicU64 = AtomicU64::new(0);
/// The warp ESR as re-read from the register, beside the message's.
static SEEN_ESR_NOW: AtomicU32 = AtomicU32::new(0);

/// The queue's reader heard an OS_ERROR_LOG `text`. When it is an SM's
/// warp exception, the SM's PC is read from its registers now, before
/// anything else can overwrite them, and kept for whoever looks at the
/// lost channel. Returns a line for the log.
pub fn heard_error_log(card: &crate::nvidia::Card, text: &str) -> Option<alloc::string::String> {
    let (place, esr, global) = sm_exception(text)?;
    let at = place.warp_esr();
    let (now, lo, hi) = (card.read(at as u64), card.read((at + PC_LO) as u64),
                         card.read((at + PC_HI) as u64));
    let readable = !refused(lo) && !refused(hi);
    let pc = (hi as u64) << 32 | lo as u64;
    if SEEN.load(Ordering::Acquire) == 0 {
        SEEN_ESR.store(esr, Ordering::Relaxed);
        SEEN_GLOBAL.store(global, Ordering::Relaxed);
        SEEN_PC.store(pc, Ordering::Relaxed);
        SEEN_ESR_NOW.store(now, Ordering::Relaxed);
        SEEN.store(SEEN_VALID | if readable { SEEN_READ } else { 0 } | place.packed(),
                   Ordering::Release);
    }
    Some(if readable {
        alloc::format!("      GPC {} TPC {} SM {}'s registers now: warp ESR {:#x}, PC {:#x} \
            ({:#x} = {:#x}, {:#x} = {:#x})", place.gpc, place.tpc, place.sm, now, pc,
            at + PC_LO, lo, at + PC_HI, hi)
    } else {
        alloc::format!("      GPC {} TPC {} SM {}'s PC registers are not readable from the \
            processor: {:#x} = {:#x}, {:#x} = {:#x}", place.gpc, place.tpc, place.sm,
            at + PC_LO, lo, at + PC_HI, hi)
    })
}

/// What the reader saw, taken: the report from the registers, or None
/// when nothing was seen. The re-read warp ESR is returned beside it.
pub fn take_seen() -> Option<(Report, bool, u32)> {
    // The data read while SEEN still guards it, and SEEN given back only
    // if it is still the record read: a reader between the two would
    // otherwise write a new record over the one being taken.
    let v = SEEN.load(Ordering::Acquire);
    if v & SEEN_VALID == 0 {
        return None;
    }
    let r = Report {
        place: Some(Place::unpacked(v & 0x00ff_ffff)),
        sm_id: None,
        warp_esr: SEEN_ESR.load(Ordering::Relaxed),
        global_esr: SEEN_GLOBAL.load(Ordering::Relaxed),
        pc: SEEN_PC.load(Ordering::Relaxed),
        source: Source::Registers,
    };
    let now = SEEN_ESR_NOW.load(Ordering::Relaxed);
    SEEN.compare_exchange(v, 0, Ordering::AcqRel, Ordering::Acquire).ok()?;
    Some((r, v & SEEN_READ != 0, now))
}

// ---- the firmware's SM error state ----------------------------------------

/// `GT200_DEBUGGER`.
pub const GT200_DEBUGGER: u32 = 0x83de;
/// `NV83DE_CTRL_CMD_DEBUG_READ_SINGLE_SM_ERROR_STATE`.
pub const READ_SINGLE_SM_ERROR_STATE: u32 = 0x83de_030b;
/// `NV83DE_CTRL_CMD_DEBUG_CLEAR_SINGLE_SM_ERROR_STATE`: hTargetChannel,
/// smID - so a later question does not read this fault's state again.
pub const CLEAR_SINGLE_SM_ERROR_STATE: u32 = 0x83de_030f;
/// `NV83DE_CTRL_CMD_DEBUG_SET_EXCEPTION_MASK` with
/// `NV83DE_CTRL_DEBUG_SET_EXCEPTION_MASK_NONE` (0): a debugger that
/// exists is registered for every exception class until told otherwise,
/// and one registered for fatal ones defers RC recovery for any channel
/// that faults meanwhile (ctrl83dedebug.h).
pub const SET_EXCEPTION_MASK: u32 = 0x83de_0309;
/// Its parameters in 535.113.01 (ctrl83dedebug.h): hTargetChannel 0,
/// smID 4, then `NV83DE_SM_ERROR_STATE_REGISTERS` aligned to 8 at 8 -
/// hwwGlobalEsr 8, hwwWarpEsr 12, hwwWarpEsrPc 16,
/// hwwGlobalEsrReportMask 20, hwwWarpEsrReportMask 24, (4 of padding),
/// hwwEsrAddr 32, hwwWarpEsrPc64 40, hwwCgaEsr 48, hwwCgaEsrReportMask
/// 52: 56 bytes.
pub const SM_STATE_BYTES: usize = 56;
/// How many SM ids are asked about at most. A GA106 has 30 SMs; the
/// loop stops at the first id the firmware refuses.
const MAX_SMS: u32 = 64;

/// One SM's error state out of the firmware's answer.
pub fn sm_state(answer: &[u8]) -> Option<(u32, u32, u32, u64)> {
    if answer.len() < SM_STATE_BYTES {
        return None;
    }
    let w = |at: usize| u32::from_le_bytes([answer[at], answer[at + 1], answer[at + 2], answer[at + 3]]);
    let pc64 = w(40) as u64 | (w(44) as u64) << 32;
    // hwwWarpEsrPc64 is the PC; the 32-bit one is its low half, kept for
    // firmware that leaves the 64-bit one zero.
    let pc = if pc64 != 0 { pc64 } else { w(16) as u64 };
    Some((w(8), w(12), w(4), pc))
}

/// The firmware's SM error state for the lost channel `chan` (whose 3D
/// object is `gr`), through a debugger object `debugger` made for the
/// question and freed after it. Every SM whose warp ESR is not zero, and
/// lines for the log about how the asking went.
pub(crate) fn ask_the_firmware(fw: &mut crate::commands::Firmware, debugger: u32, chan: u32, gr: u32)
    -> (Vec<Report>, Vec<alloc::string::String>)
{
    use crate::gsp::alloc as rm;
    let mut found = Vec::new();
    let mut said = Vec::new();
    // NV83DE_ALLOC_PARAMETERS: hDebuggerClient_Obsolete (zero),
    // hAppClient, hClass3dObject.
    let mut p = [0u8; 12];
    p[4..8].copy_from_slice(&rm::OUR_CLIENT.to_le_bytes());
    p[8..12].copy_from_slice(&gr.to_le_bytes());
    let made = fw.make(rm::OUR_DEVICE, debugger, GT200_DEBUGGER, &p);
    if made != 0 {
        said.push(alloc::format!("the firmware would not make a debugger on the lost channel: {}",
                                 crate::commands::status_name(made)));
        return (found, said);
    }
    // Registered for nothing before anything else: while it lives, a
    // fault in another channel must still be recovered at once. Refused,
    // the object is freed and nothing is asked.
    let masked = fw.control(debugger, SET_EXCEPTION_MASK, &0u32.to_le_bytes()).0;
    if masked != 0 {
        said.push(alloc::format!("the debugger's exception mask was refused ({}), so it was freed \
            unasked", crate::commands::status_name(masked)));
        free_debugger(fw, debugger, &mut said);
        return (found, said);
    }
    let mut asked = 0;
    let mut last = 0;
    for sm in 0..MAX_SMS {
        let mut q = [0u8; SM_STATE_BYTES];
        q[0..4].copy_from_slice(&chan.to_le_bytes());
        q[4..8].copy_from_slice(&sm.to_le_bytes());
        let (status, answer) = fw.control(debugger, READ_SINGLE_SM_ERROR_STATE, &q);
        if status != 0 {
            last = status;
            break;
        }
        asked += 1;
        match sm_state(&answer) {
            Some((global, warp, _, pc)) if warp != 0 || global != 0 => {
                found.push(Report {
                    place: None, sm_id: Some(sm), warp_esr: warp, global_esr: global, pc,
                    source: Source::Firmware,
                });
                let cleared = fw.control(debugger, CLEAR_SINGLE_SM_ERROR_STATE, &q[..8]).0;
                if cleared != 0 {
                    said.push(alloc::format!("SM {}'s error state was not cleared: {}", sm,
                                             crate::commands::status_name(cleared)));
                }
            }
            Some(_) => {}
            None => {
                said.push(alloc::format!("SM {}'s error state came back {} bytes long", sm, answer.len()));
                break;
            }
        }
    }
    said.push(alloc::format!("the firmware's SM error state: {} SM(s) answered, {} with an error{}",
        asked, found.len(),
        if last != 0 { alloc::format!(", then {}", crate::commands::status_name(last)) }
        else { alloc::string::String::new() }));
    free_debugger(fw, debugger, &mut said);
    (found, said)
}

/// The debugger object freed, asked twice before it is left (the 3D
/// object's own free at close takes it with it then).
fn free_debugger(fw: &mut crate::commands::Firmware, debugger: u32, said: &mut Vec<alloc::string::String>) {
    let mut freed = fw.free(debugger);
    if freed != 0 {
        freed = fw.free(debugger);
    }
    if freed != 0 {
        said.push(alloc::format!("the debugger object was not freed: {} - it goes with the channel's \
            3D object at close", crate::commands::status_name(freed)));
    }
}

// ---- where a program put its code ------------------------------------------

/// A stretch of a channel's memory a driver said holds code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Code {
    /// The card address of the blob: the header, when there is one.
    pub va: u64,
    pub bytes: u32,
    /// Bytes of header in front of the first instruction: 128 for a
    /// graphics stage's program header, 0 for compute.
    pub header: u32,
    /// The driver's own name for it (the Vulkan driver's dump number).
    pub tag: u32,
    /// The stage, as the driver gives it (Vulkan's stage bit).
    pub stage: u32,
}

/// The most code ranges a channel keeps; the oldest are forgotten first.
pub const MAX_CODE: usize = 4096;

/// Where `pc` falls: the newest range containing it - a driver that
/// reuses an address names the newest thing there - and the offset.
pub fn place_pc(code: &[Code], pc: u64) -> Option<(Code, u64)> {
    code.iter().rev()
        .find(|c| pc >= c.va && pc < c.va + c.bytes as u64)
        .map(|c| (*c, pc - c.va))
}

/// A PC placed, in words: "PC X = <stage> code <tag> at A + off,
/// instruction n".
pub fn say_place(pc: u64, c: &Code, off: u64) -> alloc::string::String {
    let what = match c.stage {
        0x1 => "vertex",
        0x8 => "geometry",
        0x10 => "fragment",
        0x20 => "compute",
        _ => "shader",
    };
    if off < c.header as u64 {
        alloc::format!("PC {:#x} = {} code {} at {:#x} + {:#x} - inside its {}-byte header, not an instruction",
                       pc, what, c.tag, c.va, off, c.header)
    } else {
        let into = off - c.header as u64;
        alloc::format!("PC {:#x} = {} code {} at {:#x} + {:#x} - instruction {}{} after the {}-byte header",
                       pc, what, c.tag, c.va, off, into / 16,
                       if into % 16 != 0 { " (not on an instruction boundary)" } else { "" },
                       c.header)
    }
}

/// `smfault`'s arithmetic, checked at boot: the message of the boot of
/// 2026-12-25 decodes to GPC 0 TPC 2 SM 1 with its report masks where
/// the hypothesis had a PC, other units' ESRs are not taken for an SM,
/// and a PC is placed in the newest code containing it.
pub fn check() {
    use crate::check::record;
    let text = "Graphics Exception: ESR 0x5057b0=0x2c0009 0x5057b4=0x0 0x5057a8=0xc81eb60 0x5057ac=0x1174";
    let decoded = sm_exception(text) == Some((Place { gpc: 0, tpc: 2, sm: 1 }, 0x2c0009, 0))
        && Place { gpc: 0, tpc: 2, sm: 1 }.warp_esr() == 0x5057b0
        && esr_pairs(text).is_some_and(|(p, n)| n == 4 && p[2] == (0x5057a8, 0x0c81_eb60)
            && p[3] == (0x5057ac, 0x1174))
        && warp_error_name(0x2c0009) == "illegal instruction encoding";
    // 0x5057a8 is the warp ESR's report mask (0x728 from the SM's base),
    // not its PC (0x738): it is no SM's warp ESR, and the report bits
    // nvgpu names sum to exactly the value the message gave.
    let masks = sm_of_warp_esr(0x5057a8).is_none()
        && 0x20 + 0x40 + 0x100 + 0x200 + 0x800 + 0x2000 + 0x4000 + 0x8000 + 0x10000 + 0x80_0000
            + 0x400_0000 + 0x800_0000 == 0x0c81_eb60u32
        && 0x4 + 0x10 + 0x20 + 0x40 + 0x100 + 0x1000 == 0x1174u32;
    let others = sm_exception("Graphics Exception: ESR 0x404490=0x80000001").is_none()
        && sm_exception("Graphics SM Warp Exception on (GPC 0, TPC 2, SM 1): Illegal Instruction Encoding").is_none()
        && sm_of_warp_esr(0x504730) == Some(Place { gpc: 0, tpc: 0, sm: 0 })
        && sm_of_warp_esr(0x504730 + 2 * 0x80).is_none()
        && sm_of_warp_esr(0x504734).is_none()
        && sm_of_warp_esr(0x50c730) == Some(Place { gpc: 1, tpc: 0, sm: 0 })
        && refused(0xbadf_5040) && !refused(0x0c81_eb60);
    let code = [
        Code { va: 0x10_4020_3200, bytes: 496, header: 128, tag: 9, stage: 0x1 },
        Code { va: 0x10_4020_3400, bytes: 1152, header: 128, tag: 10, stage: 0x10 },
        Code { va: 0x10_4020_3400, bytes: 64, header: 0, tag: 11, stage: 0x20 },
    ];
    let placed = place_pc(&code, 0x10_4020_3500) == Some((code[1], 0x100))
        && place_pc(&code, 0x10_4020_3410) == Some((code[2], 0x10))
        && place_pc(&code, 0x10_4020_3880).is_none()
        && say_place(0x10_4020_3500, &code[1], 0x100).contains("instruction 8 after");
    let mut answer = [0u8; SM_STATE_BYTES];
    answer[8..12].copy_from_slice(&4u32.to_le_bytes());
    answer[12..16].copy_from_slice(&0x2c0009u32.to_le_bytes());
    answer[16..20].copy_from_slice(&0x4020_3520u32.to_le_bytes());
    answer[40..48].copy_from_slice(&0x10_4020_3520u64.to_le_bytes());
    let state = sm_state(&answer) == Some((4, 0x2c0009, 0, 0x10_4020_3520))
        && sm_state(&answer[..40]).is_none();
    record("an SM's warp exception is decoded", decoded && masks && others && placed && state,
           "the firmware's ESR message names GPC 0 TPC 2 SM 1's warp ESR and report masks (no PC); \
            the PC registers are +8 and +0xc; a PC is placed in the newest code holding it");
}
