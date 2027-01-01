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

mod card;
use card::{dispatch, le, Card};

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

const SRC: u64 = 0x10_0000_0000;
const DST: u64 = 0x10_0000_1000;
const SENTINEL: u32 = 0xdead_beef;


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

/// What waits for other threads carries the yield hint (bit 109), as
/// NAK's needs_yield gives it: every BAR (0xb1d) and BSYNC (0x941). A
/// BAR.SYNC without it let one warp of a group through while the other
/// was still on its way: VKCOMPUTE steps 7 and 8 on the card, 2026-12-25,
/// half the threads reading the zero from before a late thread's store.
#[test]
fn barriers_and_reconvergence_yield() {
    static LATE: &[u8] = include_bytes!("../../vkcompute/shaders/steps/7late0.comp.spv");
    for (name, spirv) in [("reduce", REDUCE), ("late writer", LATE)] {
        let c = compile_with(&words(spirv), &bind).unwrap();
        let mut seen = [0usize; 2];
        for (k, w) in c.code.chunks(4).enumerate() {
            let opcode = w[0] & 0xfff;
            let yld = (w[3] >> (109 - 96)) & 1 == 1;
            for (i, op) in [0xb1d, 0x941].into_iter().enumerate() {
                if opcode == op {
                    seen[i] += 1;
                    assert!(yld, "{name}: instruction {k} ({op:#x}) without the yield hint");
                }
            }
        }
        assert!(seen[0] > 0 && seen[1] > 0, "{name}: no BAR or no BSYNC to look at ({seen:?})");
    }
}

/// VKCOMPUTE step 12's experiment: the reserved specialization constant
/// sets bit 80 on every BAR and changes nothing else; no shader declares
/// the constant, so naming it is not an error.
#[test]
fn bar_bit80_is_asked_for_and_nothing_else_moves() {
    static LATE: &[u8] = include_bytes!("../../vkcompute/shaders/steps/7late0.comp.spv");
    let w = words(LATE);
    let plain = shader::compile_specialized(&w, &bind, &[]).unwrap();
    let asked = shader::compile_options(&w, &bind, &[(shader::BAR_BIT80_SPEC_ID, 1)],
                                        shader::Options { bar_bit80: true, ..Default::default() }).unwrap();
    let unasked = shader::compile_specialized(&w, &bind, &[(shader::BAR_BIT80_SPEC_ID, 1)]).unwrap();
    assert_eq!(plain.code, unasked.code, "the constant alone changes nothing in the compiler");
    let mut bars = 0;
    for (p, a) in plain.code.chunks(4).zip(asked.code.chunks(4)) {
        if p[0] & 0xfff == 0xb1d {
            bars += 1;
            assert_eq!(p[2] >> 16 & 1, 0);
            assert_eq!(a[2], p[2] | 1 << 16);
            assert_eq!((a[0], a[1], a[3]), (p[0], p[1], p[3]));
        } else {
            assert_eq!(p, a);
        }
    }
    assert!(bars > 0);
}

/// Steps 7, 10 and 11's shaders give every thread the late thread's sum
/// in the card model, as they must on the card.
#[test]
fn late_writer_steps_in_the_model() {
    static STEPS: [(&str, &[u8]); 3] = [
        ("7", include_bytes!("../../vkcompute/shaders/steps/7late0.comp.spv")),
        ("10", include_bytes!("../../vkcompute/shaders/steps/10late0readback.comp.spv")),
        ("11", include_bytes!("../../vkcompute/shaders/steps/11late0cta.comp.spv")),
    ];
    for (name, spirv) in STEPS {
        let c = compile_with(&words(spirv), &bind).unwrap();
        let info = c.compute.as_ref().unwrap();
        let src: Vec<u32> = (1..=256).collect();
        let mut desc = vec![0u32; 16];
        desc[0] = 0x1000; desc[2] = 1024; desc[4] = 0x2000; desc[6] = 1024;
        let mut card = Card { cbs: BTreeMap::from([(1, le(&desc)), (0, le(&vec![0u32; 132]))]),
                              memory: vec![(0x1000, vec![0u8; 1024]), (0x2000, le(&src))] };
        dispatch(&mut card, &c.code, info.local_size, [1, 1, 1], info.shared_bytes);
        for t in 0..64 {
            assert_eq!(card.read(0x1000 + 4 * t), 16 * 32896, "step {name}, thread {t}");
        }
    }
}

