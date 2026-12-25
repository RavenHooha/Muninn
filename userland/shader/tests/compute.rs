//! Compute shaders and storage buffers, compiled from VKCOMPUTE's own
//! GLSL (userland/vkcompute/shaders, built with glslang) and run on a
//! model of the card: every thread of a workgroup in turn until it
//! reaches BAR.SYNC or EXIT, then the next - which is a workgroup's
//! meaning for programs whose threads only meet at barriers - with the
//! constant buffers the driver would bind, global memory where the
//! buffers are, and each workgroup's shared memory. The instructions
//! are read back from their bits as the encoder lays them out (NAK's
//! positions), so a wrong field is a wrong answer here. The answers
//! wanted are the ones VKCOMPUTE checks on the card.

use shader::{compile_with, Kind};
use std::collections::BTreeMap;

static REDUCE: &[u8] = include_bytes!("../../vkcompute/shaders/reduce.comp.spv");
static PALETTE: &[u8] = include_bytes!("../../vkcompute/shaders/palette.comp.spv");
static PALETTE_FRAG: &[u8] = include_bytes!("../../vkcompute/shaders/palette.frag.spv");
static QUAD_VERT: &[u8] = include_bytes!("../../vkcompute/shaders/quad.vert.spv");
static CARRY: &[u8] = include_bytes!("glsl/carry.comp.spv");
static LOOPRET: &[u8] = include_bytes!("glsl/loopret.comp.spv");

/// With DUMP_DIR set, the code is written there too, for a disassembler.
fn dump(name: &str, code: &[u32]) {
    if let Ok(dir) = std::env::var("DUMP_DIR") {
        let bytes: Vec<u8> = code.iter().flat_map(|w| w.to_le_bytes()).collect();
        std::fs::write(format!("{dir}/{name}.bin"), bytes).unwrap();
    }
}

fn words(b: &[u8]) -> Vec<u32> {
    b.chunks(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
}

/// The driver's layout for these shaders: push constants at slot 0,
/// set 0 at slot 1 with each storage buffer's sixteen bytes at 16 *
/// binding.
fn bind(set: u32, binding: u32, kind: Kind) -> Option<(u8, u16)> {
    match kind {
        Kind::Push => Some((0, 0)),
        Kind::Storage => Some(((1 + set) as u8, (16 * binding) as u16)),
        _ => None,
    }
}

/// The card, as far as these programs go.
struct Card {
    cbs: BTreeMap<u8, Vec<u8>>,
    /// Buffers: (card address, bytes).
    memory: Vec<(u64, Vec<u8>)>,
}

impl Card {
    fn at(&mut self, va: u64) -> &mut [u8] {
        for (base, m) in self.memory.iter_mut() {
            if va >= *base && va + 4 <= *base + m.len() as u64 {
                let o = (va - *base) as usize;
                return &mut m[o..o + 4];
            }
        }
        panic!("an access to {va:#x}, in no buffer: the card would fault");
    }
    fn read(&mut self, va: u64) -> u32 {
        let b = self.at(va);
        u32::from_le_bytes([b[0], b[1], b[2], b[3]])
    }
    fn write(&mut self, va: u64, v: u32) {
        self.at(va).copy_from_slice(&v.to_le_bytes());
    }
    fn cb(&self, cb: u8, at: u32) -> u32 {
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
        let (s1, s2) = match f(w, 9, 3) {
            1 => (reg(32, 63), reg(64, 75)),
            4 => (f(w, 32, 32), reg(64, 75)),
            2 => (reg(64, 75), f(w, 32, 32)),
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
            // NOP, MEMBAR, CCTL: nothing to threads run one at a time.
            0x945 | 0x941 | 0x942 | 0x355 | 0x918 | 0x992 | 0x98f => continue,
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
                        assert_eq!(f(w, 87, 4), 0, "only ATOMS.ADD is modelled");
                        let old = rd(shared, at);
                        let new = old.wrapping_add(r[f(w, 32, 8) as usize]);
                        shared[at..at + 4].copy_from_slice(&new.to_le_bytes());
                        t.r[dst] = old;
                    }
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
            0x020 => t.r[dst] = (fl(a) * fl(s1)).to_bits(),
            0x021 => t.r[dst] = (fl(a) + fl(if f(w, 9, 3) == 2 { s2 } else { s1 })).to_bits(),
            0x023 => t.r[dst] = (fl(a) * fl(s1) + fl(s2)).to_bits(),
            o => panic!("not modelled: {o:#x} ({opcode:#x}) at {}", t.pc - 1),
        }
    }
    panic!("ran too long");
}

