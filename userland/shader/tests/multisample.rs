//! Multisampled images: the fetch of one sample and the two queries, as
//! VKMSAA's shaders compile (userland/vkmsaa/shaders, glslang 16.7.0),
//! decoded back out of the machine words at the positions NAK's
//! sm70_encode.rs writes them.
//!
//! What NAK does with the same operations (nak_nir_lower_tex.c and
//! from_nir.rs): a texelFetch from a sampler2DMS is `nir_texop_txf_ms`,
//! lowered to TLD with the level mode zero - a multisampled image has no
//! levels - and the sample index pushed last into the second source,
//! after the handle; the instruction is OpTld with `is_ms`, which
//! sm70_encode.rs sets as bit 78 below SM120. textureSamples is
//! `nir_texop_tex_type_nv`: TXQ with the handle alone, query 1
//! (TexQuery::TextureType, the field at 63:62), its third result the
//! count. textureSize is the dimension query, as for any image.
//!
//! None of this has run on a card here: VKMSAA does that.

use shader::{compile_with, Kind};

fn words(bytes: &[u8]) -> Vec<u32> {
    bytes.chunks(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
}

/// VKMSAA's layout: set 0, a combined image-sampler at binding 0 - a
/// word of the set's constant buffer (slot 1) - and push constants.
fn binding(set: u32, binding: u32, kind: Kind) -> Option<(u8, u16)> {
    match kind {
        Kind::Texture => Some(((1 + set) as u8, (4 * binding) as u16)),
        Kind::Push => Some((0, 0)),
        _ => None,
    }
}

fn bits(i: &[u32], at: u32, n: u32) -> u32 {
    let w = ((i[(at / 32) as usize] as u64) | ((i.get((at / 32 + 1) as usize).copied().unwrap_or(0) as u64) << 32)) >> (at % 32);
    (w & ((1u64 << n) - 1)) as u32
}

fn instructions(code: &[u32], opcodes: &[u32]) -> Vec<(usize, Vec<u32>)> {
    code.chunks(4).enumerate().filter(|(_, i)| opcodes.contains(&(i[0] & 0xfff))).map(|(k, i)| (k, i.to_vec())).collect()
}

/// The registers written by plain moves just before instruction `at`,
/// newest last: how the compiler fills a source vector.
fn moved_before(code: &[u32], at: usize) -> Vec<u32> {
    let mut out = Vec::new();
    for k in (0..at).rev() {
        let i = &code[4 * k..4 * k + 4];
        if (i[0] & 0x1ff) != 0x002 {
            break;
        }
        out.push(bits(i, 16, 8));
    }
    out.reverse();
    out
}

/// fetch.frag: `texelFetch(src, pc.at.xy, int(gl_FragCoord.x))` from a
/// sampler2DMS. One TLD, bindless (the handle a register: the image's
/// descriptor word), shape 2D, all four components, level zero with no
/// level source, and bit 78 - .MS - set. The first source is the two
/// coordinates; the second the handle and then the sample, two
/// registers, the sample the later one.
#[test]
fn a_fetch_of_one_sample_is_tld_ms() {
    let c = compile_with(&words(include_bytes!("../../vkmsaa/shaders/fetch.frag.spv")), &binding).unwrap();
    let t = instructions(&c.code, &[0x367, 0xb66]);
    assert_eq!(t.len(), 1, "one fetch");
    let (at, i) = &t[0];
    assert_eq!(i[0] & 0xfff, 0x367, "TLD with the handle in a register");
    assert_eq!(bits(i, 59, 1), 1, ".B");
    assert_eq!(bits(i, 61, 3), 1, "2D");
    assert_eq!(bits(i, 72, 4), 0xf, "four components");
    assert_eq!(bits(i, 87, 3), 1, "level zero, no level source");
    assert_eq!(bits(i, 78, 1), 1, ".MS");
    assert_eq!(bits(i, 76, 1), 0, "no offsets");
    assert_eq!(bits(i, 60, 1), 0, "not the scalar form: the handle is a source");
    let (src0, src1) = (bits(i, 24, 8), bits(i, 32, 8));
    assert!(src0 != 255 && src1 != 255 && src0 != src1);
    // Each vector is filled by moves into consecutive registers: x, y;
    // then the handle, then the sample.
    let moved = moved_before(&c.code, *at);
    assert!(moved.ends_with(&[src0, src0 + 1, src1, src1 + 1]), "moves {moved:?} before a fetch of {src0} and {src1}");
    // Vectors are aligned as NAK aligns them: a pair on an even register.
    assert_eq!((src0 % 2, src1 % 2), (0, 0));
}

/// count.frag: textureSamples is TXQ with query 1 (the texture type),
/// the handle alone, and only the third result written (mask 4);
/// textureSize the dimension query (0), the handle and a level of zero.
#[test]
fn the_sample_count_is_the_texture_type_query() {
    let c = compile_with(&words(include_bytes!("../../vkmsaa/shaders/count.frag.spv")), &binding).unwrap();
    let q = instructions(&c.code, &[0x370, 0xb6f]);
    assert_eq!(q.len(), 2, "two queries");
    let ty: Vec<_> = q.iter().filter(|(_, i)| bits(i, 62, 2) == 1).collect();
    let dim: Vec<_> = q.iter().filter(|(_, i)| bits(i, 62, 2) == 0).collect();
    assert_eq!((ty.len(), dim.len()), (1, 1));
    let i = &ty[0].1;
    assert_eq!(i[0] & 0xfff, 0x370);
    assert_eq!(bits(i, 59, 1), 1, ".B");
    assert_eq!(bits(i, 72, 4), 0x4, "the third result alone");
    assert_eq!(bits(i, 64, 8), 255, "one result register");
    let i = &dim[0].1;
    assert_eq!(bits(i, 72, 4), 0xf);
    // No fetch, no sample: nothing else touches the texture unit.
    assert!(instructions(&c.code, &[0x361, 0x367, 0x364, 0x36d, 0x36a, 0xb60, 0xb66, 0xb63, 0xb6c, 0xb69]).is_empty());
}

/// The pair VKMSAA draws its scene with: VKDEPTH's shaders, which know
/// nothing of samples - the targets do.
#[test]
fn the_scene_shaders_compile_too() {
    for spv in [&include_bytes!("../../vkmsaa/shaders/scene.vert.spv")[..],
                &include_bytes!("../../vkmsaa/shaders/scene.frag.spv")[..]] {
        compile_with(&words(spv), &binding).unwrap();
    }
}