/// Steps 13-16 give every thread the late thread's sum in the card model.
#[test]
fn more_late_writer_steps_in_the_model() {
    static STEPS: [(&str, &[u8], u32); 4] = [
        ("13", include_bytes!("../../vkcompute/shaders/steps/13late0alu.comp.spv"), 64),
        ("14", include_bytes!("../../vkcompute/shaders/steps/14late0twice.comp.spv"), 64),
        ("15", include_bytes!("../../vkcompute/shaders/steps/15late0warp.comp.spv"), 64),
        ("16", include_bytes!("../../vkcompute/shaders/steps/16late0x128.comp.spv"), 128),
    ];
    for (name, spirv, threads) in STEPS {
        let c = compile_with(&words(spirv), &bind).unwrap();
        let info = c.compute.as_ref().unwrap();
        let src: Vec<u32> = (1..=256).collect();
        let mut desc = vec![0u32; 16];
        desc[0] = 0x1000; desc[2] = 1024; desc[4] = 0x2000; desc[6] = 1024;
        let mut card = Card { cbs: BTreeMap::from([(1, le(&desc)), (0, le(&vec![0u32; 132]))]),
                              memory: vec![(0x1000, vec![0u8; 1024]), (0x2000, le(&src))] };
        dispatch(&mut card, &c.code, info.local_size, [1, 1, 1], info.shared_bytes);
        for t in 0..threads as u64 {
            assert_eq!(card.read(0x1000 + 4 * t), 16 * 32896, "step {name}, thread {t}");
        }
    }
}

/// Steps 17-19 give every thread the late thread's sum in the card model;
/// step 20's option turns STS/LDS into the non-uniform forms and nothing
/// else.
#[test]
fn register_address_and_atomic_steps_in_the_model() {
    static STEPS: [(&str, &[u8]); 3] = [
        ("17", include_bytes!("../../vkcompute/shaders/steps/17late0regaddr.comp.spv")),
        ("18", include_bytes!("../../vkcompute/shaders/steps/18late0xchg.comp.spv")),
        ("19", include_bytes!("../../vkcompute/shaders/steps/19late0atomread.comp.spv")),
    ];
    for (name, spirv) in STEPS {
        let c = compile_with(&words(spirv), &bind).unwrap();
        let info = c.compute.as_ref().unwrap();
        let src: Vec<u32> = (1..=256).collect();
        let mut desc = vec![0u32; 16];
        desc[0] = 0x1000; desc[2] = 1024; desc[4] = 0x2000; desc[6] = 1024;
        let mut card = Card { cbs: BTreeMap::from([(1, le(&desc)), (0, le(&vec![0u32; 132]))]),
                              memory: vec![(0x1000, vec![0u8; 1024]), (0x2000, le(&src))] };
        dispatch(&mut card, &c.code, info.local_size, [1, 1, 1], info.shared_bytes);
        for t in 0..64 {
            assert_eq!(card.read(0x1000 + 4 * t), 16 * 32896, "step {name}, thread {t}");
        }
    }
    static LATE: &[u8] = include_bytes!("../../vkcompute/shaders/steps/7late0.comp.spv");
    let w = words(LATE);
    let plain = shader::compile_specialized(&w, &bind, &[]).unwrap();
    let nv = shader::compile_options(&w, &bind, &[], shader::Options { shared_plain: true, ..Default::default() }).unwrap();
    let mut changed = 0;
    for (p, n) in plain.code.chunks(4).zip(nv.code.chunks(4)) {
        match p[0] & 0xfff {
            0x988 => { changed += 1; assert_eq!(n[0] & 0xfff, 0x388); assert_eq!(n[2] & (0x3f | 1 << 27), 0); }
            0x984 => { changed += 1; assert_eq!(n[1] & 0x3f, 0); assert_eq!(n[2] & 1 << 27, 0); }
            _ => assert_eq!(p, n),
        }
    }
    assert_eq!(changed, 2, "step 7 has one STS and one LDS");
}

