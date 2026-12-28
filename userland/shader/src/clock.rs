//! The program that times the card's own clock: a handful of
//! instructions written by hand rather than compiled, since nothing in
//! SPIR-V core reads these registers.
//!
//! The card changes how fast its shader cores run as it heats and draws
//! power, and says so to nobody but its own firmware. A shader can still
//! see it: SR_CLOCK counts the core's cycles and SR_GLOBALTIMER counts
//! nanoseconds, so both read, about sixty thousand cycles let pass, and
//! both read again is the frequency, to within a timer tick or two over
//! some thirty-five microseconds. The registers' numbers and their
//! instruction, CS2R, are what NVIDIA's assembler makes of `%clock` and
//! `%globaltimer` for this card (ptxas -arch=sm_86, tests/clock.rs).

use crate::encode::{encode_all, sr, Deps, ICmp, Instr, Mem, Op, Src};
use alloc::vec::Vec;

/// The cycles let pass, and the most times round the loop: the loop ends
/// even on a card whose counter stands still.
pub const CYCLES: u32 = 60_000;
pub const ROUNDS: u32 = 20_000;
/// General registers the program uses.
pub const REGISTERS: u32 = 16;
/// Words it stores at the address in c[0][0]: the nanosecond timer before
/// and after (two words each, low first), the cycle counter before and
/// after.
pub const WORDS: usize = 6;

const RZ: u8 = 255;

/// The program, for one thread: machine code, no header.
pub fn program() -> Vec<u32> {
    // Every fixed-latency result is waited for the longest an instruction
    // can say, 15 cycles: more than any of these needs, and a loop timed
    // by the clock itself does not mind.
    let fixed = |op: Op| Instr { op, deps: Deps { delay: 15, ..Deps::default() } };
    let store = |offset: i32, data: u8| Instr {
        op: Op::Stg { addr: 2, offset, data, mem: Mem::B64, guard: None },
        deps: Deps { delay: 2, wait: 1, rd: Some(1), ..Deps::default() },
    };
    let code = [
        Instr {
            op: Op::Ldc { dst: 2, cb: 0, offset: 0, mem: Mem::B64, index: RZ },
            deps: Deps { delay: 2, wr: Some(0), ..Deps::default() },
        },
        fixed(Op::Mov { dst: 10, src: Src::Imm(ROUNDS) }),
        fixed(Op::Cs2r { dst: 4, sr: sr::GLOBAL_TIMER, wide: true }),
        fixed(Op::Cs2r { dst: 8, sr: sr::CLOCK, wide: false }),
        fixed(Op::Label(0)),
        fixed(Op::Cs2r { dst: 9, sr: sr::CLOCK, wide: false }),
        // R0 = R9 - R8, as the compiler subtracts: a wrap of the counter
        // comes out right.
        fixed(Op::IMad { dst: 0, a: Src::R(8), b: Src::Imm(u32::MAX), c: Src::R(9), signed: false }),
        fixed(Op::IAdd3 { dst: 10, a: Src::R(10), b: Src::Imm(u32::MAX), c: Src::Zero }),
        fixed(Op::ISetP { dst: 0, a: Src::R(0), b: Src::Imm(CYCLES), cmp: ICmp::Lt, signed: false }),
        fixed(Op::ISetP { dst: 1, a: Src::R(10), b: Src::Imm(0), cmp: ICmp::Ne, signed: false }),
        fixed(Op::PLop3 { dst: 0, a: 0, b: 1, lut: 0xc0 }),
        fixed(Op::Bra { cond: Some((0, false)), to: 0 }),
        fixed(Op::Cs2r { dst: 6, sr: sr::GLOBAL_TIMER, wide: true }),
        store(0, 4),
        store(8, 6),
        store(16, 8),
        Instr { op: Op::Exit, deps: Deps { delay: 5, wait: 1 << 1, ..Deps::default() } },
    ];
    encode_all(&code)
}

/// Megahertz from what the program stored, and the microseconds it was
/// measured over. None before it has run, or for numbers no card could
/// give (a loop that ran out of rounds with the counter still included).
pub fn megahertz(w: &[u32; WORDS]) -> Option<(u32, u32)> {
    let ns = (w[2] as u64 | (w[3] as u64) << 32).checked_sub(w[0] as u64 | (w[1] as u64) << 32)?;
    let cycles = w[5].wrapping_sub(w[4]) as u64;
    if cycles < CYCLES as u64 || !(5_000..5_000_000).contains(&ns) {
        return None;
    }
    let mhz = (cycles * 1000 + ns / 2) / ns;
    (50..10_000).contains(&mhz).then_some((mhz as u32, (ns / 1000) as u32))
}
