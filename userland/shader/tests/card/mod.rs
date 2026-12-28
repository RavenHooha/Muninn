//! A model of the card for compute programs, shared by the tests that
//! run what the compiler made: every thread of a workgroup in turn until
//! it reaches BAR.SYNC or EXIT, then the next - which is a workgroup's
//! meaning for programs whose threads only meet at barriers - with the
//! constant buffers the driver would bind, global memory where the
//! buffers are, and each workgroup's shared memory. The instructions are
//! read back from their bits as the encoder lays them out (NAK's
//! positions), so a wrong field is a wrong answer here.
#![allow(dead_code)]

use std::collections::BTreeMap;

/// The card, as far as these programs go.
pub struct Card {
    pub cbs: BTreeMap<u8, Vec<u8>>,
    /// Buffers: (card address, bytes).
    pub memory: Vec<(u64, Vec<u8>)>,
}

/// The cycle counter and the nanosecond timer, and what an instruction
/// adds to each: this test thread's card's.
#[derive(Clone, Copy, Default)]
pub struct Time {
    pub clock: u64,
    pub ns: u64,
    pub per_instruction: (u64, u64),
}

std::thread_local! {
    pub static TIME: std::cell::Cell<Time> = std::cell::Cell::default();
}

impl Card {
    pub fn at(&mut self, va: u64) -> &mut [u8] {
        for (base, m) in self.memory.iter_mut() {
            if va >= *base && va + 4 <= *base + m.len() as u64 {
                let o = (va - *base) as usize;
                return &mut m[o..o + 4];
            }
        }
        panic!("an access to {va:#x}, in no buffer: the card would fault");
    }
    pub fn read(&mut self, va: u64) -> u32 {
        let b = self.at(va);
        u32::from_le_bytes([b[0], b[1], b[2], b[3]])
    }
    pub fn write(&mut self, va: u64, v: u32) {
        self.at(va).copy_from_slice(&v.to_le_bytes());
    }
    pub fn cb(&self, cb: u8, at: u32) -> u32 {
        let b = &self.cbs[&cb];
        let at = at as usize;
        if at + 4 > b.len() {
            return 0;
        }
        u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
    }
}

struct Thread {
    r: [u32; 256],
    p: [bool; 8],
    pc: usize,
    done: bool,
}

/// What one thread did when it stopped: reached a barrier, or exited.
enum Stop {
    Bar,
    Exit,
}