/// Steps 22 and 23 give every thread the late thread's sum in the card
/// model; step 23's barrier has no MEMBAR after it.
#[test]
fn gap_and_bare_barrier_steps_in_the_model() {
    static STEPS: [(&str, &[u8]); 2] = [
        ("22", include_bytes!("../../vkcompute/shaders/steps/22late0gap.comp.spv")),
        ("23", include_bytes!("../../vkcompute/shaders/steps/23late0nomembar.comp.spv")),
    ];
    for (name, spirv) in STEPS {
        let c = compile_with(&words(spirv), &bind).unwrap();
        let info = c.compute.as_ref().unwrap();
        let src: Vec<u32> = (1..=256).collect();
        let mut desc = vec![0u32; 16];
        desc[0] = 0x1000; desc[2] = 1024; desc[4] = 0x2000; desc[6] = 1024;
        let mut card = Card { cbs: BTreeMap::from([(1, le(&desc)), (0, le(&vec![0u32; 132]))]),
                              memory: vec![(0x1000, vec![0u8; 1024]), (0x2000, le(&src))] };
        dispatch(&mut card, &c.code, info.local_size, [1, 1, 1], info.shared_bytes);
        for t in 0..64 {
            assert_eq!(card.read(0x1000 + 4 * t), 16 * 32896, "step {name}, thread {t}");
        }
        if name == "23" {
            let ops: Vec<u32> = c.code.chunks(4).map(|w| w[0] & 0xfff).collect();
            let bar = ops.iter().position(|&o| o == 0xb1d).expect("a BAR");
            assert_ne!(ops[bar + 1], 0x992, "step 23: a MEMBAR right after the BAR");
        }
    }
}

/// BAR and MEMBAR take six cycles of their own (NAK's exec_latency on
/// SM80) and are followed by a NOP of two, as NVIDIA's compiler does:
/// the stall count in bits 108:105 of each, and the NOP after. An LDS the
/// cycle after a BAR.SYNC read shared memory before the barrier held, on
/// the card (VKCOMPUTE steps 7, 20 and 23).
#[test]
fn barriers_and_fences_take_their_cycles() {
    static LATE: &[u8] = include_bytes!("../../vkcompute/shaders/steps/7late0.comp.spv");
    static BARE: &[u8] = include_bytes!("../../vkcompute/shaders/steps/23late0nomembar.comp.spv");
    let stall = |w: &[u32]| (w[3] >> (105 - 96)) & 0xf;
    for (name, spirv) in [("reduce", REDUCE), ("late writer", LATE), ("bare barrier", BARE)] {
        let c = compile_with(&words(spirv), &bind).unwrap();
        let ins: Vec<&[u32]> = c.code.chunks(4).collect();
        let mut seen = 0;
        for (k, w) in ins.iter().enumerate() {
            let op = w[0] & 0xfff;
            if op == 0xb1d || op == 0x992 {
                seen += 1;
                assert!(stall(w) >= 6, "{name}: instruction {k} ({op:#x}) stalls {}", stall(w));
                let next = ins[k + 1];
                assert_eq!(next[0] & 0xfff, 0x918, "{name}: instruction {k} ({op:#x}) not followed by a NOP");
                assert!(stall(next) >= 2, "{name}: the NOP after instruction {k} stalls {}", stall(next));
            }
        }
        assert!(seen > 0, "{name}: no BAR or MEMBAR");
    }
}

static RELIEF: &[u8] = include_bytes!("../../vkcompute/shaders/steps/24relief.comp.spv");

/// VKCOMPUTE step 24's layout as the driver binds it: the destination a
/// storage buffer, three uniform buffers in the compute stage's three
/// constant buffer slots, and the fourth - the records - read by
/// address, its descriptor in the set's constant buffer like a storage
/// buffer's.
fn bind_relief(set: u32, binding: u32, kind: Kind) -> Option<(u8, u16)> {
    match (kind, binding) {
        (Kind::Push, _) => Some((0, 0)),
        (Kind::Storage, 0) | (Kind::UniformMemory, 4) => Some(((1 + set) as u8, (16 * binding) as u16)),
        (Kind::Uniform, 1..=3) => Some(((4 + binding) as u8, 0)),
        _ => None,
    }
}

/// Word `i` of step 24's records, and what thread `t` must store: the
/// shader's arithmetic (userland/vkcompute/shaders/steps/24relief.comp),
/// worked out here as VKCOMPUTE works it out.
fn relief_word(i: u32) -> u32 {
    i.wrapping_mul(2654435761).wrapping_add(12345) ^ (i << 7)
}