/// A grid run: every workgroup in turn, its threads in rounds that end
/// at barriers.
fn dispatch(card: &mut Card, code: &[u32], local: [u32; 3], groups: [u32; 3], shared_bytes: u32) {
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

const SRC: u64 = 0x10_0000_0000;
const DST: u64 = 0x10_0000_1000;
const SENTINEL: u32 = 0xdead_beef;

fn le(ws: &[u32]) -> Vec<u8> {
    ws.iter().flat_map(|w| w.to_le_bytes()).collect()
}

#[test]
fn the_reduction_vkcompute_runs() {
    let c = compile_with(&words(REDUCE), &bind).unwrap();
    dump("reduce", &c.code);
    let info = c.compute.expect("a compute shader's facts");
    assert_eq!(info.local_size, [64, 1, 1]);
    assert_eq!(info.shared_bytes, 256);
    assert!(info.barriers);
    // Push constants: scale 3, far 256; the group counts at byte 256.
    let mut push = vec![0u32; 128];
    push[0] = 3;
    push[1] = 256;
    push[64] = 4;
    push[65] = 1;
    push[66] = 1;
    // Set 0: src (range 1 KiB of a 2 KiB buffer), dst (range 64 bytes).
    let set = le(&[SRC as u32, (SRC >> 32) as u32, 1024, 0, DST as u32, (DST >> 32) as u32, 64, 0]);
    let mut src = vec![SENTINEL; 512];
    for (i, w) in src.iter_mut().enumerate().take(256) {
        *w = i as u32 + 1;
    }
    let mut dst = vec![SENTINEL; 512];
    dst[..16].fill(0);
    let mut card = Card {
        cbs: BTreeMap::from([(0, le(&push)), (1, set)]),
        memory: vec![(SRC, le(&src)), (DST, le(&dst))],
    };
    dispatch(&mut card, &c.code, info.local_size, [4, 1, 1], info.shared_bytes);
    let got: Vec<u32> = (0..8).map(|k| card.read(DST + 4 * k)).collect();
    // total, groups, length, outside, then the four sums: 3 * the sum
    // of 64g+1 ..= 64g+64.
    let sums: Vec<u32> = (0..4).map(|g| 3 * (64 * 64 * g + 2080)).collect();
    assert_eq!(got, [32896, 4, 256, 0, sums[0], sums[1], sums[2], sums[3]]);
    // sums[256] lies past dst's 64 bytes: the store did not happen.
    assert_eq!(card.read(DST + 16 + 4 * 256), SENTINEL);
}

#[test]
fn the_palette_vkcompute_draws_with() {
    let c = compile_with(&words(PALETTE), &bind).unwrap();
    dump("palette", &c.code);
    let info = c.compute.unwrap();
    assert_eq!((info.local_size, info.shared_bytes, info.barriers), ([4, 1, 1], 0, false));
    let set = le(&[DST as u32, (DST >> 32) as u32, 80, 0]);
    let mut card = Card {
        cbs: BTreeMap::from([(0, vec![0; 512]), (1, set)]),
        memory: vec![(DST, vec![0; 256])],
    };
    dispatch(&mut card, &c.code, info.local_size, [1, 1, 1], 0);
    let got: Vec<f32> = (0..16).map(|k| f32::from_bits(card.read(DST + 4 * k))).collect();
    assert_eq!(got, [0.0, 0.0, 0.0, 1.0, 1.0, 0.0, 0.25, 1.0, 0.0, 1.0, 0.5, 1.0, 1.0, 1.0, 0.75, 1.0]);
    assert_eq!(card.read(DST + 64), 1);
}

#[test]
fn a_pixel_shader_reads_a_storage_buffer() {
    // The pixel shader compiles, reading the palette by LDG under a
    // bounds predicate, the index dynamic.
    let c = compile_with(&words(PALETTE_FRAG), &bind).unwrap();
    dump("palette_frag", &c.code);
    let ops: Vec<u32> = c.code.chunks(4).map(|i| i[0] & 0xfff).collect();
    assert!(ops.contains(&0x981), "an LDG");
    assert!(c.compute.is_none());
    // And the vertex shader that draws it: the vertex index alone.
    compile_with(&words(QUAD_VERT), &bind).unwrap();
}

#[test]
fn carries_borrows_and_bit_counts() {
    let c = compile_with(&words(CARRY), &bind).unwrap();
    for (a, b) in [(0xffff_fff0u32, 0x20u32), (5, 9), (9, 5), (0, 0)] {
        let set = le(&[DST as u32, (DST >> 32) as u32, 28, 0]);
        let mut card = Card {
            cbs: BTreeMap::from([(0, vec![0; 512]), (1, set)]),
            memory: vec![(DST, le(&[a, b, 0, 0, 0, 0, 0, 0]))],
        };
        dispatch(&mut card, &c.code, [1, 1, 1], [1, 1, 1], 0);
        let got: Vec<u32> = (0..7).map(|k| card.read(DST + 4 * k)).collect();
        let (sum, carried) = a.overflowing_add(b);
        let (diff, borrowed) = a.overflowing_sub(b);
        assert_eq!(got, [a, b, sum, carried as u32, diff, borrowed as u32, a.count_ones()], "a {a:#x} b {b:#x}");
    }
}

/// A return from inside a loop: each returning thread leaves the loop's
/// convergence barrier (BREAK on it) before it branches away, so the
/// threads still looping are not held at the loop's BSYNC for it - and the
/// answers are the ones each thread's path gives.
#[test]
fn a_return_inside_a_loop() {
    let c = compile_with(&words(LOOPRET), &bind).unwrap();
    let ops: Vec<u32> = c.code.chunks(4).map(|i| i[0] & 0xfff).collect();
    let (bssy, brk) = (ops.iter().filter(|&&o| o == 0x945).count(), ops.iter().filter(|&&o| o == 0x942).count());
    assert!(bssy >= 1, "no loop barrier");
    assert!(brk >= 1, "no BREAK before the return");
    // BREAK names the loop's barrier: bits 19:16, as BSSY's do.
    let bar_of = |op: u32| c.code.chunks(4).find(|i| i[0] & 0xfff == op).map(|i| (i[0] >> 16) & 0xf);
    assert_eq!(bar_of(0x942), bar_of(0x945), "BREAK leaves a barrier other than the loop's");
    let info = c.compute.as_ref().unwrap();
    let set = le(&[DST as u32, (DST >> 32) as u32, 32, 0]);
    let mut card = Card {
        cbs: BTreeMap::from([(0, vec![0; 512]), (1, set)]),
        memory: vec![(DST, le(&[0u32; 8]))],
    };
    dispatch(&mut card, &c.code, info.local_size, [1, 1, 1], 0);
    let got: Vec<u32> = (0..8).map(|k| card.read(DST + 4 * k)).collect();
    assert_eq!(got, [1, 31, 61, 91, 121, 999, 999, 999]);
}