/// One thread run until a barrier or EXIT.
#[allow(clippy::too_many_lines)]
fn step(card: &mut Card, shared: &mut [u8], code: &[u128], t: &mut Thread, tid: [u32; 3], ctaid: [u32; 3]) -> Stop {
    let f = |w: u128, lo: u32, n: u32| ((w >> lo) & ((1u128 << n) - 1)) as u32;
    let sext = |v: u32, bits: u32| ((v << (32 - bits)) as i32 >> (32 - bits)) as i64;
    for _ in 0..1_000_000 {
        let w = code[t.pc];
        let mut time = TIME.get();
        time.clock += time.per_instruction.0;
        time.ns += time.per_instruction.1;
        TIME.set(time);
        t.pc += 1;
        t.r[255] = 0;
        t.p[7] = true;
        let guard = t.p[f(w, 12, 3) as usize] != (f(w, 15, 1) == 1);
        let r = t.r;
        // Negation modifiers only where the float ops have them: in the
        // integer ops those bits are other fields (SHF's wrap, LOP3's
        // table).
        let float = matches!(f(w, 0, 9), 0x020 | 0x021 | 0x023 | 0x009 | 0x00b);
        let reg = |at: u32, neg: u32| {
            let v = r[f(w, at, 8) as usize];
            if float && f(w, neg, 1) == 1 { v ^ 0x8000_0000 } else { v }
        };
        let a = reg(24, 72);
        // A constant buffer operand (forms 5 and 3): c[58:54][53:38],
        // its sign at 63 for the float ops.
        let cbo = || {
            let v = card.cb(f(w, 54, 5) as u8, f(w, 38, 16));
            if float && f(w, 63, 1) == 1 { v ^ 0x8000_0000 } else { v }
        };
        let (s1, s2) = match f(w, 9, 3) {
            1 => (reg(32, 63), reg(64, 75)),
            4 => (f(w, 32, 32), reg(64, 75)),
            2 => (reg(64, 75), f(w, 32, 32)),
            5 => (cbo(), reg(64, 75)),
            3 => (reg(64, 75), cbo()),
            _ => (0, 0),
        };
        let fl = f32::from_bits;
        let dst = f(w, 16, 8) as usize;
        let pr = |p: &[bool; 8], at: u32, not: u32| p[f(w, at, 3) as usize] != (f(w, not, 1) == 1);
        let opcode = f(w, 0, 12);
        // Control flow and what ignores the guard here.
        match opcode {
            0x94d => {
                t.done = true;
                return Stop::Exit;
            }
            0x947 => {
                if guard {
                    let rel = sext(f(w, 34, 32), 32);
                    t.pc = (t.pc as i64 + rel / 4) as usize;
                }
                continue;
            }
            // Barriers for reconvergence (BSSY, BSYNC, BREAK, the clear),
            // NOP, CCTL: nothing to threads run one at a time.
            0x945 | 0x941 | 0x942 | 0x355 | 0x918 | 0x98f => continue,
            // MEMBAR: nothing either - every store here has landed before
            // the next instruction, which is what a barrier waits for, so
            // a guarded one (the shared memory check's) is the same as
            // any. Its fields are still read: a scope the hardware has
            // no name for, or the MMIO bit, is a wrong encoding.
            0x992 => {
                assert!(matches!(f(w, 76, 3), 0 | 2 | 3), "MEMBAR scope {}", f(w, 76, 3));
                assert_eq!(f(w, 72, 1), 0, "MEMBAR with the MMIO bit");
                continue;
            }
            0xb1d => return Stop::Bar,
            _ => {}
        }
        if !guard {
            continue;
        }
        let words_of = |m: u32| match m { 5 => 2, 6 => 4, _ => 1 };
        let addr64 = |r: &[u32; 256], at: u32| {
            let x = f(w, at, 8) as usize;
            if x == 255 { 0 } else { r[x] as u64 | (r[x + 1] as u64) << 32 }
        };
        match opcode {
            // LDC
            0xb82 => {
                let idx = r[f(w, 24, 8) as usize];
                let at = f(w, 38, 16).wrapping_add(idx);
                let cb = f(w, 54, 5) as u8;
                let n = words_of(f(w, 73, 3));
                for k in 0..n {
                    t.r[dst + k] = card.cb(cb, at + 4 * k as u32);
                }
                continue;
            }
            // LDG: zeros where its predicate (stored backwards) fails.
            0x981 => {
                let p = t.p[(7 - f(w, 64, 3)) as usize] != (f(w, 67, 1) == 1);
                let va = (addr64(&r, 24) as i64 + sext(f(w, 40, 24), 24)) as u64;
                for k in 0..words_of(f(w, 73, 3)) {
                    t.r[dst + k] = if p { card.read(va + 4 * k as u64) } else { 0 };
                }
                continue;
            }
            0x986 => {
                let va = (addr64(&r, 24) as i64 + sext(f(w, 40, 24), 24)) as u64;
                let d = f(w, 32, 8) as usize;
                for k in 0..words_of(f(w, 73, 3)) {
                    card.write(va + 4 * k as u64, r[d + k]);
                }
                continue;
            }
            0x9a8 => {
                let va = (addr64(&r, 24) as i64 + sext(f(w, 40, 24), 24)) as u64;
                let old = card.read(va);
                let d = r[f(w, 32, 8) as usize];
                let signed = f(w, 73, 3) == 1;
                let new = match f(w, 87, 4) {
                    0 => old.wrapping_add(d),
                    1 => if signed { (old as i32).min(d as i32) as u32 } else { old.min(d) },
                    2 => if signed { (old as i32).max(d as i32) as u32 } else { old.max(d) },
                    5 => old & d,
                    6 => old | d,
                    7 => old ^ d,
                    8 => d,
                    o => panic!("atom op {o}"),
                };
                card.write(va, new);
                t.r[dst] = old;
                continue;
            }
            0x984 | 0x988 | 0x98c => {
                let base = r[f(w, 24, 8) as usize] as i64;
                let at = (base + sext(f(w, 40, 24), 24)) as usize;
                let n = words_of(f(w, 73, 3));
                if at + 4 * n > shared.len() {
                    panic!("shared memory at {at:#x}, past its {:#x} bytes", shared.len());
                }
                let rd = |s: &[u8], o: usize| u32::from_le_bytes([s[o], s[o + 1], s[o + 2], s[o + 3]]);
                match opcode {
                    0x984 => for k in 0..n { t.r[dst + k] = rd(shared, at + 4 * k) },
                    0x988 => {
                        let d = f(w, 32, 8) as usize;
                        for k in 0..n {
                            shared[at + 4 * k..at + 4 * k + 4].copy_from_slice(&r[d + k].to_le_bytes());
                        }
                    }
                    _ => {
                        // NAK's set_atom_op: ADD 0, EXCH 8.
                        let old = rd(shared, at);
                        let data = r[f(w, 32, 8) as usize];
                        let new = match f(w, 87, 4) {
                            0 => old.wrapping_add(data),
                            8 => data,
                            op => panic!("ATOMS op {op} is not modelled"),
                        };
                        shared[at..at + 4].copy_from_slice(&new.to_le_bytes());
                        t.r[dst] = old;
                    }
                }
                continue;
            }
            // IPA: a pixel shader's attribute (64:71, in words), taken
            // here from "constant buffer" 31 at the attribute's address -
            // the model's stand-in for the interpolated value.
            0x326 => {
                t.r[dst] = card.cb(31, f(w, 64, 8) * 4);
                continue;
            }
            0x805 => {
                let v = match f(w, 72, 8) {
                    0x50 => time.clock,
                    0x52 => time.ns,
                    x => panic!("CS2R {x:#x}"),
                };
                t.r[dst] = v as u32;
                if f(w, 80, 1) == 1 {
                    t.r[dst + 1] = (v >> 32) as u32;
                }
                continue;
            }
            0x919 => {
                t.r[dst] = match f(w, 72, 8) {
                    0x00 => tid[0] % 32,
                    x @ 0x21..=0x23 => tid[(x - 0x21) as usize],
                    x @ 0x25..=0x27 => ctaid[(x - 0x25) as usize],
                    x => panic!("S2R {x:#x}"),
                };
                continue;
            }
            0x81c => {
                let lut = f(w, 64, 3) | f(w, 72, 5) << 3;
                let (x0, x1, x2) = (pr(&t.p, 87, 90), pr(&t.p, 77, 80), pr(&t.p, 68, 71));
                let bit = (x0 as u32) << 2 | (x1 as u32) << 1 | x2 as u32;
                t.p[f(w, 81, 3) as usize] = lut >> bit & 1 == 1;
                continue;
            }
            _ => {}
        }
        match opcode & 0x1ff {
            0x002 => t.r[dst] = s1,
            0x024 => t.r[dst] = a.wrapping_mul(s1).wrapping_add(s2),
            // IADD3, no carries.
            0x010 => t.r[dst] = a.wrapping_add(s1).wrapping_add(s2),
            0x025 => {
                let c = f(w, 64, 8) as usize;
                let cv = if c == 255 { 0 } else { r[c] as u64 | (r[c + 1] as u64) << 32 };
                let v = (a as u64) * (s1 as u64) + cv;
                t.r[dst] = v as u32;
                t.r[dst + 1] = (v >> 32) as u32;
            }
            0x007 => t.r[dst] = if pr(&t.p, 87, 90) { a } else { s1 },
            0x017 => {
                let (max, signed) = (f(w, 90, 1) == 1, f(w, 73, 1) == 1);
                t.r[dst] = match (max, signed) {
                    (false, false) => a.min(s1),
                    (true, false) => a.max(s1),
                    (false, true) => (a as i32).min(s1 as i32) as u32,
                    (true, true) => (a as i32).max(s1 as i32) as u32,
                };
            }
            0x00c => {
                let s = f(w, 73, 1) == 1;
                let (x, y) = if s { (a as i32 as i64, s1 as i32 as i64) } else { (a as i64, s1 as i64) };
                t.p[f(w, 81, 3) as usize] = match f(w, 76, 3) {
                    1 => x < y, 2 => x == y, 3 => x <= y, 4 => x > y, 5 => x != y, 6 => x >= y, o => panic!("isetp {o}"),
                };
            }
            0x012 => {
                // LOP3's third source is a register: NAK never makes form
                // 2 (an immediate there), the suspect of the illegal
                // encoding of 2026-12-24/25 - refused here as the card is
                // believed to refuse it (GPUSAFE step 9 checks).
                assert!(matches!(f(w, 9, 3), 1 | 4), "LOP3 in form {}: its third source is not a register, \
                         which NAK never makes", f(w, 9, 3));
                let lut = f(w, 72, 8);
                let mut v = 0u32;
                for bit in 0..32 {
                    let i = ((a >> bit) & 1) << 2 | ((s1 >> bit) & 1) << 1 | ((s2 >> bit) & 1);
                    v |= ((lut >> i) & 1) << bit;
                }
                t.r[dst] = v;
            }
            0x019 => {
                let right = f(w, 76, 1) == 1;
                let signed = f(w, 73, 2) == 2 && right;
                let mut by = s1;
                if f(w, 75, 1) == 1 {
                    by &= 31;
                }
                t.r[dst] = if right {
                    let x = s2;
                    if signed { ((x as i32) >> by.min(31)) as u32 } else if by >= 32 { 0 } else { x >> by }
                } else if by >= 32 {
                    0
                } else {
                    a << by
                };
            }
            0x106 => {
                t.r[dst] = if f(w, 74, 1) == 1 { (s1 as i32 as f32).to_bits() } else { (s1 as f32).to_bits() };
            }
            0x105 => {
                t.r[dst] = if f(w, 72, 1) == 1 { fl(s1) as i32 as u32 } else { fl(s1) as u32 };
            }
            0x109 => t.r[dst] = s1.count_ones(),
            // BREV, IABS.
            0x101 => t.r[dst] = s1.reverse_bits(),
            0x013 => t.r[dst] = (s1 as i32).wrapping_abs() as u32,
            // FLO: the leading one (.S32 at 73: the leading bit unlike the
            // sign), -1 for none; .SH at 74: 31 minus it.
            0x100 => {
                let v = if f(w, 73, 1) == 1 && (s1 as i32) < 0 { !s1 } else { s1 };
                let pos: i64 = if v == 0 { -1 } else { 31 - v.leading_zeros() as i64 };
                t.r[dst] = if pos < 0 { u32::MAX } else if f(w, 74, 1) == 1 { (31 - pos) as u32 } else { pos as u32 };
            }
            // BMSK, .W at 75: position and width taken mod 32.
            0x01b => {
                let (pos, width) = if f(w, 75, 1) == 1 { (a & 31, s1 & 31) } else { (a.min(32), s1.min(32)) };
                t.r[dst] = ((((1u64 << width) - 1) << pos) & 0xffff_ffff) as u32;
            }
            0x020 => t.r[dst] = (fl(a) * fl(s1)).to_bits(),
            // FADD, with .SAT (77) clamping to [0, 1] and NaN to 0.
            0x021 => {
                let v = fl(a) + fl(if f(w, 9, 3) == 2 { s2 } else { s1 });
                t.r[dst] = if f(w, 77, 1) == 1 { sat(v) } else { v }.to_bits();
            }
            // FSETP: the comparison (79:76) of a (|a| with bit 73) and b,
            // ANDed with the accumulating predicate (89:87, not at 90),
            // into the predicate at 83:81.
            0x00b => {
                let x = if f(w, 73, 1) == 1 { fl(a).abs() } else { fl(a) };
                let y = fl(s1);
                let unord = x.is_nan() || y.is_nan();
                let c = f(w, 76, 4);
                let r = match c & 7 {
                    1 => x < y, 2 => x == y, 3 => x <= y, 4 => x > y, 5 => x != y && !unord, 6 => x >= y,
                    o => panic!("fsetp {o}"),
                };
                let r = if c & 8 != 0 { r || unord } else { r && !unord };
                t.p[f(w, 81, 3) as usize] = r && pr(&t.p, 87, 90);
            }
            // FMNMX: the smaller (PT at 89:87) or larger (!PT), a NaN
            // giving the other operand.
            0x009 => {
                let (x, y) = (fl(a), fl(s1));
                t.r[dst] = if pr(&t.p, 87, 90) { x.min(y) } else { x.max(y) }.to_bits();
            }
            // MUFU: only RCP (4) is modelled.
            0x108 => {
                assert_eq!(f(w, 74, 6), 4, "only MUFU.RCP is modelled");
                t.r[dst] = (1.0 / fl(s1)).to_bits();
            }
            // FRND, rounding by 79:78.
            0x107 => {
                let x = fl(s1);
                t.r[dst] = match f(w, 78, 2) {
                    0 => round_even(x), 1 => x.floor(), 2 => x.ceil(), _ => x.trunc(),
                }.to_bits();
            }
            // F2F.F32.F16: the half (61:60 selecting H0 or H1) widened.
            0x104 => {
                assert_eq!((f(w, 75, 2), f(w, 84, 2)), (2, 1), "only F2F.F32.F16 is modelled");
                let h = if f(w, 60, 2) == 1 { s1 >> 16 } else { s1 & 0xffff };
                t.r[dst] = (half_to_f64(h as u16) as f32).to_bits();
            }
            // F2FP.PACK_AB: a to the high half, b to the low, each rounded
            // to nearest even.
            0x03e => {
                assert_eq!(f(w, 79, 2), 0, "only round-to-nearest-even F2FP is modelled");
                t.r[dst] = (f64_to_half(fl(a) as f64) as u32) << 16 | f64_to_half(fl(s1) as f64) as u32;
            }
            0x023 => t.r[dst] = (fl(a) * fl(s1) + fl(s2)).to_bits(),
            o => panic!("not modelled: {o:#x} ({opcode:#x}) at {}", t.pc - 1),
        }
    }
    panic!("ran too long");
}

