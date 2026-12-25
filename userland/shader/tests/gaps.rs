//! The compiler gaps Monsters & Memories' shaders reached through DXVK on
//! the card on 2026-12-24 (build cbdc253), each with a glslang-built
//! shader of its own in tests/glsl, checked bit by bit where the bits
//! are the point and run on the card model (tests/card) where the answer
//! is: uniform buffers past the constant buffer slots and indexed at run
//! time, OpIsNan and OpIsInf, OpSNegate, a switch on a value, booleans
//! used in later blocks, the pack and unpack instructions, the pixel
//! shader's depth output, and unsigned division by a value.

use shader::{compile_with, Kind};
use std::collections::BTreeMap;

mod card;
use card::{dispatch, f64_to_half, half_to_f64, le, round_even, words, Card};

static UBO: &[u8] = include_bytes!("glsl/ubo.comp.spv");
static FLOATBITS: &[u8] = include_bytes!("glsl/floatbits.comp.spv");

const OUT: u64 = 0x10_0000_0000;
const FAR: u64 = 0x10_0000_2000;

fn f(x: f32) -> u32 {
    x.to_bits()
}

/// Each instruction as a 128-bit value.
fn instructions(code: &[u32]) -> Vec<u128> {
    code.chunks(4).map(|c| c[0] as u128 | (c[1] as u128) << 32 | (c[2] as u128) << 64 | (c[3] as u128) << 96).collect()
}

/// Uniform buffer 1 has a constant buffer (slot 5); uniform buffer 2 does
/// not - the grid's slots are taken - and its sixteen bytes are at 32 in
/// set 0's constant buffer (slot 1), the storage buffer's at 0.
fn ubo_binding(set: u32, binding: u32, kind: Kind) -> Option<(u8, u16)> {
    match (set, binding, kind) {
        (0, 1, Kind::Uniform) => Some((5, 0)),
        (0, _, Kind::Storage | Kind::UniformMemory) => Some((1, (16 * binding) as u16)),
        (_, _, Kind::Push) => Some((0, 0)),
        _ => None,
    }
}

#[test]
fn uniform_buffers_indexed_at_run_time_and_read_by_address() {
    let c = compile_with(&words(UBO), &ubo_binding).unwrap();
    let ops: Vec<u128> = instructions(&c.code);
    // LDC at a register offset (bits 31:24 not RZ) from slot 5.
    assert!(ops.iter().any(|&i| i & 0xfff == 0xb82 && (i >> 54) & 0x1f == 5 && (i >> 24) & 0xff != 0xff),
            "no LDC from slot 5 at a register offset");
    // The far buffer by LDG, its descriptor by LDC from slot 1 at 32.
    assert!(ops.iter().any(|&i| i & 0xfff == 0x981), "no LDG");
    assert!(ops.iter().any(|&i| i & 0xfff == 0xb82 && (i >> 54) & 0x1f == 1 && (i >> 38) & 0xffff == 32),
            "the far buffer's address not read from its descriptor");
    let mut table = Vec::new();
    for e in 0..8u32 {
        for k in 0..4u32 {
            table.push(f((10 * e + k) as f32));
        }
    }
    let mut near = table.clone();
    near.extend([3, 0, 0, 0]); // k at 128
    for col in 0..3u32 {
        near.extend([f(100.0 + col as f32), f(200.0 + col as f32), f(300.0 + col as f32), 0]);
    }
    let mut far = vec![2u32, 0, 0, 0];
    for r in 0..4u32 {
        far.extend((0..4).map(|k| f((1000 + 10 * r + k) as f32)));
    }
    // Far's range ends before rows[3]: those read as zeros.
    let set = le(&[OUT as u32, (OUT >> 32) as u32, 4 * 68, 0, 0, 0, 0, 0, FAR as u32, (FAR >> 32) as u32, 64, 0]);
    let mut card = Card {
        cbs: BTreeMap::from([(0, vec![0; 512]), (1, set), (5, le(&near))]),
        memory: vec![(OUT, vec![0xcd; 4 * 80]), (FAR, le(&far))],
    };
    dispatch(&mut card, &c.code, [4, 1, 1], [1, 1, 1], 0);
    let o = |card: &mut Card, n: u64| -> [f32; 4] {
        [0, 1, 2, 3].map(|k| f32::from_bits(card.read(OUT + 16 * n + 4 * k)))
    };
    for i in 0..4u32 {
        let e = (i + 3) & 7;
        assert_eq!(o(&mut card, i as u64), [0, 1, 2, 3].map(|k| (10 * e + k) as f32), "table[(i + k) & 7], i {i}");
        let rows = if i < 3 { [0, 1, 2, 3].map(|k| 2.0 * (1000 + 10 * i + k) as f32) } else { [0.0; 4] };
        assert_eq!(o(&mut card, 4 + i as u64), rows, "rows[i] * scale, i {i}");
        let col = i % 3;
        assert_eq!(o(&mut card, 8 + i as u64), [100.0 + col as f32, 200.0 + col as f32, 300.0 + col as f32, 1.0],
                   "m[i % 3], i {i}");
        let r = 3 - i;
        let fr = if r < 3 { (1000 + 10 * r + i) as f32 } else { 0.0 };
        assert_eq!(o(&mut card, 12 + i as u64), [fr, (10 * i + i) as f32, 0.0, 0.0], "rows[3 - i][i], table[i][i], i {i}");
        assert_eq!(f32::from_bits(card.read(OUT + 256 + 4 * i as u64)), (70 + i) as f32, "table[7][i], i {i}");
    }
}

