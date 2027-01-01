//! The operations run on the build machine, one thread of them - not to
//! learn what a shader computes, which only the card can say, but to
//! learn whether two lists of operations compute the same: a shader
//! before and after a pass that must not change it (compile/relieve.rs).
//!
//! Everything a thread reads from outside - constant buffers, memory,
//! textures, its own ids, its inputs - is made up from a seed, the same
//! for both lists: a word is a small integer, or a float near zero,
//! by where it is read from, so that integer compares and float
//! compares both go each way and loops are some short and some long.
//! Memory the thread writes reads back as written. Arithmetic is the
//! hardware's where that is cheap to say here and a stand-in where it
//! is not (a square root by Newton's steps, a sine by a parabola): all
//! that matters is that the same operation on the same values gives the
//! same answer in both lists.
//!
//! What is compared is what the thread does that can be seen: every
//! store, output, atomic, barrier and discard with its values, in order,
//! and every label passed and branch taken - hashed as they happen. A
//! run stops at its end or after a number of branches, which is the same
//! place in both lists when they compute the same.

use super::*;

/// What a run did: the hash of everything it did that can be seen, how
/// many such things, the branches it ran and whether it reached the end.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub struct Ran {
    pub trace: u64,
    pub effects: u32,
    pub branches: u32,
    pub ended: bool,
}

fn mix(a: u64, b: u64) -> u64 {
    let mut x = (a ^ 0x9e37_79b9_7f4a_7c15).wrapping_add(b).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x ^= x >> 31;
    x = x.wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 29)
}

/// A made-up word: a small integer, a float in [0, 1), a float in
/// [-2, 2), or an integer up to a few hundred.
fn shape(h: u64) -> u32 {
    let frac = ((h >> 8) & 0xff_ffff) as f32 / 16_777_216.0;
    match h & 3 {
        0 => ((h >> 8) % 6) as u32,
        1 => frac.to_bits(),
        2 => (frac * 4.0 - 2.0).to_bits(),
        _ => ((h >> 8) % 300) as u32,
    }
}

fn f(bits: u32) -> f32 {
    f32::from_bits(bits)
}

fn sqrt(x: f32) -> f32 {
    if !(x > 0.0) {
        return if x == 0.0 { 0.0 } else { f32::NAN };
    }
    if x == f32::INFINITY {
        return x;
    }
    let mut y = f32::from_bits((x.to_bits() >> 1) + 0x1fc0_0000);
    for _ in 0..6 {
        y = 0.5 * (y + x / y);
    }
    y
}

/// `x` rounded to a whole number, by the hardware's modes (0 to the
/// nearest even, 1 down, 2 up, 3 toward zero).
fn whole(x: f32, mode: u8) -> f32 {
    if !(x.to_bits() & 0x7fff_ffff < 0x4b00_0000) {
        return x;
    }
    let t = (x as i32) as f32;
    let down = if t > x { t - 1.0 } else { t };
    match mode {
        1 => down,
        2 => if down < x { down + 1.0 } else { down },
        3 => t,
        _ => {
            let d = x - down;
            if d > 0.5 || (d == 0.5 && (down as i32) & 1 != 0) { down + 1.0 } else { down }
        }
    }
}

fn mufu(op: MuFu, x: f32) -> f32 {
    // A sine by a parabola over each half turn: the shape, not the digits.
    let wave = |x: f32| {
        let t = x * core::f32::consts::FRAC_1_PI;
        let t = t - 2.0 * whole(t * 0.5, 1);
        if t < 1.0 { 4.0 * t * (1.0 - t) } else { -4.0 * (t - 1.0) * (2.0 - t) }
    };
    match op {
        MuFu::Sin => wave(x),
        MuFu::Cos => wave(x + core::f32::consts::FRAC_PI_2),
        MuFu::Rcp => 1.0 / x,
        MuFu::Sqrt => sqrt(x),
        MuFu::Rsq => 1.0 / sqrt(x),
        // 2^x between whole powers by a straight line, and its inverse.
        MuFu::Exp2 => {
            let k = whole(x.clamp(-126.0, 127.0), 1);
            f32::from_bits((((k as i32) + 127) as u32) << 23) * (1.0 + (x.clamp(-126.0, 127.0) - k))
        }
        MuFu::Log2 => {
            if !(x > 0.0) {
                return if x == 0.0 { f32::NEG_INFINITY } else { f32::NAN };
            }
            let b = x.to_bits();
            ((b >> 23) as i32 - 127) as f32 + (f32::from_bits((b & 0x7f_ffff) | 0x3f80_0000) - 1.0)
        }
    }
}

