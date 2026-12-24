//! The texture instructions VKTEX's shaders compile to (userland/vktex/
//! shaders, built with glslang 16.7.0): each sample, fetch, gather,
//! gradient sample, level query and size query, decoded back out of the
//! machine words - the opcode and handle form, the shape, the level
//! mode, the depth comparison and offset bits, and how many registers
//! each source vector reads - against the layout NAK gives the same
//! operation (nak_nir_lower_tex.c: src0 [array index] coordinates; src1
//! [handle] [level or bias] [offsets] [depth reference]; TXD src0
//! [handle] coordinates [array index], src1 the gradients).
//!
//! VKTEX runs the same shaders on the card and checks what they read.

use shader::{compile_with, Kind};

fn words(bytes: &[u8]) -> Vec<u32> {
    bytes.chunks(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
}

/// The pipeline layout VKTEX uses: set 0, a sampled image at binding 0,
/// a sampler at 1, a combined image-sampler at 2 - each a word of the
/// set's constant buffer (slot 1) at 4 * binding.
fn binding(set: u32, binding: u32, kind: Kind) -> Option<(u8, u16)> {
    match kind {
        Kind::Texture => Some(((1 + set) as u8, (4 * binding) as u16)),
        Kind::Push => Some((0, 0)),
        _ => None,
    }
}

/// One texture instruction's fields, decoded at the positions NAK's
/// sm70_encode.rs writes them.
#[derive(Debug, PartialEq)]
struct Tex {
    opcode: u32,
    dim: u32,
    mask: u32,
    lod_mode: u32,
    dc: bool,
    aoffi: bool,
    scalar: bool,
    /// The registers each source vector starts at (RZ is 255).
    src0: u32,
    src1: u32,
}

fn bits(i: &[u32], at: u32, n: u32) -> u32 {
    let w = ((i[(at / 32) as usize] as u64) | ((i.get((at / 32 + 1) as usize).copied().unwrap_or(0) as u64) << 32)) >> (at % 32);
    (w & ((1u64 << n) - 1)) as u32
}

const TEXTURE_OPS: [u32; 11] = [0x361, 0x367, 0x364, 0x36d, 0x36a, 0x370, 0xb60, 0xb66, 0xb63, 0xb6c, 0xb69];

fn texture_instructions(code: &[u32]) -> Vec<(Tex, Vec<u32>)> {
    code.chunks(4).filter(|i| TEXTURE_OPS.contains(&(i[0] & 0xfff))).map(|i| {
        (Tex {
            opcode: i[0] & 0xfff,
            dim: bits(i, 61, 3),
            mask: bits(i, 72, 4),
            lod_mode: bits(i, 87, 3),
            dc: bits(i, 78, 1) == 1,
            aoffi: bits(i, 76, 1) == 1,
            scalar: bits(i, 60, 1) == 1,
            src0: bits(i, 24, 8),
            src1: bits(i, 32, 8),
        }, i.to_vec())
    }).collect()
}

/// How many registers from `base` the compiler moved a source vector
/// into before the instruction at `at`: from the last move into `base`,
/// the run of moves into base, base + 1, ... (the compiler builds each
/// vector that way, in order).
fn vector_len(code: &[u32], at: usize, base: u32) -> u32 {
    let is_mov_to = |k: usize, r: u32| {
        let i = &code[4 * k..4 * k + 4];
        (i[0] & 0x1ff) == 0x002 && bits(i, 16, 8) == r
    };
    let Some(start) = (0..at).rev().find(|k| is_mov_to(*k, base)) else { return 0 };
    let mut n = 0;
    for k in start..at {
        if is_mov_to(k, base + n) {
            n += 1;
        }
    }
    // The other vector may sit right after this one: a run is never
    // longer than the instruction's other source leaves room for.
    let i = &code[4 * at..4 * at + 4];
    let (s0, s1) = (bits(i, 24, 8), bits(i, 32, 8));
    let other = if base == s0 { s1 } else { s0 };
    if other > base && other != 255 { n.min(other - base) } else { n.min(4) }
}

fn compile(name: &str, spirv: &[u8]) -> (Vec<u32>, Vec<(Tex, Vec<u32>)>) {
    let c = compile_with(&words(spirv), &binding).unwrap_or_else(|e| panic!("{name}: {e}"));
    let t = texture_instructions(&c.code);
    assert!(!t.is_empty(), "{name}: no texture instruction");
    (c.code, t)
}

fn position(code: &[u32], i: &[u32]) -> usize {
    code.chunks(4).position(|c| c == i).unwrap()
}

macro_rules! shader {
    ($name:literal) => {
        ($name, &include_bytes!(concat!("../../vktex/shaders/", $name, ".spv"))[..])
    };
}

/// TEX.B with an explicit level: src0 the coordinates (two, or with the
/// array layer first three, or four for a cube array), src1 the handle
/// and the level - LOD mode 3. Dims: 2D 1, 2D array 5, cube 3, cube array
/// 7, 3D 2.
#[test]
fn explicit_level_samples_of_every_shape() {
    for ((name, spv), dim, coords) in [(shader!("lod2d.frag"), 1, 2), (shader!("array.frag"), 5, 3),
                                       (shader!("cube.frag"), 3, 3), (shader!("cubearr.frag"), 7, 4),
                                       (shader!("tex3d.frag"), 2, 3)] {
        let (code, t) = compile(name, spv);
        assert_eq!(t.len(), 1, "{name}");
        let (tex, i) = &t[0];
        assert_eq!((tex.opcode, tex.dim, tex.mask, tex.lod_mode, tex.dc, tex.scalar), (0x361, dim, 0xf, 3, false, false),
                   "{name}: {tex:?}");
        let at = position(&code, i);
        assert_eq!(vector_len(&code, at, tex.src0), coords, "{name}: coordinates");
        assert_eq!(vector_len(&code, at, tex.src1), 2, "{name}: handle and level");
        // A vector starts on a multiple of its size rounded up to a power of two.
        assert_eq!(tex.src0 % coords.next_power_of_two(), 0, "{name}");
    }
}

/// A combined image-sampler's sample reads its handle from the constant
/// buffer itself: 0xb60, cb 1 at byte 8 (binding 2), the level the only
/// thing in src1 - so not the scalar form.
#[test]
fn a_combined_sampler_names_its_constant_buffer_word() {
    let (name, spv) = shader!("combined.frag");
    let (code, t) = compile(name, spv);
    let (tex, i) = &t[0];
    assert_eq!((tex.opcode, tex.lod_mode, tex.scalar), (0xb60, 3, false), "{tex:?}");
    assert_eq!((bits(i, 40, 14), bits(i, 54, 5)), (8 / 4, 1));
    assert_eq!(vector_len(&code, position(&code, i), tex.src1), 1);
}

/// A comparison at level zero (SampleCmpLevelZero): LOD mode 1 (no level
/// source), the depth comparison bit, one component; src1 the handle and
/// the reference.
#[test]
fn a_shadow_sample_compares_at_level_zero() {
    let (name, spv) = shader!("shadow.frag");
    let (code, t) = compile(name, spv);
    let (tex, i) = &t[0];
    assert_eq!((tex.opcode, tex.dim, tex.lod_mode, tex.dc, tex.mask), (0x361, 1, 1, true, 0x1), "{tex:?}");
    let at = position(&code, i);
    assert_eq!(vector_len(&code, at, tex.src0), 2);
    assert_eq!(vector_len(&code, at, tex.src1), 2, "handle and reference");
    // One result: no second destination pair.
    assert_eq!(bits(i, 64, 8), 255);
}

/// texelFetch from an array at a level: TLD.B, array dim, LOD mode 3,
/// src0 [layer, x, y], src1 [handle, level].
#[test]
fn a_fetch_from_an_array_at_a_level() {
    let (name, spv) = shader!("fetch.frag");
    let (code, t) = compile(name, spv);
    let (tex, i) = &t[0];
    assert_eq!((tex.opcode, tex.dim, tex.lod_mode), (0x367, 5, 3), "{tex:?}");
    let at = position(&code, i);
    assert_eq!(vector_len(&code, at, tex.src0), 3);
    assert_eq!(vector_len(&code, at, tex.src1), 2);
}

/// textureSize and textureQueryLevels: two TXQ.B dimension queries
/// (0x370, query 0 at 63:62), each reading [handle, level].
#[test]
fn size_and_level_queries_are_txq() {
    let (name, spv) = shader!("size.frag");
    let (code, t) = compile(name, spv);
    assert_eq!(t.len(), 2, "{t:?}");
    for (tex, i) in &t {
        assert_eq!((tex.opcode, bits(i, 59, 1), bits(i, 62, 2)), (0x370, 1, 0));
        assert_eq!(vector_len(&code, position(&code, i), tex.src0), 2);
    }
}

/// textureGather of red: TLD4.B, component 0 at 88:87, four results.
#[test]
fn a_gather_is_tld4() {
    let (name, spv) = shader!("gather.frag");
    let (code, t) = compile(name, spv);
    let (tex, i) = &t[0];
    assert_eq!((tex.opcode, tex.dim, tex.mask, bits(i, 87, 2)), (0x364, 1, 0xf, 0), "{tex:?}");
    assert_eq!(vector_len(&code, position(&code, i), tex.src1), 1, "the handle");
}

/// textureGrad: TXD.B, src0 [handle, x, y], src1 [dx.x, dy.x, dx.y,
/// dy.y].
#[test]
fn gradients_are_txd() {
    let (name, spv) = shader!("grad.frag");
    let (code, t) = compile(name, spv);
    let (tex, i) = &t[0];
    assert_eq!((tex.opcode, tex.dim), (0x36d, 1), "{tex:?}");
    let at = position(&code, i);
    assert_eq!(vector_len(&code, at, tex.src0), 3);
    assert_eq!(vector_len(&code, at, tex.src1), 4);
}

/// textureLodOffset(.., ivec2(1, 0)): AOFFI, LOD mode 1, src1 [handle,
/// offsets] with the offsets packed four bits a component: 0x001.
#[test]
fn a_constant_offset_is_packed() {
    let (name, spv) = shader!("offset.frag");
    let (code, t) = compile(name, spv);
    let (tex, i) = &t[0];
    assert_eq!((tex.opcode, tex.aoffi, tex.lod_mode), (0x361, true, 1), "{tex:?}");
    let at = position(&code, i);
    assert_eq!(vector_len(&code, at, tex.src1), 2);
    // The offsets' move: MOV R(src1 + 1), 0x1.
    let moved = (0..at).rev().find(|k| {
        let c = &code[4 * k..4 * k + 4];
        c[0] & 0x1ff == 0x002 && bits(c, 16, 8) == tex.src1 + 1
    }).unwrap();
    assert_eq!(code[4 * moved + 1], 1);
}

/// An implicit-LOD sample with a bias: LOD mode 2, src1 [handle, bias].
#[test]
fn a_bias_is_lod_mode_two() {
    let (name, spv) = shader!("bias.frag");
    let (code, t) = compile(name, spv);
    let (tex, i) = &t[0];
    assert_eq!((tex.opcode, tex.lod_mode), (0x361, 2), "{tex:?}");
    assert_eq!(vector_len(&code, position(&code, i), tex.src1), 2);
}

/// textureQueryLod: TMML.B (0x36a), two components, no fault predicate
/// or eviction field.
#[test]
fn a_level_query_is_tmml() {
    let (name, spv) = shader!("querylod.frag");
    let (_, t) = compile(name, spv);
    let (tex, i) = &t[0];
    assert_eq!((tex.opcode, tex.mask, tex.dim), (0x36a, 0x3, 1), "{tex:?}");
    assert_eq!((bits(i, 81, 3), bits(i, 84, 3)), (0, 0));
}

/// A cube direction is divided by its largest magnitude before the
/// sample (NAK: nir_normalize_cubemap_coords): two FMNMX for the
/// largest of |x|, |y|, |z| (|v| is FMNMX of v and -v, three more), a
/// reciprocal (MUFU.RCP, 0x308 with function 4 at 77:74), and a multiply
/// for each component, all before the TEX.
#[test]
fn a_cube_direction_is_normalized() {
    for (name, spv) in [shader!("cube.frag"), shader!("cubearr.frag")] {
        let (code, t) = compile(name, spv);
        let at = position(&code, &t[0].1);
        let ops: Vec<&[u32]> = code[..4 * at].chunks(4).collect();
        let rcp = ops.iter().filter(|i| i[0] & 0xfff == 0x308 && bits(i, 74, 4) == 4).count();
        let fmnmx = ops.iter().filter(|i| i[0] & 0x1ff == 0x009).count();
        assert_eq!(rcp, 1, "{name}: one reciprocal");
        assert!(fmnmx >= 5, "{name}: {fmnmx} FMNMX");
    }
}