/// One storage buffer, set 0 binding 0, its sixteen bytes at 0 of slot 1.
fn one_buffer(set: u32, binding: u32, kind: Kind) -> Option<(u8, u16)> {
    match kind {
        Kind::Storage => Some(((1 + set) as u8, (16 * binding) as u16)),
        Kind::Push => Some((0, 0)),
        _ => None,
    }
}

/// A buffer of `words` words at OUT, `init` in it, bound as set 0
/// binding 0 for one workgroup of `local` threads.
fn run_one(code: &[u32], local: u32, init: &[u32]) -> Vec<u32> {
    let set = le(&[OUT as u32, (OUT >> 32) as u32, 4 * init.len() as u32, 0]);
    let mut card = Card { cbs: BTreeMap::from([(0, vec![0; 512]), (1, set)]), memory: vec![(OUT, le(init))] };
    dispatch(&mut card, code, [local, 1, 1], [1, 1, 1], 0);
    (0..init.len() as u64).map(|k| card.read(OUT + 4 * k)).collect()
}

fn clampf(x: f32, lo: f32, hi: f32) -> f32 {
    if x.is_nan() { lo } else { x.max(lo).min(hi) }
}

#[test]
fn nan_inf_negation_packing_and_unpacking() {
    let c = compile_with(&words(FLOATBITS), &one_buffer).unwrap();
    let ops = instructions(&c.code);
    // FSETP.NEU x, x for isnan; FSETP.EQ |x|, +inf (bit 73) for isinf.
    let fsetp = |cmp: u128, abs: u128| ops.iter().any(|&i| i & 0x1ff == 0x00b && (i >> 76) & 0xf == cmp && (i >> 73) & 1 == abs);
    assert!(fsetp(13, 0), "no FSETP.NEU");
    assert!(fsetp(2, 1) && ops.iter().any(|&i| i & 0x1ff == 0x00b && (i >> 32) as u32 == 0x7f80_0000),
            "no FSETP.EQ |x|, +inf");
    assert!(ops.iter().any(|&i| i & 0x1ff == 0x03e), "no F2FP for packHalf2x16");
    let f2f: Vec<u128> = ops.iter().copied().filter(|&i| i & 0x1ff == 0x104).collect();
    assert_eq!(f2f.iter().map(|i| (i >> 60) & 3).collect::<Vec<_>>(), [0, 1], "F2F.F32.F16 of H0 then H1");
    let xs = [0.0f32, -1.5, f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 0.3, 70000.0, -0.000_061_03];
    let ix = [0i32, 1, -1, i32::MIN, i32::MAX, 12345, -77, 2];
    let ux = [0u32, 0x3c00_c000, 0x7fff_8001, 0x0001_03ff, 0x7c00_fc00, 0x8000_7fff, 0xdead_beef, 0x7e00_0400];
    let mut init = vec![0u32; 200];
    for i in 0..8 {
        init[i] = xs[i].to_bits();
        init[8 + i] = ix[i] as u32;
        init[16 + i] = ux[i];
    }
    let got = run_one(&c.code, 8, &init);
    let fa = |k: usize| f32::from_bits(got[k]);
    for i in 0..8 {
        let x = xs[i];
        assert_eq!(got[24 + i], x.is_nan() as u32, "isnan({x})");
        assert_eq!(got[32 + i], x.is_infinite() as u32, "isinf({x})");
        assert_eq!(got[40 + i], ix[i].wrapping_neg() as u32, "-{}", ix[i]);
        let ph = (f64_to_half((-x * 0.5) as f64) as u32) << 16 | f64_to_half(x as f64) as u32;
        assert_eq!(got[48 + i], ph, "packHalf2x16({x}, {})", -x * 0.5);
        for k in 0..2 {
            let want = half_to_f64((ux[i] >> (16 * k)) as u16) as f32;
            let g = fa(56 + 2 * i + k);
            assert!(g == want || (g.is_nan() && want.is_nan()), "unpackHalf2x16({:#x})[{k}] = {g}, not {want}", ux[i]);
        }
        let v = [x, x * 0.25, -x, 0.5];
        let un = |c: f32, s: f32| round_even(clampf(c, 0.0, 1.0) * s) as u32;
        let sn = |c: f32, s: f32| round_even(clampf(c, -1.0, 1.0) * s) as i32 as u32;
        let pu4 = (0..4).fold(0, |a, k| a | un(v[k], 255.0) << (8 * k));
        let ps4 = (0..4).fold(0, |a, k| a | (sn(v[k], 127.0) & 0xff) << (8 * k));
        assert_eq!(got[72 + i], pu4, "packUnorm4x8({v:?})");
        assert_eq!(got[80 + i], ps4, "packSnorm4x8({v:?})");
        assert_eq!(got[88 + i], un(v[0], 65535.0) | un(v[1], 65535.0) << 16, "packUnorm2x16({v:?})");
        assert_eq!(got[96 + i], (sn(v[2], 32767.0) & 0xffff) | sn(v[3], 32767.0) << 16, "packSnorm2x16({v:?})");
        let u = ux[i];
        for k in 0..4 {
            let byte = (u >> (8 * k)) & 0xff;
            assert_eq!(fa(104 + 4 * i + k), byte as f32 * (1.0f32 / 255.0), "unpackUnorm4x8({u:#x})[{k}]");
            let sb = byte as u8 as i8 as f32;
            assert_eq!(fa(136 + 4 * i + k), clampf(sb * (1.0f32 / 127.0), -1.0, 1.0), "unpackSnorm4x8({u:#x})[{k}]");
        }
        for k in 0..2 {
            let half = (u >> (16 * k)) & 0xffff;
            assert_eq!(fa(168 + 2 * i + k), half as f32 * (1.0f32 / 65535.0), "unpackUnorm2x16({u:#x})[{k}]");
            let sh = half as u16 as i16 as f32;
            assert_eq!(fa(184 + 2 * i + k), clampf(sh * (1.0f32 / 32767.0), -1.0, 1.0), "unpackSnorm2x16({u:#x})[{k}]");
        }
    }
}

