//! The first shader-compiler gaps Monsters & Memories reached through
//! DXVK on the card (2026-12-24): GLSL.std.450 Sin (13), opcode 204
//! (OpBitReverse) and module-level opcode 331 (OpExecutionModeId).
//! tests/glsl/mathops.comp uses all three, plus the other functions
//! lowered beside them - cos, tan, exp, log, radians and degrees - and
//! was built with glslang 16.7.0 (`-V --target-env vulkan1.3`).
//!
//! The instructions are read back from their bits as the encoder lays
//! them out (NAK's sm70 positions), so a wrong field fails here.

use shader::{compile_with, Kind};

static MATHOPS: &[u8] = include_bytes!("glsl/mathops.comp.spv");

fn words(b: &[u8]) -> Vec<u32> {
    b.chunks(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
}

fn binding(set: u32, binding: u32, kind: Kind) -> Option<(u8, u16)> {
    match kind {
        Kind::Storage => Some(((1 + set) as u8, (64 + 16 * binding) as u16)),
        Kind::Push => Some((0, 0)),
        _ => None,
    }
}

/// Each instruction as a 128-bit value.
fn instructions(code: &[u32]) -> Vec<u128> {
    code.chunks(4)
        .filter(|c| c.len() == 4)
        .map(|c| (c[0] as u128) | ((c[1] as u128) << 32) | ((c[2] as u128) << 64) | ((c[3] as u128) << 96))
        .collect()
}

/// An ALU instruction's opcode: bits 8:0. Bits 11:9 are the operand
/// form (register, immediate, constant), so MUFU reads 0x308 in full.
fn opcode(i: u128) -> u32 {
    (i & 0x1ff) as u32
}

#[test]
fn it_compiles_and_reads_its_workgroup_size_by_id() {
    let c = compile_with(&words(MATHOPS), &binding).expect("mathops.comp");
    assert!(!c.code.is_empty());
    // local_size_x_id = 0 with no specialization: the constant's
    // default, 1 - through OpExecutionModeId LocalSizeId.
    assert_eq!(c.compute.as_ref().expect("a compute shader").local_size, [1, 1, 1]);
}

/// MUFU (0x108) with its function at 79:74: Sin 1 and Cos 0 for sin, cos
/// and tan; Exp2 2 for exp; Log2 3 for log; Rcp 4 for tan's division.
#[test]
fn sin_cos_tan_exp_log_reach_mufu() {
    let c = compile_with(&words(MATHOPS), &binding).unwrap();
    let mufu: Vec<u32> = instructions(&c.code).into_iter()
        .filter(|&i| opcode(i) == 0x108)
        .map(|i| ((i >> 74) & 0x3f) as u32)
        .collect();
    for (what, f) in [("sin", 1), ("cos", 0), ("exp2", 2), ("log2", 3), ("rcp", 4)] {
        assert!(mufu.contains(&f), "no MUFU.{what}: {mufu:?}");
    }
    // sin, cos, and tan of the same angle - sin over cos - which reads
    // the sin and cos already made (value numbering): one of each.
    assert_eq!(mufu.iter().filter(|&&f| f == 1).count(), 1, "MUFU.SIN count: {mufu:?}");
    assert_eq!(mufu.iter().filter(|&&f| f == 0).count(), 1, "MUFU.COS count: {mufu:?}");
}

/// Since Volta MUFU.SIN and MUFU.COS take turns, not radians: the angle
/// is multiplied by 1/(2 pi) first. That constant is in the code.
#[test]
fn the_angle_is_taken_in_turns() {
    let c = compile_with(&words(MATHOPS), &binding).unwrap();
    let turn = (0.5 * core::f32::consts::FRAC_1_PI).to_bits();
    let has = instructions(&c.code).into_iter().any(|i| ((i >> 32) & 0xffff_ffff) as u32 == turn);
    assert!(has, "no multiply by 1/(2 pi) ({turn:#x})");
}

/// bitfieldReverse: BREV, 0x101, NAK's OpBRev.
#[test]
fn bitfield_reverse_is_brev() {
    let c = compile_with(&words(MATHOPS), &binding).unwrap();
    let n = instructions(&c.code).into_iter().filter(|&i| opcode(i) == 0x101).count();
    assert_eq!(n, 1, "BREV count");
}