/// One thread run to EXIT (a pixel shader, say): its registers then.
pub fn run_thread(card: &mut Card, code: &[u32]) -> [u32; 256] {
    let code: Vec<u128> = code.chunks(4)
        .map(|c| c[0] as u128 | (c[1] as u128) << 32 | (c[2] as u128) << 64 | (c[3] as u128) << 96)
        .collect();
    let mut t = Thread { r: [0; 256], p: [false; 8], pc: 0, done: false };
    let mut shared = Vec::new();
    match step(card, &mut shared, &code, &mut t, [0; 3], [0; 3]) {
        Stop::Exit => t.r,
        Stop::Bar => panic!("a barrier in a single thread"),
    }
}

/// [0, 1], NaN to 0: .SAT.
fn sat(v: f32) -> f32 {
    if v > 0.0 { v.min(1.0) } else { 0.0 }
}

/// Round to nearest, ties to even.
pub fn round_even(x: f32) -> f32 {
    let r = x.round();
    if (x - x.trunc()).abs() == 0.5 && r % 2.0 != 0.0 { r - x.signum() } else { r }
}

/// A half's value, by its definition: (-1)^s 2^(e-15) (1 + m/1024), or
/// 2^-14 (m/1024) for a denormal.
pub fn half_to_f64(h: u16) -> f64 {
    let s = if h & 0x8000 != 0 { -1.0 } else { 1.0 };
    let e = ((h >> 10) & 0x1f) as i32;
    let m = (h & 0x3ff) as f64;
    match e {
        0 => s * m / 1024.0 * 2f64.powi(-14),
        31 => if m == 0.0 { s * f64::INFINITY } else { f64::NAN },
        e => s * (1.0 + m / 1024.0) * 2f64.powi(e - 15),
    }
}

