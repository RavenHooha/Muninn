//! A pixel shader and the samples of its pixel (src/compile/sample.rs):
//! VKMSAA's shaders (userland/vkmsaa/shaders, glslang 16.7.0) and one of
//! this crate's (tests/glsl/interpolate.frag), decoded back out of the
//! machine words at the positions NAK's sm70_encode.rs writes them.
//!
//! What NAK does with the same things (nak_nir_lower_fs_inputs.c,
//! from_nir.rs, sm70_encode.rs, sph.rs):
//!
//! - gl_SampleID is OpPixLd MyIndex: opcode 0x925, the value read at
//!   80:78, MY_INDEX 3; gl_SampleMaskIn is OpPixLd CovMask, 1 - the whole
//!   pixel's coverage, masked to this run's samples;
//! - OpIpa (0x326) has where to interpolate at 77:76 - default 0,
//!   centroid 1, offset 2 - and the offset's register at 39:32. Centroid
//!   and sample inputs are both CENTROID (the card takes the centroid per
//!   pass when the shader runs more than once a pixel);
//! - a perspective input is the attribute over w, both at the same place;
//! - the sample mask written is the register after the colour targets',
//!   with OMAP_SAMPLE_MASK (bit 608) in the header.
//!
//! None of this has run on a card here: VKMSAA does that.

use shader::{compile_options, pass_samples, sample_location, shading_passes, Kind, Options};