static DEPTH: &[u8] = include_bytes!("glsl/depth.frag.spv");

/// The pixel shader run to its EXIT: the registers the hardware reads
/// its outputs from hold RT1 in R0..R3 and the depth in R5, with R4 the
/// sample mask's slot - NAK's packing - and the header says so.
#[test]
fn a_pixel_shader_writes_its_depth_after_its_packed_targets() {
    let c = compile_with(&words(DEPTH), &one_buffer).unwrap();
    // SPHV4T2_OMAP_TARGET bits 607:576: target 1's four components
    // (bits 4..7 of word 18); OMAP_DEPTH bit 609 (word 19 bit 1); no
    // sample mask (608).
    assert_eq!(c.header[18], 0xf0, "OMAP_TARGET");
    assert_eq!(c.header[19] & 3, 2, "OMAP_DEPTH set, OMAP_SAMPLE_MASK clear");
    // Attribute c at 0x80, position w (0x7c) 1.0: the model's IPA reads
    // them from slot 31.
    let mut attrs = vec![0u32; 64];
    attrs[0x7c / 4] = f(1.0);
    for k in 0..4 {
        attrs[0x80 / 4 + k] = f(1.5 + k as f32);
    }
    let mut card = Card { cbs: BTreeMap::from([(31, le(&attrs))]), memory: vec![] };
    let r = card::run_thread(&mut card, &c.code);
    let got: Vec<f32> = [0, 1, 2, 3, 5].iter().map(|&k| f32::from_bits(r[k])).collect();
    assert_eq!(got, [3.0, 5.0, 7.0, 9.0, 2.25], "R0..R3 = c * 2, R5 = c.w * 0.5");
    assert!(c.registers >= 6);
}