fn fcmp(c: FCmp, a: f32, b: f32) -> bool {
    let unordered = a != a || b != b;
    match c {
        FCmp::OrdLt => a < b,
        FCmp::OrdEq => a == b,
        FCmp::OrdLe => a <= b,
        FCmp::OrdGt => a > b,
        FCmp::OrdNe => !unordered && a != b,
        FCmp::OrdGe => a >= b,
        FCmp::UnordLt => unordered || a < b,
        FCmp::UnordEq => unordered || a == b,
        FCmp::UnordLe => unordered || a <= b,
        FCmp::UnordGt => unordered || a > b,
        FCmp::UnordNe => unordered || a != b,
        FCmp::UnordGe => unordered || a >= b,
    }
}

fn icmp(c: ICmp, signed: bool, a: u32, b: u32) -> bool {
    let o = if signed { (a as i32).cmp(&(b as i32)) } else { a.cmp(&b) };
    use core::cmp::Ordering::*;
    match c {
        ICmp::Lt => o == Less,
        ICmp::Eq => o == Equal,
        ICmp::Le => o != Greater,
        ICmp::Gt => o == Greater,
        ICmp::Ne => o != Equal,
        ICmp::Ge => o != Less,
    }
}

struct Thread {
    seed: u64,
    reg: Vec<u32>,
    /// Global and shared memory the thread has written, by byte address.
    global: BTreeMap<u64, u32>,
    shared: BTreeMap<u64, u32>,
    trace: u64,
    effects: u32,
}

impl Thread {
    fn val(&self, v: Val) -> u32 {
        match v {
            Val::Imm(x) => x,
            Val::V(x) => self.reg[x as usize],
            Val::N(x) => self.reg[x as usize] ^ 0x8000_0000,
            Val::C { cb, offset, neg } => self.constant(cb, offset as u32) ^ if neg { 0x8000_0000 } else { 0 },
        }
    }

    fn constant(&self, cb: u8, at: u32) -> u32 {
        shape(mix(mix(self.seed, 0x100 + cb as u64), at as u64))
    }

    fn global(&self, at: u64) -> u32 {
        self.global.get(&at).copied().unwrap_or_else(|| shape(mix(mix(self.seed, 2), at)))
    }

    fn shared(&self, at: u64) -> u32 {
        self.shared.get(&at).copied().unwrap_or_else(|| shape(mix(mix(self.seed, 3), at)))
    }

    /// Something the thread did that can be seen.
    fn effect(&mut self, kind: u64, words: &[u32]) {
        self.trace = mix(self.trace, kind);
        for w in words {
            self.trace = mix(self.trace, *w as u64);
        }
        self.effects += 1;
    }

    /// A word from outside that depends on `words`: a texel, an input.
    fn outside(&self, kind: u64, words: &[u32], k: usize) -> u32 {
        let mut h = mix(self.seed, kind);
        for w in words {
            h = mix(h, *w as u64);
        }
        shape(mix(h, k as u64))
    }

    fn atom(op: Atom, old: u32, data: u32, cmp: Option<u32>) -> u32 {
        match (op, cmp) {
            (_, Some(c)) => if old == c { data } else { old },
            (Atom::Add, _) => old.wrapping_add(data),
            (Atom::Min, _) => old.min(data),
            (Atom::Max, _) => old.max(data),
            (Atom::And, _) => old & data,
            (Atom::Or, _) => old | data,
            (Atom::Xor, _) => old ^ data,
            _ => data,
        }
    }
}

