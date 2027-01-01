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
