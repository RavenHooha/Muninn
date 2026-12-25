//! LOP3's third source is always a register.
//!
//! Monsters & Memories' channel was taken down twice (the hardware boots
//! of 2026-12-24 and 2026-12-25) by "Graphics SM Warp Exception: Illegal
//! Instruction Encoding" while HDRP drew its first full-screen pass. The
//! one instruction form in that pipeline the card had never run before,
//! and that NAK never makes, was LOP3 with an immediate third source
//! (form 2, 0x412): the bitfield insert's `(a & ~mask) | (b & mask)`
//! with the mask as the constant. NAK's legalizer moves a constant out
//! of LOP3's third slot or into a register, always (sm70_encode.rs,
//! OpLop3::legalize: `copy_alu_src_if_not_reg(src2, ...)`), and every
//! encoding comparison with NAK's encoder still agreed - the encoder
//! would write the form if asked; the legalizer never asks.
//!
//! These compile shaders with bitfield inserts (tests/glsl, glslang
//! 16.7.0), check no LOP3 in them has anything but a register (or RZ)
//! third, and run the compute one on the card model (tests/card), which
//! now refuses LOP3 in form 2 as the card does. Both tests fail on the
//! compiler before the fix.

use shader::{compile_with, Kind};
use std::collections::BTreeMap;

mod card;
use card::{dispatch, le, words, Card};

static BFI: &[u8] = include_bytes!("glsl/bfi.comp.spv");
static FULLSCREEN: &[u8] = include_bytes!("glsl/fullscreen.vert.spv");

const OUT: u64 = 0x10_0000_0000;

fn instructions(code: &[u32]) -> Vec<u128> {
    code.chunks(4).map(|c| c[0] as u128 | (c[1] as u128) << 32 | (c[2] as u128) << 64 | (c[3] as u128) << 96).collect()
}

/// The LOP3s in `code` and the form of each (bits 11:9): 1 is three
/// registers, 4 an immediate second source.
fn lop3_forms(code: &[u32]) -> Vec<u32> {
    instructions(code).iter().filter(|&&i| i & 0x1ff == 0x012).map(|&i| (i >> 9) as u32 & 7).collect()
}

fn storage(set: u32, binding: u32, kind: Kind) -> Option<(u8, u16)> {
    match (set, kind) {
        (0, Kind::Storage) => Some((1, (16 * binding) as u16)),
        (_, Kind::Push) => Some((0, 0)),
        _ => None,
    }
}

fn none(_set: u32, _binding: u32, _kind: Kind) -> Option<(u8, u16)> {
    None
}

fn insert(base: u32, ins: u32, offset: u32, bits: u32) -> u32 {
    let mask = if bits == 32 { u32::MAX } else { ((1u32 << bits) - 1) << offset };
    (base & !mask) | ((ins << offset) & mask)
}

#[test]
fn a_bitfield_insert_runs_with_no_constant_third_source() {
    let c = compile_with(&words(BFI), &storage).unwrap();
    let forms = lop3_forms(&c.code);
    assert!(!forms.is_empty(), "no LOP3 at all: the inserts were not compiled the way this test means");
    assert!(forms.iter().all(|&f| f == 1 || f == 4), "a LOP3 whose third source is not a register: forms {forms:?}");
    let base: Vec<u32> = (0..8u32).map(|i| 0x9e37_79b9u32.wrapping_mul(i + 1) ^ 0x5555_aaaa).collect();
    let ins: Vec<u32> = (0..8u32).map(|i| 0x7f4a_7c15u32.wrapping_mul(i + 3)).collect();
    let mut buffer = base.clone();
    buffer.extend(&ins);
    buffer.extend([0xcdcd_cdcd; 32]);
    let set = le(&[OUT as u32, (OUT >> 32) as u32, 4 * buffer.len() as u32, 0]);
    let mut card = Card {
        cbs: BTreeMap::from([(0, vec![0; 512]), (1, set)]),
        memory: vec![(OUT, le(&buffer))],
    };
    dispatch(&mut card, &c.code, [8, 1, 1], [1, 1, 1], 0);
    for i in 0..8usize {
        let at = |field: u64| OUT + 4 * (8 * field + i as u64);
        let (b, n) = (base[i], ins[i]);
        assert_eq!(card.read(at(2)), insert(b, n, 1, 1), "one bit at 1, thread {i}");
        assert_eq!(card.read(at(3)), insert(b, n, 4, 12), "twelve bits at 4, thread {i}");
        assert_eq!(card.read(at(4)), insert(0, n, 1, 1), "into zero, thread {i}");
        assert_eq!(card.read(at(5)), n, "all 32 bits, thread {i}");
    }
}

#[test]
fn the_full_screen_vertex_shader_has_no_lop3_in_form_2() {
    let c = compile_with(&words(FULLSCREEN), &none).unwrap();
    let forms = lop3_forms(&c.code);
    assert!(!forms.is_empty(), "no LOP3: the insert was not compiled the way this test means");
    assert!(forms.iter().all(|&f| f == 1 || f == 4), "a LOP3 whose third source is not a register: forms {forms:?}");
}

#[test]
fn exchanging_lop3_sources_permutes_the_table() {
    // Every table, against evaluating it on the three sources' patterns
    // (a 0xf0, b 0xcc, c 0xaa) with b and c exchanged.
    for lut in 0..=255u8 {
        let swapped = shader::compile::lop3_swap_bc(lut);
        for i in 0..8u8 {
            let (a, b, c) = (i >> 2 & 1, i >> 1 & 1, i & 1);
            let want = lut >> (a << 2 | c << 1 | b) & 1;
            assert_eq!(swapped >> i & 1, want, "table {lut:#04x}, a {a} b {b} c {c}");
        }
    }
    // The insert's: (a & ~c) | (b & c) becomes (a & ~b) | (c & b).
    assert_eq!(shader::compile::lop3_swap_bc(0xd8), 0xb8);
    assert_eq!(shader::compile::lop3_swap_bc(0xc0), 0xa0);
}