fn relief_answer(t: u32, a: u32, b: u32, c: u32) -> u32 {
    let (x, y, z, w) = (0, 1, 2, 3);
    let mut acc = c;
    for turn in 0..2 {
        let r = (t.wrapping_mul(a).wrapping_add(b).wrapping_add(turn * 3)) & 7;
        let v = |k: u32, comp: u32| relief_word(4 * (20 * r + k) + comp);
        if t & 1 != 0 {
            acc = acc.wrapping_add(v(0, x).wrapping_mul(3).wrapping_add(v(1, y)));
        } else {
            acc ^= v(2, z).wrapping_add(v(3, w));
        }
        for _ in 0..(t & 3) + 1 {
            acc = acc.wrapping_mul(31).wrapping_add(v(4, x));
            acc = acc.wrapping_add(if acc & 1 != 0 { v(5, y) } else { v(6, z) });
            acc ^= v(7, w);
        }
        acc = acc.wrapping_add(v(8, x)).wrapping_add(v(9, y).wrapping_mul(7)).wrapping_add(v(10, z)).wrapping_add(v(11, w));
        for _ in 0..((t >> 2) & 3) + 1 {
            if acc & 2 != 0 {
                acc = acc.wrapping_mul(5).wrapping_add(v(12, x));
            } else {
                acc ^= v(13, y);
            }
            acc = acc.wrapping_add(v(14, z) ^ v(15, w));
        }
        acc = acc.wrapping_add(v(16, x)).wrapping_add(v(17, y)).wrapping_add(v(18, z)).wrapping_add(v(19, w));
        for k in 0..20 {
            // Each vector's other three words, xored: all but the one
            // read above, which is x, y, z, w by turns.
            let rest = (0..4).filter(|c| *c != k % 4).fold(0, |m, c| m ^ v(k, c));
            acc = acc.wrapping_add(rest);
        }
    }
    acc
}

/// VKCOMPUTE step 24 (and 25, the same shader held): in a loop, a
/// record of 80 words loaded whole from a uniform buffer read by
/// address, at a run-time offset, and read on both sides of a branch,
/// in two inner loops and after each. Relief makes the loads again where they are read - fewer
/// registers, the same answers - and the card's model runs both.
#[test]
fn relief_makes_uniform_loads_again_and_the_answers_stay() {
    let w = words(RELIEF);
    let relieved = shader::compile_options(&w, &bind_relief, &[], shader::Options::default()).unwrap();
    let held = shader::compile_options(&w, &bind_relief, &[], shader::Options { hold: true, ..Default::default() }).unwrap();
    dump("relief", &relieved.code);
    dump("relief_held", &held.code);
    // What the pass is for, and what it costs.
    assert!(relieved.registers + 24 <= held.registers, "{} registers with relief, {} held", relieved.registers, held.registers);
    let loads = |c: &shader::Compiled| c.code.chunks(4).filter(|i| i[0] & 0xfff == 0x981).count();
    assert_eq!(loads(&held), 20);
    assert!(loads(&relieved) > 24, "{} loads with relief", loads(&relieved));
    let (a, b, c) = (5, 3, 1000);
    const RECS: u64 = 0x10_0000_2000;
    let recs: Vec<u32> = (0..640).map(relief_word).collect();
    for compiled in [&relieved, &held] {
        let info = compiled.compute.unwrap();
        // Set 0: the destination's descriptor at 0, the records' at 64.
        let mut set = vec![0u32; 20];
        set[..4].copy_from_slice(&[DST as u32, (DST >> 32) as u32, 1024, 0]);
        set[16..].copy_from_slice(&[RECS as u32, (RECS >> 32) as u32, 2560, 0]);
        let mut card = Card {
            cbs: BTreeMap::from([(0, vec![0; 512]), (1, le(&set)), (5, le(&[a, 0, 0, 0])), (6, le(&[b, 0, 0, 0])),
                                 (7, le(&[c, 0, 0, 0]))]),
            memory: vec![(DST, le(&vec![SENTINEL; 256])), (RECS, le(&recs))],
        };
        dispatch(&mut card, &compiled.code, info.local_size, [1, 1, 1], info.shared_bytes);
        for t in 0..64 {
            assert_eq!(card.read(DST + 4 * t as u64), relief_answer(t, a, b, c), "thread {t}, {} registers", compiled.registers);
        }
        assert_eq!(card.read(DST + 4 * 64), SENTINEL);
    }
    // Threads through the two lists of operations agree as well, and
    // run everything relief made.
    let agreed = shader::relief_agrees(&w, &bind_relief, &[], shader::Options::default(), 64, 2000).unwrap();
    assert!(agreed.again > 24 && agreed.again_run == agreed.again, "{agreed:?}");
}