/// One thread through `ir` from its first operation, everything from
/// outside made up from `seed`, until it ends or has run `branches`
/// branches. `hit`: each operation it ran is marked.
pub(super) fn run(ir: &[Ir], seed: u32, branches: u32, hit: &mut [bool]) -> Ran {
    let mut top: V = 0;
    let mut label_at: BTreeMap<u32, usize> = BTreeMap::new();
    for (k, i) in ir.iter().enumerate() {
        for v in defs(i).into_iter().chain(uses(i)) {
            top = top.max(v);
        }
        if let Ir::Label(l) = i {
            label_at.insert(*l, k);
        }
    }
    let mut t = Thread {
        seed: seed as u64, reg: vec![0; top as usize + 1], global: BTreeMap::new(), shared: BTreeMap::new(),
        trace: 0, effects: 0,
    };
    let mut ran = 0u32;
    let mut pc = 0usize;
    while pc < ir.len() {
        let i = &ir[pc];
        hit[pc] = true;
        pc += 1;
        let pred = |t: &Thread, p: &Option<(V, bool)>| p.is_none_or(|(v, n)| (t.reg[v as usize] != 0) != n);
        match i {
            Ir::Label(l) => t.trace = mix(t.trace, 0x1000_0000 + *l as u64),
            Ir::Bra { to, cond } => {
                let taken = pred(&t, cond);
                t.trace = mix(t.trace, 0x2000_0000 + taken as u64);
                ran += 1;
                if ran >= branches {
                    return Ran { trace: t.trace, effects: t.effects, branches: ran, ended: false };
                }
                if taken {
                    match label_at.get(to) {
                        Some(at) => pc = *at,
                        None => break,
                    }
                }
            }
            Ir::Kill { cond } => {
                let k = pred(&t, cond);
                t.effect(1, &[k as u32]);
            }
            Ir::BSsy { .. } | Ir::BSync { .. } | Ir::Break { .. } | Ir::BClear { .. } | Ir::Nop => {}
            Ir::Bar => t.effect(2, &[]),
            Ir::MemBar { pred: p, .. } => {
                let k = pred(&t, p);
                t.effect(3, &[k as u32]);
            }
            Ir::CCtl { op } => t.effect(4, &[*op as u32]),
            Ir::Mov { dst, src } => t.reg[*dst as usize] = t.val(*src),
            Ir::Copy { moves } => {
                let vals: Vec<u32> = moves.iter().map(|m| t.val(m.1)).collect();
                for (m, v) in moves.iter().zip(vals) {
                    t.reg[m.0 as usize] = v;
                }
            }
            Ir::MuFu { dst, op, src } => t.reg[*dst as usize] = mufu(*op, f(t.val(*src))).to_bits(),
            Ir::FMnMx { dst, a, b, max } => {
                let (x, y) = (f(t.val(*a)), f(t.val(*b)));
                // The other operand when one is not a number.
                let r = if x != x { y } else if y != y { x } else if (x > y) == *max { x } else { y };
                t.reg[*dst as usize] = r.to_bits();
            }
            Ir::FMul { dst, a, b, .. } => t.reg[*dst as usize] = (f(t.val(*a)) * f(t.val(*b))).to_bits(),
            Ir::FAdd { dst, a, b, sat } => {
                let r = f(t.val(*a)) + f(t.val(*b));
                t.reg[*dst as usize] = if *sat { if r != r { 0.0 } else { r.clamp(0.0, 1.0) } } else { r }.to_bits();
            }
            Ir::FFma { dst, a, b, c } => t.reg[*dst as usize] = (f(t.val(*a)) * f(t.val(*b)) + f(t.val(*c))).to_bits(),
            Ir::Ldc { dst, cb, offset, index, .. } => {
                let at = (*offset as u32).wrapping_add(index.map_or(0, |x| t.val(x)));
                for (k, d) in dst.iter().enumerate() {
                    t.reg[*d as usize] = t.constant(*cb, at.wrapping_add(4 * k as u32));
                }
            }
            Ir::IMad { dst, a, b, c } => {
                t.reg[*dst as usize] = t.val(*a).wrapping_mul(t.val(*b)).wrapping_add(t.val(*c));
            }
            Ir::Shf { dst, x, by, right, signed } => {
                let (x, by) = (t.reg[*x as usize], *by as u32);
                t.reg[*dst as usize] = shift(x, by, *right, *signed);
            }
            Ir::ShfR { dst, x, by, right, signed } => {
                let (x, by) = (t.reg[*x as usize], t.reg[*by as usize]);
                t.reg[*dst as usize] = shift(x, by, *right, *signed);
            }
            Ir::Lop3 { dst, a, b, c, lut } => {
                let (a, b, c) = (t.reg[*a as usize], t.val(*b), t.val(*c));
                let mut r = 0u32;
                for bit in 0..32 {
                    let k = ((a >> bit) & 1) << 2 | ((b >> bit) & 1) << 1 | ((c >> bit) & 1);
                    r |= ((*lut as u32 >> k) & 1) << bit;
                }
                t.reg[*dst as usize] = r;
            }
            Ir::Cvt { dst, src, to_float, signed, frnd } => {
                let x = t.reg[*src as usize];
                t.reg[*dst as usize] = match (frnd, to_float, signed) {
                    (Some(mode), _, _) => whole(f(x), *mode).to_bits(),
                    (None, true, true) => (x as i32 as f32).to_bits(),
                    (None, true, false) => (x as f32).to_bits(),
                    (None, false, true) => f(x) as i32 as u32,
                    (None, false, false) => f(x) as u32,
                };
            }
            Ir::Shfl { dst, src, lane, c, mode } => {
                let x = t.reg[*src as usize];
                t.reg[*dst as usize] = t.outside(10, &[x, *lane as u32, *c as u32, *mode as u32], 0);
            }
            Ir::FSwzAdd { dst, a, b, ops } => {
                let (x, y) = (t.reg[*a as usize], t.reg[*b as usize]);
                t.reg[*dst as usize] = t.outside(11, &[x, y, *ops as u32], 0);
            }
            Ir::IMulHi { dst, a, b, signed } => {
                let (x, y) = (t.reg[*a as usize], t.val(*b));
                t.reg[*dst as usize] = if *signed {
                    ((x as i32 as i64 * y as i32 as i64) >> 32) as u32
                } else {
                    ((x as u64 * y as u64) >> 32) as u32
                };
            }
            Ir::F2F16 { dst, src, high } => {
                let x = t.reg[*src as usize];
                t.reg[*dst as usize] = f16_to_f32(if *high { (x >> 16) as u16 } else { x as u16 });
            }
            Ir::F2FP { dst, a, b } => {
                let (x, y) = (t.reg[*a as usize], t.val(*b));
                t.reg[*dst as usize] = (f32_to_f16(x) as u32) << 16 | f32_to_f16(y) as u32;
            }
            Ir::SetP { dst, a, b, cmp } => {
                let (x, y) = (t.val(*a), t.val(*b));
                t.reg[*dst as usize] = match cmp {
                    Cmp::F(c) => fcmp(*c, f(x), f(y)),
                    Cmp::FAbs(c) => fcmp(*c, f(x & 0x7fff_ffff), f(y)),
                    Cmp::I(c, signed) => icmp(*c, *signed, x, y),
                } as u32;
            }
            Ir::Sel { dst, cond, a, b } => {
                t.reg[*dst as usize] = if (t.reg[cond.0 as usize] != 0) != cond.1 { t.val(*a) } else { t.val(*b) };
            }
            Ir::IMnMx { dst, a, b, max, signed } => {
                let (x, y) = (t.val(*a), t.val(*b));
                let greater = if *signed { (x as i32) > (y as i32) } else { x > y };
                t.reg[*dst as usize] = if greater == *max { x } else { y };
            }
            Ir::PLop3 { dst, a, b, lut } => {
                let k = (t.reg[*a as usize] & 1) << 2 | (t.reg[*b as usize] & 1) << 1;
                t.reg[*dst as usize] = (*lut as u32 >> k) & 1;
            }
            Ir::IMadWide { dst, a, b, c } => {
                let sum = (t.reg[*a as usize] as u64).wrapping_mul(t.val(*b) as u64)
                    .wrapping_add(t.reg[c[0] as usize] as u64 | (t.reg[c[1] as usize] as u64) << 32);
                t.reg[dst[0] as usize] = sum as u32;
                t.reg[dst[1] as usize] = (sum >> 32) as u32;
            }
            Ir::PopC { dst, src } => t.reg[*dst as usize] = t.reg[*src as usize].count_ones(),
            Ir::BRev { dst, src } => t.reg[*dst as usize] = t.reg[*src as usize].reverse_bits(),
            Ir::IAbs { dst, src } => t.reg[*dst as usize] = (t.reg[*src as usize] as i32).unsigned_abs(),
            Ir::Flo { dst, src, signed, shift } => {
                let x = t.reg[*src as usize];
                let x = if *signed && (x as i32) < 0 { !x } else { x };
                t.reg[*dst as usize] = match (x, shift) {
                    (0, _) => u32::MAX,
                    (_, true) => x.leading_zeros(),
                    (_, false) => 31 - x.leading_zeros(),
                };
            }
            Ir::BMsk { dst, pos, width } => {
                let (p, w) = (t.reg[*pos as usize] & 31, t.reg[*width as usize] & 31);
                t.reg[*dst as usize] = ((1u32 << w) - 1) << p;
            }
            Ir::S2R { dst, sr } => t.reg[*dst as usize] = (mix(mix(t.seed, 4), *sr as u64) % 8) as u32,
            Ir::Ald { dst, addr, vtx } => {
                let v = vtx.map_or(0, |x| t.reg[x as usize]);
                for (k, d) in dst.iter().enumerate() {
                    t.reg[*d as usize] = t.outside(12, &[*addr as u32, v], k);
                }
            }
            Ir::Ipa { dst, addr, offset, .. } => {
                let o = offset.map_or(0, |x| t.reg[x as usize]);
                t.reg[*dst as usize] = t.outside(13, &[*addr as u32, o], 0);
            }
            Ir::PixLd { dst, val } => t.reg[*dst as usize] = t.outside(14, &[*val as u32], 0),
            Ir::Isberd { dst, src } => {
                let x = t.reg[*src as usize];
                t.reg[*dst as usize] = t.outside(15, &[x], 0);
            }
            Ir::Emit { dst, handle, cut } => {
                let h = t.reg[*handle as usize];
                t.effect(5, &[h, *cut as u32]);
                t.reg[*dst as usize] = h.wrapping_add(1);
            }
            Ir::OutFinal { handle } => {
                let h = t.reg[*handle as usize];
                t.effect(6, &[h]);
            }
            Ir::Ast { addr, vals, vtx } => {
                let mut w: Vec<u32> = vals.iter().map(|v| t.val(*v)).collect();
                w.push(*addr as u32);
                w.push(vtx.map_or(0, |x| t.reg[x as usize]));
                t.effect(7, &w);
            }
            Ir::Out { vals } => {
                let w: Vec<u32> = vals.iter().flat_map(|(r, v)| [*r as u32, t.val(*v)]).collect();
                t.effect(8, &w);
            }
            Ir::Tex { dst, src0, src1, cb, mask, .. } => {
                let mut w: Vec<u32> = src0.iter().chain(src1.iter()).map(|v| t.val(*v)).collect();
                w.push(cb.map_or(0, |(c, o)| (c as u32) << 16 | o as u32));
                w.push(*mask as u32);
                for (k, d) in dst.iter().enumerate() {
                    t.reg[*d as usize] = t.outside(16, &w, k);
                }
            }
            Ir::Ldg { dst, addr, offset, pred: p, .. } => {
                let inside = pred(&t, p);
                let at = (t.reg[addr[0] as usize] as u64 | (t.reg[addr[1] as usize] as u64) << 32)
                    .wrapping_add(*offset as i64 as u64);
                for (k, d) in dst.iter().enumerate() {
                    t.reg[*d as usize] = if inside { t.global(at.wrapping_add(4 * k as u64)) } else { 0 };
                }
            }
            Ir::Stg { addr, offset, vals, pred: p } => {
                let inside = pred(&t, p);
                let at = (t.reg[addr[0] as usize] as u64 | (t.reg[addr[1] as usize] as u64) << 32)
                    .wrapping_add(*offset as i64 as u64);
                let mut w: Vec<u32> = vals.iter().map(|v| t.val(*v)).collect();
                if inside {
                    for (k, v) in w.iter().enumerate() {
                        t.global.insert(at.wrapping_add(4 * k as u64), *v);
                    }
                }
                w.extend([at as u32, (at >> 32) as u32, inside as u32]);
                t.effect(9, &w);
            }
            Ir::AtomG { dst, addr, offset, data, cmp, op, pred: p, .. } => {
                let inside = pred(&t, p);
                let at = (t.reg[addr[0] as usize] as u64 | (t.reg[addr[1] as usize] as u64) << 32)
                    .wrapping_add(*offset as i64 as u64);
                let (data, cmp) = (t.val(*data), cmp.map(|c| t.val(c)));
                let old = if inside { t.global(at) } else { 0 };
                if inside {
                    t.global.insert(at, Thread::atom(*op, old, data, cmp));
                }
                t.effect(20, &[at as u32, (at >> 32) as u32, data, cmp.unwrap_or(0), inside as u32]);
                t.reg[*dst as usize] = old;
            }
            Ir::Lds { dst, addr, offset } => {
                let at = (addr.map_or(0, |x| t.reg[x as usize]) as u64).wrapping_add(*offset as i64 as u64);
                for (k, d) in dst.iter().enumerate() {
                    t.reg[*d as usize] = t.shared(at.wrapping_add(4 * k as u64));
                }
            }
            Ir::Sts { addr, offset, vals } => {
                let at = (addr.map_or(0, |x| t.reg[x as usize]) as u64).wrapping_add(*offset as i64 as u64);
                let mut w: Vec<u32> = vals.iter().map(|v| t.val(*v)).collect();
                for (k, v) in w.iter().enumerate() {
                    t.shared.insert(at.wrapping_add(4 * k as u64), *v);
                }
                w.push(at as u32);
                t.effect(21, &w);
            }
            Ir::AtomS { dst, addr, offset, data, cmp, op, .. } => {
                let at = (addr.map_or(0, |x| t.reg[x as usize]) as u64).wrapping_add(*offset as i64 as u64);
                let (data, cmp) = (t.val(*data), cmp.map(|c| t.val(c)));
                let old = t.shared(at);
                t.shared.insert(at, Thread::atom(*op, old, data, cmp));
                t.effect(22, &[at as u32, data, cmp.unwrap_or(0)]);
                t.reg[*dst as usize] = old;
            }
            Ir::Su { op, dst, coord, data, handle, .. } => {
                let mut w: Vec<u32> = coord.iter().map(|v| t.val(*v)).collect();
                w.push(t.reg[*handle as usize]);
                match op {
                    SuOp::Ld { mask } => {
                        w.push(*mask as u32);
                        for (k, d) in dst.iter().enumerate() {
                            t.reg[*d as usize] = t.outside(17, &w, k);
                        }
                    }
                    _ => {
                        w.extend(data.iter().map(|v| t.val(*v)));
                        t.effect(23, &w);
                        for (k, d) in dst.iter().enumerate() {
                            t.reg[*d as usize] = t.outside(18, &w, k);
                        }
                    }
                }
            }
        }
    }
    Ran { trace: t.trace, effects: t.effects, branches: ran, ended: true }
}