/// The nearest half to `x`, ties to the even significand, by search
/// over every finite half rather than by bit arithmetic - the reference
/// the compiler's own rounding is checked against. Past the largest half
/// by half an ulp or more: infinity.
pub fn f64_to_half(x: f64) -> u16 {
    if x.is_nan() {
        return 0x7e00;
    }
    let sign = if x.is_sign_negative() { 0x8000 } else { 0 };
    let a = x.abs();
    if a >= 65520.0 {
        return sign | 0x7c00;
    }
    // The largest finite half at or below a (halves 0..0x7bff increase).
    let (mut lo, mut hi) = (0u16, 0x7bff);
    while lo < hi {
        let mid = (lo + hi + 1) / 2;
        if half_to_f64(mid) <= a { lo = mid } else { hi = mid - 1 }
    }
    let below = lo;
    let above = below + 1;
    let (db, da) = (a - half_to_f64(below), half_to_f64(above) - a);
    let pick = if db < da { below } else if da < db { above } else if below & 1 == 0 { below } else { above };
    sign | pick
}

/// A grid run: every workgroup in turn, its threads in rounds that end
/// at barriers.
pub fn dispatch(card: &mut Card, code: &[u32], local: [u32; 3], groups: [u32; 3], shared_bytes: u32) {
    let code: Vec<u128> = code.chunks(4)
        .map(|c| c[0] as u128 | (c[1] as u128) << 32 | (c[2] as u128) << 64 | (c[3] as u128) << 96)
        .collect();
    let n = (local[0] * local[1] * local[2]) as usize;
    for gz in 0..groups[2] {
        for gy in 0..groups[1] {
            for gx in 0..groups[0] {
                let mut shared = vec![0xcdu8; shared_bytes as usize];
                let mut threads: Vec<Thread> = (0..n).map(|_| Thread { r: [0; 256], p: [false; 8], pc: 0, done: false }).collect();
                loop {
                    let mut at_bar = 0;
                    for (i, t) in threads.iter_mut().enumerate() {
                        if t.done {
                            continue;
                        }
                        let i = i as u32;
                        let tid = [i % local[0], (i / local[0]) % local[1], i / (local[0] * local[1])];
                        if let Stop::Bar = step(card, &mut shared, &code, t, tid, [gx, gy, gz]) {
                            at_bar += 1;
                        }
                    }
                    let exited = threads.iter().filter(|t| t.done).count();
                    if exited == n {
                        break;
                    }
                    assert_eq!(at_bar + exited, n, "threads stopped neither at a barrier nor at the end");
                    assert_eq!(exited, 0, "some threads exited while others waited at a barrier");
                }
            }
        }
    }
}

/// Little-endian bytes of words.
pub fn le(ws: &[u32]) -> Vec<u8> {
    ws.iter().flat_map(|w| w.to_le_bytes()).collect()
}

/// SPIR-V words of a module's bytes.
pub fn words(b: &[u8]) -> Vec<u32> {
    b.chunks(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
}
