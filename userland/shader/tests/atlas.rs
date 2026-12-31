//! Text as Chrome draws it: VKATLAS's shaders (userland/vkatlas/shaders,
//! glslang 16.7.0), which have the shape of Skia's - a vertex shader
//! given a place as floats, a colour as bytes, atlas coordinates as
//! unsigned shorts and four signed shorts, and pixel shaders that sample
//! an atlas with a bias, one of them writing the two colours of a
//! dual-source blend. Decoded back out of the machine words at the
//! positions NAK's sm70_encode.rs writes them.
//!
//! The vertex fetch hands an integer attribute over as the integer in
//! the attribute's register, an unsigned one zero-extended and a signed
//! one sign-extended (the pipeline's SET_VERTEX_ATTRIBUTE_A says which:
//! userland/vulkan/src/format.rs). What the shader does with it is the
//! compiler's: the conversion to float must be unsigned for the one and
//! signed for the other.
//!
//! None of this has run on a card here: VKATLAS does that.

use shader::{compile_with, Kind};

fn words(bytes: &[u8]) -> Vec<u32> {
    bytes.chunks(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
}

/// VKATLAS's layout: set 0, a combined image-sampler at binding 0 - a
/// word of the set's constant buffer (slot 1) - and push constants.
fn binding(set: u32, binding: u32, kind: Kind) -> Option<(u8, u16)> {
    match kind {
        Kind::Texture => Some(((1 + set) as u8, (4 * binding) as u16)),
        Kind::Push => Some((0, 0)),
        _ => None,
    }
}

fn shader(name: &str) -> shader::Compiled {
    let path = format!("{}/../vkatlas/shaders/{name}.spv", env!("CARGO_MANIFEST_DIR"));
    let w = words(&std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}")));
    compile_with(&w, &binding).unwrap_or_else(|e| panic!("{name}: {e}"))
}

fn bits(i: &[u32], at: u32, n: u32) -> u32 {
    let w = ((i[(at / 32) as usize] as u64) | ((i.get((at / 32 + 1) as usize).copied().unwrap_or(0) as u64) << 32)) >> (at % 32);
    (w & ((1u64 << n) - 1)) as u32
}

/// quad.vert reads location 0 as two words, 1 as four, 2 as two and 3 as
/// four - the header's IMAP_GENERIC_VECTOR (bits 319:192, a bit for each
/// word from a[0x80]) says so, and so do its loads: ALD (0x321) of
/// a[0x80 + 16 * location], as many components as the attribute has.
#[test]
fn the_quad_s_four_attributes_are_read() {
    let c = shader("quad.vert");
    assert_eq!(c.header[192 / 32], 0xf3f3, "IMAP_GENERIC_VECTOR");
    let mut loads: Vec<(u32, u32)> = c.code.chunks(4)
        .filter(|i| i[0] & 0xfff == 0x321 && bits(i, 79, 1) == 0)
        .map(|i| (bits(i, 40, 10), bits(i, 74, 2) + 1)).collect();
    loads.sort();
    // A load may be cut into parts; what matters is which words are read.
    let mut read = 0u32;
    for (addr, comps) in &loads {
        assert!((0x80..0xc0).contains(addr) && addr % 4 == 0, "a load of a[{addr:#x}]");
        for k in 0..*comps {
            read |= 1 << ((addr - 0x80) / 4 + k);
        }
    }
    assert_eq!(read, 0xf3f3, "{loads:x?}");
}

/// The atlas coordinates are unsigned and the four shorts signed: I2F
/// (0x106 in the low nine bits, the source's form above) with its
/// signedness, bit 74, clear for
/// the two of `vec2(uv)` and set for the four of `vec2(step.xy)` and
/// `vec2(step.zw)`. 65244 read as signed would still be 65244 - the
/// fetch has already made the short a whole word - but a word above
/// 2^31 would not, and the two conversions are different instructions.
#[test]
fn unsigned_shorts_convert_unsigned_and_signed_ones_signed() {
    let c = shader("quad.vert");
    let conversions: Vec<bool> = c.code.chunks(4).filter(|i| i[0] & 0x1ff == 0x106)
        .map(|i| bits(i, 74, 1) == 1).collect();
    assert_eq!(conversions.iter().filter(|s| !**s).count(), 2, "unsigned: {conversions:?}");
    assert_eq!(conversions.iter().filter(|s| **s).count(), 4, "signed: {conversions:?}");
}

/// text.frag samples once, with a bias - TEX (0xb60 with the handle in
/// a constant buffer, 0x361 with it in a register), LOD mode 2, as
/// Skia's shader does (its bias is -0.475) - and writes one colour; lcd.frag samples
/// the same way and writes two, the second target's four components
/// being the second colour of location 0 (OMAP_TARGET 0xff); the others
/// write one colour and sample nothing.
#[test]
fn the_pixel_shaders_sample_with_a_bias_and_write_their_colours() {
    const TEXTURE_OPS: [u32; 11] = [0x361, 0x367, 0x364, 0x36d, 0x36a, 0x370, 0xb60, 0xb66, 0xb63, 0xb6c, 0xb69];
    for (name, targets, samples) in [("text.frag", 0xf, 1), ("lcd.frag", 0xff, 1), ("seen.frag", 0xf, 0),
                                     ("solid.frag", 0xf, 0)] {
        let c = shader(name);
        assert_eq!(c.color_outputs, targets, "{name}");
        let sampled: Vec<&[u32]> = c.code.chunks(4).filter(|i| TEXTURE_OPS.contains(&(i[0] & 0xfff))).collect();
        assert_eq!(sampled.len(), samples, "{name}");
        for i in sampled {
            assert!(matches!(i[0] & 0xfff, 0x361 | 0xb60) && bits(i, 87, 3) == 2, "{name}: TEX with a bias");
        }
    }
}
