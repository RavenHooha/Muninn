//! SPIR-V captured on this card, compiled by us, against what NAK
//! produced for the same SPIR-V (tools/tridump/capture-2026-12-2x).
//! Headers must match exactly - they describe the interface, which is
//! the SPIR-V's, not the compiler's choices. Code must match exactly
//! where our choices and NAK's coincide (tri.vert); elsewhere it is
//! printed, and proven on the card.

use shader::compile;

fn spirv(bytes: &[u8]) -> Vec<u32> {
    bytes.chunks(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
}

fn header(nonzero: &[(usize, u32)]) -> [u32; 32] {
    let mut h = [0u32; 32];
    for (i, w) in nonzero {
        h[*i] = *w;
    }
    h
}

fn show(words: &[u32]) -> String {
    words.chunks(4).map(|c| c.iter().map(|w| format!("{w:08x}")).collect::<Vec<_>>().join(" "))
        .collect::<Vec<_>>().join("\n    ")
}

#[test]
fn tri_vert_is_naks_word_for_word() {
    let c = compile(&spirv(include_bytes!("../../../tools/tridump/capture-2026-12-20/tri.vert.spv"))).unwrap();
    assert_eq!(c.header, header(&[(0, 0x02020481), (4, 0x1f01c000), (6, 0x7), (13, 0xf000)]));
    assert_eq!(c.code, vec![
        0xff007321, 0x000080ff, 0x00000800, 0x000e0200, 0x00037802, 0x3f800000, 0x00000f00, 0x000fca00,
        0xff007322, 0x00007000, 0x00000cff, 0x0011c400, 0x0000794d, 0x00000000, 0x03800000, 0x001fc200,
    ], "\n    {}", show(&c.code));
}

#[test]
fn tri_frag() {
    let c = compile(&spirv(include_bytes!("../../../tools/tridump/capture-2026-12-20/tri.frag.spv"))).unwrap();
    assert_eq!(c.header, header(&[(0, 0x00025482), (5, 0x80000000), (18, 0xf)]));
    println!("tri.frag:\n    {}", show(&c.code));
}

#[test]
fn col_vert() {
    let c = compile(&spirv(include_bytes!("../../../tools/tridump/capture-2026-12-21/col.vert.spv"))).unwrap();
    assert_eq!(c.header, header(&[(0, 0x02020481), (4, 0x2201c000), (6, 0x73), (13, 0x7f000)]));
    println!("col.vert:\n    {}", show(&c.code));
}

#[test]
fn col_frag() {
    let c = compile(&spirv(include_bytes!("../../../tools/tridump/capture-2026-12-21/col.frag.spv"))).unwrap();
    assert_eq!(c.header, header(&[(0, 0x00025482), (5, 0x80000000), (6, 0x2a), (18, 0xf)]));
    println!("col.frag:\n    {}", show(&c.code));
}

#[test]
fn quad_vert() {
    let c = compile(&spirv(include_bytes!("../../../tools/tridump/capture-2026-12-21/quad.vert.spv"))).unwrap();
    assert_eq!(c.header, header(&[(0, 0x02020481), (4, 0x2101c000), (6, 0x33), (13, 0x3f000)]));
    println!("quad.vert:\n    {}", show(&c.code));
}

#[test]
fn quad_frag_needs_textures_first() {
    let e = compile(&spirv(include_bytes!("../../../tools/tridump/capture-2026-12-21/quad.frag.spv")))
        .err().expect("textures are not compiled yet");
    println!("quad.frag: {e}");
}