static DIVIDE: &[u8] = include_bytes!("glsl/divide.comp.spv");

/// NIR's emit_udiv as the compiler lowers it, in Rust, with the
/// reciprocal MUFU.RCP gives taken as either float neighbour of 1/d -
/// the one at or below it (`up` false) or at or above it - since the
/// hardware's is within one ulp of the true value (PTX's rcp.approx: "the
/// maximum ulp error is 1"), and so one of the two.
fn udiv_model(n: u32, d: u32, up: bool) -> (u32, u32) {
    let t = 1.0f64 / d as f64;
    let near = t as f32; // rounded to nearest
    let rf = match (up, (near as f64) < t, (near as f64) > t) {
        (true, true, _) => f32::from_bits(near.to_bits() + 1),
        (false, _, true) => f32::from_bits(near.to_bits() - 1),
        _ => near,
    };
    let est = (rf * 4294966784.0f32) as u32;
    let err = est.wrapping_mul(d.wrapping_neg());
    let rcp = est.wrapping_add(((est as u64 * err as u64) >> 32) as u32);
    let mut q = ((n as u64 * rcp as u64) >> 32) as u32;
    let mut r = n.wrapping_sub(q.wrapping_mul(d));
    for _ in 0..2 {
        if r >= d {
            q = q.wrapping_add(1);
            r = r.wrapping_sub(d);
        }
    }
    (q, r)
}

/// The sequence is exact for every divisor and dividend tried - edges, a
/// deterministic spread, and every divisor below 2^16 against dividends
/// near its multiples - whichever neighbour of 1/d the reciprocal is.
#[test]
fn the_division_sequence_is_exact() {
    let mut vals: Vec<u32> = vec![0, 1, 2, 3, 5, 7, 255, 256, 257, 65535, 65536, 65537, 0x7fff_ffff, 0x8000_0000,
                                  0x8000_0001, 0xffff_fffe, 0xffff_ffff, 1_000_000_007, 0xdead_beef];
    let mut x = 0x1234_5678u32;
    for _ in 0..4000 {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        vals.push(x);
        vals.push(x >> (x % 32));
    }
    let check = |n: u32, d: u32| {
        for up in [false, true] {
            assert_eq!(udiv_model(n, d, up), (n / d, n % d), "{n} / {d}, reciprocal rounded {}", if up { "up" } else { "down" });
        }
    };
    for &d in vals.iter().filter(|d| **d != 0) {
        for &n in vals.iter().step_by(7) {
            check(n, d);
        }
        for n in [d.wrapping_sub(1), d, d.wrapping_add(1), d.wrapping_mul(2), d.wrapping_mul(3).wrapping_sub(1), u32::MAX] {
            check(n, d);
        }
    }
    for d in 1..65536u32 {
        let top = u32::MAX / d * d;
        for n in [top.wrapping_sub(1), top, u32::MAX, d * 7 - 1, (d << 15).wrapping_sub(1)] {
            check(n, d);
        }
    }
}