/// The register count a program declares can be asked up
/// (`Options::registers`, VKCOMPUTE's sweep) and never down: the code is
/// the same, and a count below what it needs is what it needs.
#[test]
fn a_register_count_can_be_declared_higher_and_not_lower() {
    let w = words(REDUCE);
    let plain = compile_with(&w, &bind).unwrap();
    for asked in [0u8, 1, 24, 64, 128, 250, 255] {
        let c = shader::compile_options(&w, &bind, &[], shader::Options { registers: asked, ..Default::default() }).unwrap();
        assert_eq!(c.code, plain.code);
        assert_eq!(c.registers, plain.registers.max(asked as u32), "asked for {asked}");
    }
}

static WALK: &[u8] = include_bytes!("../../vkcompute/shaders/steps/26walk.comp.spv");
static SPIN: &[u8] = include_bytes!("../../vkcompute/shaders/steps/27spin.comp.spv");

/// What a thread of VKCOMPUTE's steps 26 and 27 stores: the walk's sum
/// over `steps` loads of a source of `mask + 1` words (`word`), or with
/// no source the spin's, which works each word out from its place.
fn walked(id: u32, mask: u32, steps: u32, word: Option<&dyn Fn(u32) -> u32>) -> u32 {
    let mut at = id.wrapping_mul(2654435761).wrapping_add(12345);
    let mut acc = 0u32;
    for i in 0..steps {
        let w = at & mask;
        let v = match word {
            Some(f) => f(w),
            None => w.wrapping_mul(747796405) ^ (w >> 9),
        };
        acc = acc.wrapping_add(v ^ i);
        at = at.wrapping_mul(1664525).wrapping_add(v).wrapping_add(1013904223);
    }
    acc
}

/// VKCOMPUTE's register sweep (steps 26 and 27): the walk through a
/// buffer and the spin that waits for nothing give every thread the sum
/// worked out here - with the register count as the code needs, and
/// declared at 250, where the code is the same.
#[test]
fn the_walk_and_the_spin_vkcompute_times() {
    let source = |w: u32| w.wrapping_mul(0x9e37_79b9) ^ 0x5a5a_0000;
    let (mask, steps, groups) = (255u32, 24u32, 3u32);
    for (spirv, word) in [(WALK, Some(&source as &dyn Fn(u32) -> u32)), (SPIN, None)] {
        for asked in [0u8, 250] {
            let c = shader::compile_options(&words(spirv), &bind, &[], shader::Options { registers: asked, ..Default::default() }).unwrap();
            assert_eq!(c.registers, if asked == 0 { 24 } else { 250 });
            let info = c.compute.unwrap();
            assert_eq!((info.local_size, info.shared_bytes, info.barriers), ([64, 1, 1], 0, false));
            let mut push = vec![0u32; 128];
            push[0] = mask;
            push[1] = steps;
            push[64] = groups;
            push[65] = 1;
            push[66] = 1;
            // Binding 0 the destination, binding 1 the source.
            let set = le(&[DST as u32, (DST >> 32) as u32, 1024, 0, SRC as u32, (SRC >> 32) as u32, 1024, 0]);
            let src: Vec<u32> = (0..256).map(source).collect();
            let mut card = Card {
                cbs: BTreeMap::from([(0, le(&push)), (1, set)]),
                memory: vec![(SRC, le(&src)), (DST, le(&vec![SENTINEL; 256]))],
            };
            dispatch(&mut card, &c.code, info.local_size, [groups, 1, 1], 0);
            for id in 0..64 * groups {
                assert_eq!(card.read(DST + 4 * id as u64), walked(id, mask, steps, word), "thread {id}");
            }
            assert_eq!(card.read(DST + 4 * 64 * groups as u64), SENTINEL);
        }
    }
}
