//! The Vulkan driver's own shaders for a resolve (userland/vulkan/
//! shaders, glslang 16.7.0), compiled as the driver compiles them
//! (userland/vulkan cmd/resolve.rs): the source a multisampled 2D array
//! whose descriptor word is word 0 of constant buffer 1, the offset and
//! layer a block sixteen bytes into the same buffer.
//!
//! The mean of four samples is four TLD.MS on a 2D array - NVK's way of
//! resolving (vk_meta_resolve fetches each sample), with the layer first
//! in the first source as NAK lays an array fetch out, and the sample
//! last in the second. Sample zero is one such fetch and nothing else
//! between it and the outputs.

use shader::{compile_with, Kind};

fn words(bytes: &[u8]) -> Vec<u32> {
    bytes.chunks(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
}

/// The driver's binding for its own shaders.
fn binding(set: u32, binding: u32, kind: Kind) -> Option<(u8, u16)> {
    match (set, binding, kind) {
        (0, 0, Kind::Texture) => Some((1, 0)),
        (0, 1, Kind::Uniform) => Some((1, 16)),
        _ => None,
    }
}

fn bits(i: &[u32], at: u32, n: u32) -> u32 {
    let w = ((i[(at / 32) as usize] as u64) | ((i.get((at / 32 + 1) as usize).copied().unwrap_or(0) as u64) << 32)) >> (at % 32);
    (w & ((1u64 << n) - 1)) as u32
}

fn fetches(code: &[u32]) -> Vec<Vec<u32>> {
    code.chunks(4).filter(|i| (i[0] & 0xfff) == 0x367).map(|i| i.to_vec()).collect()
}

fn check_fetch(i: &[u32]) {
    assert_eq!(bits(i, 59, 1), 1, ".B");
    assert_eq!(bits(i, 61, 3), 5, "a 2D array");
    assert_eq!(bits(i, 72, 4), 0xf, "four components");
    assert_eq!(bits(i, 87, 3), 1, "level zero");
    assert_eq!(bits(i, 78, 1), 1, ".MS");
    assert_eq!(bits(i, 76, 1), 0, "no offsets");
}

#[test]
fn the_mean_is_four_fetches() {
    let c = compile_with(&words(include_bytes!("../../vulkan/shaders/resolve_average.frag.spv")), &binding).unwrap();
    let t = fetches(&c.code);
    assert_eq!(t.len(), 4);
    for i in &t {
        check_fetch(i);
    }
    // Every component of colour target 0, and no other target.
    assert_eq!(c.color_outputs, 0xf);
    // No texture instruction of another kind.
    assert!(!c.code.chunks(4).any(|i| [0x361, 0x364, 0x36d, 0x36a, 0x370, 0xb60, 0xb66, 0xb63, 0xb6c, 0xb69, 0xb6f]
                                  .contains(&(i[0] & 0xfff))));
}

#[test]
fn sample_zero_is_one_fetch() {
    let c = compile_with(&words(include_bytes!("../../vulkan/shaders/resolve_zero.frag.spv")), &binding).unwrap();
    let t = fetches(&c.code);
    assert_eq!(t.len(), 1);
    check_fetch(&t[0]);
    assert_eq!(c.color_outputs, 0xf);
    // Nothing floating between the fetch and the outputs - no multiply,
    // add or conversion after it: an integer format's words arrive as
    // they were fetched. (FMUL 0x020, FADD 0x021, FFMA 0x023, F2I 0x105,
    // I2F 0x106: the opcode's low nine bits, whatever form its sources
    // take.)
    let at = c.code.chunks(4).position(|i| (i[0] & 0xfff) == 0x367).unwrap();
    for i in c.code.chunks(4).skip(at + 1) {
        let op = i[0] & 0x1ff;
        assert!(![0x020, 0x021, 0x023, 0x105, 0x106].contains(&op), "a float operation ({op:#x}) after the fetch");
    }
}

#[test]
fn the_triangle_needs_no_vertex_buffer() {
    let c = compile_with(&words(include_bytes!("../../vulkan/shaders/resolve.vert.spv")), &binding).unwrap();
    assert!(!c.code.is_empty());
    // It reads the vertex index (a[0x2fc]) and no generic attribute:
    // IMAP_GENERIC_VECTOR, header bits 319:192, is empty.
    assert!(c.header[6..10].iter().all(|w| *w == 0), "generic inputs {:x?}", &c.header[6..10]);
}
