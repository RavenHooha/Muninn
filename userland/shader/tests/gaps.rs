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
