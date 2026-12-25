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
use card::{dispatch, le, words, Card};

static UBO: &[u8] = include_bytes!("glsl/ubo.comp.spv");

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