/// The compiled shader on the card model: unsigned and signed quotients
/// and remainders by divisors it reads from memory.
#[test]
fn division_by_a_value() {
    let c = compile_with(&words(DIVIDE), &one_buffer).unwrap();
    let ops = instructions(&c.code);
    assert!(ops.iter().any(|&i| i & 0x1ff == 0x108 && (i >> 74) & 0x3f == 4), "no MUFU.RCP");
    assert!(ops.iter().any(|&i| i & 0x1ff == 0x020 && (i >> 32) as u32 == 4294966784.0f32.to_bits()), "no 2^32 - 512");
    let pairs: [(u32, u32); 16] = [
        (100, 7), (u32::MAX, 1), (u32::MAX, 3), (0x8000_0000, 0xffff_ffff), (7, 100), (0, 5),
        (123_456_789, 10), (0xffff_fff0, 0x8000_0001), ((-17i32) as u32, 5), (17, (-5i32) as u32),
        ((-17i32) as u32, (-5i32) as u32), (i32::MIN as u32, (-1i32) as u32), (i32::MIN as u32, 3),
        (1_000_000_007, 65537), ((-20i32) as u32, 5), (20, (-5i32) as u32),
    ];
    let mut init = vec![0u32; 96];
    for (i, (n, d)) in pairs.iter().enumerate() {
        init[i] = *n;
        init[16 + i] = *d;
    }
    let got = run_one(&c.code, 16, &init);
    for (i, &(n, d)) in pairs.iter().enumerate() {
        assert_eq!(got[32 + i], n / d, "{n} / {d}");
        assert_eq!(got[48 + i], n % d, "{n} % {d}");
        let (sn, sd) = (n as i32, d as i32);
        assert_eq!(got[64 + i] as i32, sn.wrapping_div(sd), "{sn} / {sd}");
        // OpSMod: the remainder takes the divisor's sign.
        assert_eq!(got[80 + i] as i32, sn.wrapping_rem(sd) + if sn.wrapping_rem(sd) != 0 && (sn.wrapping_rem(sd) < 0) != (sd < 0) { sd } else { 0 },
                   "{sn} mod {sd}");
    }
}

static SWITCH: &[u8] = include_bytes!("glsl/switch.comp.spv");

/// What tests/glsl/switch.comp computes, in Rust.
fn switch_model(x: i32) -> (i32, i32) {
    let mut acc = 0;
    let odd = x & 1 != 0;
    let mut k = 0;
    while k < 3 {
        match x + k {
            0 => acc += 11,
            1 => acc += 10,
            2 | 3 => acc += 100,
            7 => acc += 10000,
            -5 => { k = 100; acc -= 1; }
            _ => acc += 1000,
        }
        if odd {
            acc += 3;
        }
        k += 1;
    }
    (acc, odd as i32)
}

#[test]
fn a_switch_on_a_value_and_a_boolean_read_in_later_blocks() {
    let c = compile_with(&words(SWITCH), &one_buffer).unwrap();
    let ops = instructions(&c.code);
    // One ISETP.EQ per case literal against the selector, each followed by
    // a branch on it.
    let isetp_eq = ops.iter().filter(|&&i| i & 0x1ff == 0x00c && (i >> 76) & 7 == 2).count();
    assert!(isetp_eq >= 6, "{isetp_eq} ISETP.EQ for six case literals");
    let xs: [i32; 16] = [0, 1, 2, 3, 4, 5, 6, 7, -5, -6, -7, 100, -1, 8, -3, 9];
    let mut init = vec![0u32; 48];
    for (i, x) in xs.iter().enumerate() {
        init[i] = *x as u32;
    }
    let got = run_one(&c.code, 16, &init);
    for (i, &x) in xs.iter().enumerate() {
        assert_eq!((got[16 + i] as i32, got[32 + i] as i32), switch_model(x), "x = {x}");
    }
}

/// A SPIR-V module written word by word - for shapes glslang does not
/// make from GLSL but DXVK does: booleans made in one block and used in
/// later ones (glslang goes through variables), and a switch whose
/// targets have phis.
struct Spv {
    w: Vec<u32>,
    next: u32,
}

impl Spv {
    fn new() -> Spv {
        Spv { w: vec![0x0723_0203, 0x0001_0300, 0, 0, 0], next: 1 }
    }
    fn id(&mut self) -> u32 {
        self.next += 1;
        self.next - 1
    }
    fn op(&mut self, code: u32, args: &[u32]) {
        self.w.push(((args.len() as u32 + 1) << 16) | code);
        self.w.extend_from_slice(args);
    }
    /// `op` with a fresh result id after the result type: the id.
    fn res(&mut self, code: u32, ty: u32, args: &[u32]) -> u32 {
        let r = self.id();
        let mut a = vec![ty, r];
        a.extend_from_slice(args);
        self.op(code, &a);
        r
    }
    fn finish(mut self) -> Vec<u32> {
        self.w[3] = self.next;
        self.w
    }
}