fn words(bytes: &[u8]) -> Vec<u32> {
    bytes.chunks(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
}

fn binding(_set: u32, _binding: u32, kind: Kind) -> Option<(u8, u16)> {
    match kind {
        Kind::Push => Some((0, 0)),
        _ => None,
    }
}

fn bits(i: &[u32], at: u32, n: u32) -> u32 {
    let w = ((i[(at / 32) as usize] as u64) | ((i.get((at / 32 + 1) as usize).copied().unwrap_or(0) as u64) << 32)) >> (at % 32);
    (w & ((1u64 << n) - 1)) as u32
}

/// Each IPA: (attribute address, location, offset register).
fn ipas(code: &[u32]) -> Vec<(u32, u32, u32)> {
    code.chunks(4).filter(|i| (i[0] & 0xfff) == 0x326)
        .map(|i| (bits(i, 64, 8) << 2, bits(i, 76, 2), bits(i, 32, 8))).collect()
}

/// Each PIXLD's value field.
fn pixlds(code: &[u32]) -> Vec<u32> {
    code.chunks(4).filter(|i| (i[0] & 0xfff) == 0x925).map(|i| {
        assert_eq!(bits(i, 81, 3), 7, "no predicate result");
        bits(i, 78, 3)
    }).collect()
}

const FOUR: Options = Options {
    shared_check: false, bar_bit80: false, shared_plain: false, samples: 4, force_sample_shading: false, passes: 0, hold: false, registers: 0,
};

macro_rules! shader {
    ($name:literal) => {
        words(include_bytes!(concat!("../../vkmsaa/shaders/", $name, ".spv")))
    };
}

/// sampleid.frag reads gl_SampleID and gl_SamplePosition: PIXLD MY_INDEX
/// for both (the position is a constant picked by the index), no
/// coverage read, no input interpolated - and the shader is per sample.
/// With one sample the position is the centre, a constant, and only the
/// number is read.
#[test]
fn the_sample_number_is_pixld_my_index() {
    let c = compile_options(&shader!("sampleid.frag"), &binding, &[], FOUR).unwrap();
    assert!(c.per_sample);
    let p = pixlds(&c.code);
    assert!(!p.is_empty() && p.iter().all(|v| *v == 3), "{p:?}");
    assert!(ipas(&c.code).is_empty());
    // The table of places, a nibble a sample, is in the code as a
    // constant: x 6, 14, 2, 10 and y 2, 6, 10, 14.
    let imm = |v: u32| c.code.chunks(4).any(|i| i[1] == v);
    assert!(imm(0xa2e6) && imm(0xea62), "the places' constants");
    let one = compile_options(&shader!("sampleid.frag"), &binding, &[], Options::default()).unwrap();
    assert!(one.per_sample);
    assert_eq!(pixlds(&one.code), vec![3]);
    assert!(!one.code.chunks(4).any(|i| i[1] == 0xa2e6));
}

/// The standard locations, and what follows from the pipeline's sample
/// shading: how many runs a pixel (NVK's arithmetic for
/// SET_HYBRID_ANTI_ALIAS_CONTROL's PASSES), and which samples each run
/// covers (the table NVK's macro loads: 0x000a0005 is 0x5 then 0xa).
#[test]
fn passes_and_their_samples_are_nvks() {
    assert_eq!([0, 1, 2, 3].map(|s| sample_location(4, s)), [(6, 2), (14, 6), (2, 10), (10, 14)]);
    assert_eq!(sample_location(1, 0), (8, 8));
    // Four samples: ceil(4 x minSampleShading) rounded up to a power of
    // two - 1.0 four runs, 0.75 four, 0.5 two, 0.3 two, 0.25 one, 0 one.
    assert_eq!([1.0, 0.75, 0.5, 0.3, 0.25, 0.1, 0.0].map(|m| shading_passes(4, m)), [4, 4, 2, 2, 1, 1, 1]);
    assert_eq!([1.0, 0.5, 0.0].map(|m| shading_passes(1, m)), [1, 1, 1]);
    // Past one is one; not a number is every sample, the side that
    // shades no less than was asked.
    assert_eq!(shading_passes(4, 7.0), 4);
    assert_eq!(shading_passes(4, f32::NAN), 4);
    // One run a sample: the sample. One run a pixel: all. Two over four:
    // samples 0 and 2, then 1 and 3.
    assert_eq!([0, 1, 2, 3].map(|i| pass_samples(4, 4, i)), [Some(1), Some(2), Some(4), Some(8)]);
    assert_eq!(pass_samples(4, 1, 0), Some(0xffff));
    assert_eq!([0, 1, 2, 3].map(|i| pass_samples(4, 2, i)), [Some(5), Some(0xa), Some(5), Some(0xa)]);
    assert_eq!(0x000a_0005u32 & 0xffff, 5);
    assert_eq!(0x000a_0005u32 >> 16, 0xa);
    assert_eq!(pass_samples(8, 2, 0), None);
}

/// maskout.frag writes gl_SampleMask[0] = 5: the header says so (bit
/// 608), the colour is R0..R3 and the mask the register after, R4 - a
/// move of 5 into it - and the shader is not per sample for that.
#[test]
fn the_sample_mask_written_is_the_register_after_the_colours() {
    let c = compile_options(&shader!("maskout.frag"), &binding, &[], FOUR).unwrap();
    assert!(c.writes_sample_mask && !c.per_sample);
    assert_eq!(c.color_outputs, 0xf);
    assert_eq!((c.header[19] >> (608 - 19 * 32)) & 1, 1, "OMAP_SAMPLE_MASK");
    assert_eq!((c.header[19] >> (609 - 19 * 32)) & 1, 0, "OMAP_DEPTH");
    assert_eq!(c.header[18], 0xf, "OMAP_TARGET");
    assert!(c.code.chunks(4).any(|i| (i[0] & 0x1ff) == 0x002 && bits(i, 16, 8) == 4 && i[1] == 5),
            "a move of 5 into R4");
    assert!(pixlds(&c.code).is_empty());
    // And a shader that writes no mask says none.
    let c = compile_options(&shader!("scene.frag"), &binding, &[], FOUR).unwrap();
    assert!(!c.writes_sample_mask);
    assert_eq!((c.header[19] >> (608 - 19 * 32)) & 1, 0);
}

/// sample.frag: location 0 (0x80, 0x84) is `sample` - interpolated at
/// CENTROID, with w (0x7c) at CENTROID for its divide - and location 1
/// (0x90) plain, at the default with w at the default. The shader is per
/// sample.
#[test]
fn a_sample_input_is_interpolated_at_the_centroid_and_a_plain_one_is_not() {
    let c = compile_options(&shader!("sample.frag"), &binding, &[], FOUR).unwrap();
    assert!(c.per_sample);
    let i = ipas(&c.code);
    let at = |addr: u32| -> Vec<u32> { i.iter().filter(|x| x.0 == addr).map(|x| x.1).collect() };
    assert_eq!((at(0x80), at(0x84)), (vec![1], vec![1]));
    assert_eq!(at(0x90), vec![0]);
    let mut w = at(0x7c);
    w.sort();
    assert_eq!(w, vec![0, 1], "w at the centre and at the centroid");
    assert!(i.iter().all(|x| x.2 == 255), "no offsets");
}

/// centroid.frag: the same with `centroid`, and the shader runs once a
/// pixel - the card's centroid is then the fragment's.
#[test]
fn a_centroid_input_is_interpolated_at_the_centroid() {
    let c = compile_options(&shader!("centroid.frag"), &binding, &[], FOUR).unwrap();
    assert!(!c.per_sample);
    let i = ipas(&c.code);
    let at = |addr: u32| -> Vec<u32> { i.iter().filter(|x| x.0 == addr).map(|x| x.1).collect() };
    assert_eq!((at(0x80), at(0x84), at(0x90)), (vec![1], vec![1], vec![0]));
    assert!(pixlds(&c.code).is_empty());
}

/// forced.frag knows nothing of samples but gl_SampleMaskIn. Compiled
/// for a pipeline with no sample shading its input is at the pixel's
/// centre and the mask is PIXLD's coverage as it comes. For a pipeline
/// that asks for sample shading every input is at CENTROID, and the mask
/// is cut to the run's samples, which takes the run's index: 1 << index
/// with a run a sample, 5 << (index & 1) with two runs over four samples.
/// The shader itself is not per sample either way: the pipeline is.
#[test]
fn a_pipelines_sample_shading_moves_every_input_and_cuts_the_mask() {
    let spv = shader!("forced.frag");
    let plain = compile_options(&spv, &binding, &[], FOUR).unwrap();
    assert!(!plain.per_sample);
    assert!(ipas(&plain.code).iter().all(|x| x.1 == 0));
    assert_eq!(pixlds(&plain.code), vec![1]);
    for (passes, constant) in [(2u8, 5u32), (4, 1)] {
        let c = compile_options(&spv, &binding, &[], Options { force_sample_shading: true, passes, ..FOUR }).unwrap();
        assert!(!c.per_sample);
        let i = ipas(&c.code);
        assert!(!i.is_empty() && i.iter().all(|x| x.1 == 1), "{passes} runs: {i:?}");
        let mut p = pixlds(&c.code);
        p.sort();
        assert_eq!(p, vec![1, 3], "{passes} runs: coverage and the run's index");
        // The run's samples: the constant shifted by the index.
        assert!(c.code.chunks(4).any(|i| (i[0] & 0x1ff) == 0x002 && i[1] == constant), "{passes} runs: {constant}");
    }
    // Sample shading asked for, and one run a pixel (minSampleShading
    // 0.25 of four): the inputs still at CENTROID, the mask whole.
    let c = compile_options(&spv, &binding, &[], Options { force_sample_shading: true, passes: 1, ..FOUR }).unwrap();
    assert!(ipas(&c.code).iter().all(|x| x.1 == 1));
    assert_eq!(pixlds(&c.code), vec![1]);
    // Runs whose samples are not known are refused, by name.
    let e = compile_options(&spv, &binding, &[], Options { samples: 8, force_sample_shading: true, passes: 2, ..FOUR });
    assert!(e.err().is_some_and(|why| why.contains("which samples each run covers")));
}

/// tests/glsl/interpolate.frag: interpolateAtCentroid is IPA at
/// CENTROID; interpolateAtSample and interpolateAtOffset are IPA at an
/// offset, the offset in a register (sample 2 of four is (2, 10)
/// sixteenths: 2 * 256 - 2048 = -1536 and 10 * 256 - 2048 = 512, packed
/// 0x0200fa00; (0.25, -0.25) is 1024 and -1024, packed 0xfc000400); the
/// perspective ones divide by w interpolated at the same offset; and
/// gl_FragCoord in a shader that reads gl_SampleID is at CENTROID.
#[test]
fn the_interpolation_functions_are_ipa_at_a_place() {
    let spv = words(include_bytes!("glsl/interpolate.frag.spv"));
    let c = compile_options(&spv, &binding, &[], FOUR).unwrap();
    assert!(c.per_sample);
    let i = ipas(&c.code);
    // Location 0 (perspective): x at the centroid; y at two offsets.
    assert!(i.iter().any(|x| x.0 == 0x80 && x.1 == 1 && x.2 == 255));
    let y: Vec<_> = i.iter().filter(|x| x.0 == 0x84).collect();
    assert_eq!(y.len(), 2);
    assert!(y.iter().all(|x| x.1 == 2 && x.2 != 255), "{y:?}");
    // Location 1 (noperspective): x and y at two offsets each.
    for addr in [0x90, 0x94] {
        let o: Vec<_> = i.iter().filter(|x| x.0 == addr).collect();
        assert_eq!(o.len(), 2, "{addr:#x}");
        assert!(o.iter().all(|x| x.1 == 2 && x.2 != 255));
    }
    // w: at the centroid once, and at each sample's offset (two).
    let w: Vec<_> = i.iter().filter(|x| x.0 == 0x7c).map(|x| x.1).collect();
    assert_eq!(w.iter().filter(|l| **l == 1).count(), 1);
    assert_eq!(w.iter().filter(|l| **l == 2).count(), 2);
    // The position's x, at the centroid.
    assert!(i.iter().any(|x| x.0 == 0x70 && x.1 == 1));
    // The two offsets known when compiled, as constants.
    let imm = |v: u32| c.code.chunks(4).any(|i| (i[0] & 0x1ff) == 0x002 && i[1] == v);
    assert!(imm(0x0200_fa00), "sample 2's offset");
    assert!(imm(0xfc00_0400), "(0.25, -0.25)");
    assert_eq!(pixlds(&c.code), vec![3]);
}

/// Every shader compiled before is the same code as it was: nothing
/// here changes a shader that reads none of this (the oracle and corpus
/// tests hold the bytes); and the two pairs VKMSAA draws with compile.
#[test]
fn the_other_shaders_compile() {
    for spv in [shader!("ramp.vert"), shader!("scene.vert"), shader!("scene.frag")] {
        let c = compile_options(&spv, &binding, &[], FOUR).unwrap();
        assert!(!c.per_sample && !c.writes_sample_mask);
        assert!(ipas(&c.code).iter().all(|x| x.1 == 0));
    }
}