fn shift(x: u32, by: u32, right: bool, signed: bool) -> u32 {
    match (right, signed, by >= 32) {
        (false, _, true) | (true, false, true) => 0,
        (true, true, true) => ((x as i32) >> 31) as u32,
        (false, _, false) => x << by,
        (true, false, false) => x >> by,
        (true, true, false) => ((x as i32) >> by) as u32,
    }
}

/// What comparing a shader with and without relief found (`relief_agrees`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Agreed {
    /// The operations the allocator is given without relief, and with.
    pub held: usize,
    pub relieved: usize,
    /// The operations relief made again, and how many of them some
    /// thread ran: what the comparison actually tried.
    pub again: usize,
    pub again_run: usize,
    /// Everything the threads did that can be seen, and the threads that
    /// reached the end (the rest stopped at the branch limit).
    pub effects: u64,
    pub ended: u32,
}

/// A module compiled with and without relief (compile/relieve.rs), and
/// `threads` threads run through both: each with its own made-up world,
/// the same for the two, for `branches` branches at most. An error if
/// any thread did anything different - the first that did, and how.
pub fn relief_agrees(words: &[u32], bind: Bindings<'_>, spec: &[(u32, u64)], opts: Options, threads: u32,
                     branches: u32) -> Result<Agreed, String> {
    let (mut held, mut relieved): (Vec<Ir>, Vec<Ir>) = (Vec::new(), Vec::new());
    compile_seen(words, bind, spec, Options { hold: true, ..opts }, &mut |ir, _| held = ir.to_vec())?;
    compile_seen(words, bind, spec, Options { hold: false, ..opts }, &mut |ir, _| relieved = ir.to_vec())?;
    // What relief made has a number past every value there was.
    let before = held.iter().flat_map(|i| defs(i).into_iter().chain(uses(i))).max().unwrap_or(0);
    let mut found = Agreed { held: held.len(), relieved: relieved.len(), again: 0, again_run: 0, effects: 0, ended: 0 };
    let mut hit_held = vec![false; held.len()];
    let mut hit = vec![false; relieved.len()];
    for seed in 0..threads {
        let a = run(&held, seed, branches, &mut hit_held);
        let b = run(&relieved, seed, branches, &mut hit);
        if a != b {
            return Err(format!("thread {seed} held: {a:?}, relieved: {b:?}"));
        }
        found.effects += a.effects as u64;
        found.ended += a.ended as u32;
    }
    for (k, i) in relieved.iter().enumerate() {
        if defs(i).iter().any(|d| *d > before) {
            found.again += 1;
            found.again_run += hit[k] as usize;
        }
    }
    Ok(found)
}