/// A compute shader of eight threads with booleans used blocks after the
/// ones that made them - a comparison, a vector of two, a negation - and
/// a switch whose three edges into its merge carry a phi.
fn cross_block_module() -> Vec<u32> {
    let mut m = Spv::new();
    let (main, gid, buf, blk, arr) = (m.id(), m.id(), m.id(), m.id(), m.id());
    m.op(17, &[1]); // Capability Shader
    m.op(14, &[0, 1]); // MemoryModel Logical GLSL450
    m.op(15, &[5, main, u32::from_le_bytes(*b"main"), 0, gid]); // EntryPoint GLCompute
    m.op(16, &[main, 17, 8, 1, 1]); // LocalSize 8 1 1
    m.op(71, &[gid, 11, 27]); // BuiltIn LocalInvocationId
    m.op(71, &[arr, 6, 4]); // ArrayStride 4
    m.op(72, &[blk, 0, 35, 0]); // member 0 at 0
    m.op(72, &[blk, 1, 35, 32]); // member 1 at 32
    m.op(71, &[blk, 2]); // Block
    m.op(71, &[buf, 34, 0]); // DescriptorSet 0
    m.op(71, &[buf, 33, 0]); // Binding 0
    let void = m.id();
    m.op(19, &[void]);
    let fnty = m.id();
    m.op(33, &[fnty, void]);
    let int = m.id();
    m.op(21, &[int, 32, 1]);
    let uint = m.id();
    m.op(21, &[uint, 32, 0]);
    let bool_ = m.id();
    m.op(20, &[bool_]);
    let bvec2 = m.id();
    m.op(23, &[bvec2, bool_, 2]);
    let v3 = m.id();
    m.op(23, &[v3, uint, 3]);
    let pin = m.id();
    m.op(32, &[pin, 1, v3]);
    m.op(59, &[pin, gid, 1]);
    let c8 = m.res(43, uint, &[8]);
    m.op(28, &[arr, int, c8]);
    m.op(30, &[blk, arr, arr]);
    let psb = m.id();
    m.op(32, &[psb, 12, blk]);
    m.op(59, &[psb, buf, 12]);
    let pint = m.id();
    m.op(32, &[pint, 12, int]);
    let k = |m: &mut Spv, v: i32| m.res(43, int, &[v as u32]);
    let (i0, i1, i2, i7, i10, i100, i1000, i100000) =
        (k(&mut m, 0), k(&mut m, 1), k(&mut m, 2), k(&mut m, 7), k(&mut m, 10), k(&mut m, 100), k(&mut m, 1000), k(&mut m, 100000));
    m.op(54, &[void, main, 0, fnty]);
    let (entry, t1, m1, t2, m2, c1, c2, m3) = (m.id(), m.id(), m.id(), m.id(), m.id(), m.id(), m.id(), m.id());
    m.op(248, &[entry]);
    let g = m.res(61, v3, &[gid]);
    let i = m.res(81, uint, &[g, 0]);
    let px = m.res(65, pint, &[buf, i0, i]);
    let x = m.res(61, int, &[px]);
    let big = m.res(173, bool_, &[x, i10]); // SGreaterThan
    let neg = m.res(177, bool_, &[x, i0]); // SLessThan
    let bv = m.res(80, bvec2, &[neg, big]);
    m.op(247, &[m1, 0]);
    m.op(250, &[big, t1, m1]);
    m.op(248, &[t1]);
    m.op(249, &[m1]);
    m.op(248, &[m1]);
    let a1 = m.res(245, int, &[i100, t1, i0, entry]);
    let nneg = m.res(168, bool_, &[neg]); // LogicalNot of the entry's boolean
    let e1 = m.res(81, bool_, &[bv, 1]); // the vector's second component: big
    let s1 = m.res(169, int, &[e1, i7, i0]);
    let a2 = m.res(128, int, &[a1, s1]);
    m.op(247, &[m2, 0]);
    m.op(250, &[nneg, t2, m2]);
    m.op(248, &[t2]);
    let a3 = m.res(128, int, &[a2, i1000]);
    m.op(249, &[m2]);
    m.op(248, &[m2]);
    let a4 = m.res(245, int, &[a3, t2, a2, m1]);
    m.op(247, &[m3, 0]);
    m.op(251, &[x, m3, 1, c1, 2, c2]); // Switch x: default m3, 1 c1, 2 c2
    m.op(248, &[c1]);
    m.op(249, &[m3]);
    m.op(248, &[c2]);
    m.op(249, &[m3]);
    m.op(248, &[m3]);
    let a5 = m.res(245, int, &[i1, c1, i10, c2, a4, m2]);
    let s2 = m.res(169, int, &[big, i100000, i0]); // big, three blocks on
    let a6 = m.res(128, int, &[a5, s2]);
    let po = m.res(65, pint, &[buf, i1, i]);
    m.op(62, &[po, a6]);
    let _ = i2;
    m.op(253, &[]);
    m.op(56, &[]);
    m.finish()
}

