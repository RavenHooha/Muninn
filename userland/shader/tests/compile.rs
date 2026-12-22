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
    let e = shader::compile_with(&spirv, &|_, _| None).err().expect("refused");
    assert!(e.contains("set 0 binding 0"), "{e}");
}
