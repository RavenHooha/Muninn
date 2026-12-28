//! SPIR-V captured on this card, compiled by us, against what NAK
//! produced for the same SPIR-V (tools/tridump/capture-2026-12-2x).
//! Headers must match NAK's exactly - they describe the interface,
//! which is the SPIR-V's, not the compiler's choices - and are read
//! straight out of NAK's binaries rather than typed. Code must match
//! where our choices and NAK's coincide (tri.vert); elsewhere it is
//! printed, and proven on the card.

use shader::compile;

fn words(bytes: &[u8]) -> Vec<u32> {
    bytes.chunks(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
}

/// NAK's program header out of an NVK shader binary: the 32 words that
/// start with the first word every header of the stage starts with.
///
/// One bit is cleared: SPHV4 T2 USES_INNER_COVERAGE (611, word 19 bit 3).
/// NVK turns it on when it compiles a pixel shader with no pipeline
/// state (nvk_populate_fs_key: "Turn underestimate on when no state is
/// available"), which is how the capture tool compiled these. With a
/// pipeline and no conservative rasterisation - every pipeline Muninn
/// builds today - NAK leaves it off, and so do we.
fn nak_header(nvkbin: &[u8]) -> [u32; 32] {
    let at = [[0x82u8, 0x54, 0x02, 0x00], [0x81, 0x04, 0x02, 0x02]].iter()
        .find_map(|m| nvkbin.windows(4).position(|w| w == m))
        .expect("no program header in the binary");
    let mut h = [0u32; 32];
    h.copy_from_slice(&words(&nvkbin[at..at + 128]));
    if h[0] & 0x1f == 2 {
        h[19] &= !(1 << 3);
    }
    h
}

fn show(words: &[u32]) -> String {
    words.chunks(4).map(|c| c.iter().map(|w| format!("{w:08x}")).collect::<Vec<_>>().join(" "))
        .collect::<Vec<_>>().join("\n    ")
}

macro_rules! capture {
    ($day:literal, $name:literal) => {
        (
            words(include_bytes!(concat!("../../../tools/tridump/capture-2026-12-", $day, "/", $name, ".spv"))),
            nak_header(include_bytes!(concat!("../../../tools/tridump/capture-2026-12-", $day, "/", $name, ".nvkbin"))),
        )
    };
}

#[test]
fn tri_vert_is_naks_word_for_word() {
    let (spirv, header) = capture!("20", "tri.vert");
    let c = compile(&spirv).unwrap();
    assert_eq!(c.header, header);
    assert_eq!(c.code, vec![
        0xff007321, 0x000080ff, 0x00000800, 0x000e0200, 0x00037802, 0x3f800000, 0x00000f00, 0x000fca00,
        0xff007322, 0x00007000, 0x00000cff, 0x0011c400, 0x0000794d, 0x00000000, 0x03800000, 0x001fc200,
    ], "\n    {}", show(&c.code));
}

#[test]
fn tri_frag() {
    let (spirv, header) = capture!("20", "tri.frag");
    let c = compile(&spirv).unwrap();
    assert_eq!(c.header, header);
    println!("tri.frag:\n    {}", show(&c.code));
}

#[test]
fn col_vert() {
    let (spirv, header) = capture!("21", "col.vert");
    let c = compile(&spirv).unwrap();
    assert_eq!(c.header, header);
    println!("col.vert:\n    {}", show(&c.code));
}

#[test]
fn col_frag() {
    let (spirv, header) = capture!("21", "col.frag");
    let c = compile(&spirv).unwrap();
    assert_eq!(c.header, header);
    println!("col.frag:\n    {}", show(&c.code));
}

#[test]
fn quad_vert() {
    let (spirv, header) = capture!("21", "quad.vert");
    let c = compile(&spirv).unwrap();
    assert_eq!(c.header, header);
    println!("quad.vert:\n    {}", show(&c.code));
}

#[test]
fn quad_frag() {
    let (spirv, header) = capture!("21", "quad.frag");
    let c = compile(&spirv).unwrap();
    assert_eq!(c.header, header);
    println!("quad.frag:\n    {}", show(&c.code));
}

#[test]
fn a_binding_the_layout_lacks_is_refused() {
    let (spirv, _) = capture!("21", "quad.frag");
    let e = shader::compile_with(&spirv, &|_, _, _| None).err().expect("refused");
    assert!(e.contains("set 0 binding 0"), "{e}");
}

/// The uniform-buffer pair VKSPIN draws with (userland/vkspin/shaders,
/// compiled by glslang 16.7.0): no NAK capture of these exists, so the
/// code is checked by shape - the loads it must make and the stores it
/// must reach - and on the card.
#[test]
fn spin_vert_reads_its_matrix_from_the_uniform_buffer() {
    let spirv = words(include_bytes!("../../vkspin/shaders/spin.vert.spv"));
    let c = shader::compile_with(&spirv, &|set, binding, kind| match (set, binding, kind) {
        (0, 1, shader::Kind::Uniform) => Some((5, 0)),
        _ => None,
    }).unwrap();
    println!("spin.vert:\n    {}", show(&c.code));
    let ops: Vec<u32> = c.code.chunks(4).map(|i| i[0] & 0xfff).collect();
    // Per row: x * column 0, + y * column 1 fused, + column 3 added -
    // each matrix word read by the arithmetic itself from c[5] (forms 5
    // and 3), so no LDC at all; column 2 is multiplied by z = 0 and
    // never read.
    assert_eq!(ops.iter().filter(|o| **o == 0xb82).count(), 0, "no LDC");
    assert_eq!(ops.iter().filter(|o| **o & 0x1ff == 0x020).count(), 4);
    assert_eq!(ops.iter().filter(|o| **o & 0x1ff == 0x023).count(), 4);
    assert_eq!(ops.iter().filter(|o| **o & 0x1ff == 0x021).count(), 4);
    let mut read: Vec<u32> = c.code.chunks(4)
        .filter(|i| matches!(i[0] & 0x1ff, 0x020 | 0x021 | 0x023) && matches!((i[0] >> 9) & 7, 3 | 5))
        .map(|i| {
            assert_eq!((i[1] >> 22) & 0x1f, 5, "constant buffer 5");
            (i[1] >> 6) & 0xffff
        })
        .collect();
    read.sort_unstable();
    assert_eq!(read, [0, 4, 8, 12, 16, 20, 24, 28, 48, 52, 56, 60], "columns 0, 1 and 3, a word a row");
    assert_eq!(*ops.last().unwrap(), 0x94d);
}

#[test]
fn spin_frag_tints_the_sample() {
    let spirv = words(include_bytes!("../../vkspin/shaders/spin.frag.spv"));
    let c = shader::compile_with(&spirv, &|set, binding, kind| match (set, binding, kind) {
        (0, 0, shader::Kind::Texture) => Some((1, 0)),
        (0, 1, shader::Kind::Uniform) => Some((5, 0)),
        _ => None,
    }).unwrap();
    println!("spin.frag:\n    {}", show(&c.code));
    assert_eq!(c.code.chunks(4).filter(|i| i[0] & 0xfff == 0xb82).count(), 0, "no LDC");
    // Two perspective multiplies for the coordinate, four for the tint -
    // each tint word, bytes 64 to 76 of c[5], read by its FMUL (form 5).
    let fmuls = c.code.chunks(4).filter(|i| i[0] & 0x1ff == 0x020).count();
    assert_eq!(fmuls, 2 + 4);
    let mut tint: Vec<u32> = c.code.chunks(4)
        .filter(|i| i[0] & 0x1ff == 0x020 && (i[0] >> 9) & 7 == 5 && (i[1] >> 22) & 0x1f == 5)
        .map(|i| (i[1] >> 6) & 0xffff)
        .collect();
    tint.sort_unstable();
    assert_eq!(tint, [64, 68, 72, 76], "the tint");
}

/// The pair VKDEPTH draws with (userland/vkdepth/shaders, glslang
/// 16.7.0): a position with depth and a colour per vertex, straight
/// through. No descriptors, so nothing is bound; the vertex shader must
/// export the colour as an attribute and the pixel shader write it.
#[test]
fn the_depth_pair_compiles() {
    for (name, bytes) in [("depth.vert", &include_bytes!("../../vkdepth/shaders/depth.vert.spv")[..]),
                          ("depth.frag", &include_bytes!("../../vkdepth/shaders/depth.frag.spv")[..])] {
        let c = shader::compile_with(&words(bytes), &|_, _, _| None)
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        println!("{name}:\n    {}", show(&c.code));
        let ops: Vec<u32> = c.code.chunks(4).map(|i| i[0] & 0xfff).collect();
        assert_eq!(*ops.last().unwrap(), 0x94d, "{name} ends in EXIT");
    }
}