#[test]
fn booleans_used_in_later_blocks_and_a_switch_with_phis() {
    let c = compile_with(&cross_block_module(), &one_buffer).unwrap();
    let xs: [i32; 8] = [-3, 0, 1, 2, 11, 12, 5, -100];
    let mut init = vec![0u32; 16];
    for (i, x) in xs.iter().enumerate() {
        init[i] = *x as u32;
    }
    let got = run_one(&c.code, 8, &init);
    for (i, &x) in xs.iter().enumerate() {
        let (big, neg) = (x > 10, x < 0);
        let a2 = if big { 107 } else { 0 };
        let a4 = if !neg { a2 + 1000 } else { a2 };
        let a5 = match x { 1 => 1, 2 => 10, _ => a4 };
        assert_eq!(got[8 + i] as i32, a5 + if big { 100000 } else { 0 }, "x = {x}");
    }
}

static LOCALINDEX: &[u8] = include_bytes!("glsl/localindex.comp.spv");

#[test]
fn local_arrays_indexed_at_run_time() {
    let c = compile_with(&words(LOCALINDEX), &one_buffer).unwrap();
    let xs: [u32; 8] = [0, 1, 2, 3, 4, 5, 6, 7];
    let mut init = vec![0u32; 56];
    init[..8].copy_from_slice(&xs);
    let got = run_one(&c.code, 8, &init);
    for (i, &j) in xs.iter().enumerate() {
        let mut t = [10, 20, 30, 40, 50, 60];
        t[(j % 6) as usize] += 5;
        assert_eq!(got[8 + i] as i32, t[((j + 1) % 6) as usize] + t[(j % 6) as usize], "t, j = {j}");
        let mut c = [[1.0f32; 4], [2.0; 4], [3.0; 4]];
        c[(j % 3) as usize][1] = 9.0;
        let (a, b) = (c[((j + 2) % 3) as usize], c[(j % 3) as usize]);
        let want: Vec<f32> = (0..4).map(|k| a[k] + b[k]).collect();
        let v: Vec<f32> = (0..4).map(|k| f32::from_bits(got[16 + 4 * i + k])).collect();
        assert_eq!(v, want, "c, j = {j}");
        let mut w = [4.0f32, 5.0, 6.0, 7.0];
        w[(j & 3) as usize] = -1.0;
        assert_eq!(f32::from_bits(got[48 + i]), w[((j + 1) & 3) as usize] + w[(j & 3) as usize], "w, j = {j}");
    }
}

static NEGBITS: &[u8] = include_bytes!("glsl/negbits.comp.spv");

/// Found by review: a float negated by a source modifier reached integer
/// code through a bitcast still carrying the modifier - a MOV with its
/// negation bit (MOV takes none), or an IMAD whose negation is two's
/// complement. And a run-time index into a 32-element local ran out of
/// predicates, every comparison made before any select.
#[test]
fn a_negated_float_as_integer_bits_and_a_large_indexed_local() {
    let c = compile_with(&words(NEGBITS), &one_buffer).unwrap();
    // No MOV (opcode 0x002, any form) with a negation bit at 63.
    for i in instructions(&c.code) {
        assert!(!(i & 0x1ff == 0x002 && (i >> 9) & 7 == 1 && (i >> 63) & 1 == 1), "a MOV with a negation: {i:032x}");
    }
    let xs = [1.5f32, -2.0, 0.0, -0.0, 3.25, f32::INFINITY, -1e-30, 100.0];
    let ds = [1u32, 3, 7, 2, 5, 11, 9, 6];
    let mut init = vec![0u32; 56];
    for i in 0..8 {
        init[i] = xs[i].to_bits();
        init[8 + i] = ds[i];
    }
    let got = run_one(&c.code, 8, &init);
    for i in 0..8 {
        let u = (-xs[i]).to_bits();
        assert_eq!(got[16 + i], u, "floatBitsToUint(-{})", xs[i]);
        assert_eq!(got[24 + i], u / ds[i], "u / d");
        assert_eq!(got[32 + i] as i32, (u as i32).wrapping_neg(), "-int(u)");
        assert_eq!(got[40 + i], (u ^ 1).wrapping_add(3), "(u ^ 1) + 3");
        let mut t: Vec<i32> = (0..32).map(|k| k * 3).collect();
        t[((ds[i] * 5) & 31) as usize] = 1000;
        assert_eq!(got[48 + i] as i32, t[((ds[i] * 5) & 31) as usize] + t[((ds[i] + 7) & 31) as usize], "t[], d = {}", ds[i]);
    }
}

static INTOPS: &[u8] = include_bytes!("glsl/intops.comp.spv");

/// abs on an int, findLSB, findMSB signed and unsigned (IABS, BREV+FLO.SH,
/// FLO.S32/U32), and bitfieldInsert at a varying offset and count (BMSK.W,
/// the shifted insert under the mask, and the insert itself for a count
/// of 32) - what the game's compute shaders reached on the card
/// (2026-12-25). Expected values worked out here from GLSL's definitions.
#[test]
fn integer_abs_find_bits_and_a_varying_bitfield_insert() {
    let c = compile_with(&words(INTOPS), &one_buffer).unwrap();
    let ops: Vec<u32> = instructions(&c.code).iter().map(|i| (*i & 0x1ff) as u32).collect();
    for (what, op) in [("IABS", 0x013), ("FLO", 0x100), ("BREV", 0x101), ("BMSK", 0x01b)] {
        assert!(ops.contains(&op), "no {what}");
    }
    let lsb = |u: u32| if u == 0 { -1 } else { u.trailing_zeros() as i32 };
    let umsb = |u: u32| if u == 0 { -1 } else { 31 - u.leading_zeros() as i32 };
    let smsb = |a: i32| umsb(if a < 0 { !(a as u32) } else { a as u32 });
    let bfi = |base: u32, ins: u32, off: u32, bits: u32| {
        if bits == 0 { base } else if bits == 32 { ins } else {
            let mask = ((1u32 << bits) - 1) << off;
            (base & !mask) | ((ins << off) & mask)
        }
    };
    let cases: [(i32, u32, u32, u32, u32, u32); 6] = [
        (-12345, 0x00f0_0000, 0xffff_ffff, 0x5, 4, 3),
        (7, 1, 0, 0xdead_beef, 0, 32),
        (0, 0, 0x1234_5678, 0xffff, 8, 0),
        (i32::MIN, 0x8000_0000, 0xaaaa_aaaa, 0x3, 30, 2),
        (-1, 0x0000_0100, 0, 0xffff_ffff, 31, 1),
        (1 << 20, 0xffff_ffff, 0x0f0f_0f0f, 0x1234, 12, 16),
    ];
    for (a, u, base, ins, off, bits) in cases {
        let init = [a as u32, u, base, ins, off, bits, 0, 0, 0, 0, 0];
        let got = run_one(&c.code, 1, &init);
        assert_eq!(got[6] as i32, a.wrapping_abs(), "abs({a})");
        assert_eq!(got[7] as i32, lsb(u), "findLSB({u:#x})");
        assert_eq!(got[8] as i32, smsb(a), "findMSB({a})");
        assert_eq!(got[9] as i32, umsb(u), "findMSB({u:#x}u)");
        assert_eq!(got[10], bfi(base, ins, off, bits), "bitfieldInsert({base:#x}, {ins:#x}, {off}, {bits})");
    }
}
