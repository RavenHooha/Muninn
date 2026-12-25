//! Layered rendering and geometry shaders: VKLAYER's shaders
//! (userland/vklayer/shaders, built with glslang 16.7.0) compile, and
//! their program headers and the instructions that carry the layer, the
//! viewport index and a geometry shader's vertices are what NAK makes -
//! field positions from cla097sph.h, encodings from NAK's sm70_encode.rs.

use shader::{compile_with, sph::Stage, Kind};

const RZ: u32 = 255;

fn words(bytes: &[u8]) -> Vec<u32> {
    bytes.chunks(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
}

fn binding(_set: u32, _binding: u32, kind: Kind) -> Option<(u8, u16)> {
    match kind {
        Kind::Push => Some((0, 0)),
        _ => None,
    }
}

fn spirv(name: &str) -> Vec<u32> {
    let path = format!("{}/../vklayer/shaders/{name}.spv", env!("CARGO_MANIFEST_DIR"));
    words(&std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}")))
}

/// A header field, bits `lo..lo + width`, up to 128 bits wide - the
/// output maps are. (It accumulated in 64 bits once, so the 128-bit checks
/// shifted out of range: a panic in a debug build, and in an optimised one
/// a wrapped shift that let them pass without checking the high half.)
fn field(h: &[u32; 32], lo: usize, width: usize) -> u128 {
    assert!(width <= 128, "a header field wider than 128 bits");
    let mut v = 0u128;
    for i in 0..width {
        let b = lo + i;
        v |= (((h[b / 32] >> (b % 32)) & 1) as u128) << i;
    }
    v
}

/// Every instruction's 128 bits, low word first.
fn instrs(code: &[u32]) -> Vec<u128> {
    code.chunks(4).map(|c| c.iter().rev().fold(0u128, |a, w| (a << 32) | *w as u128)).collect()
}

fn bits(i: u128, lo: u32, width: u32) -> u32 {
    ((i >> lo) & ((1u128 << width) - 1)) as u32
}

#[test]
fn every_vklayer_shader_compiles() {
    for name in ["layer.vert", "layer.frag", "point.vert", "quad.geom", "tri.vert", "loop.geom", "color.frag"] {
        let c = compile_with(&spirv(name), &binding).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(!c.code.is_empty(), "{name}: no code");
    }
}

/// An attribute load or store: (address, components, vertex register).
fn attrs(code: &[u32], opcode: u32) -> Vec<(u32, u32, u32)> {
    instrs(code).into_iter().filter(|i| bits(*i, 0, 12) == opcode).map(|i| {
        let vtx = if opcode == 0x321 { bits(i, 32, 8) } else { bits(i, 64, 8) };
        (bits(i, 40, 10), bits(i, 74, 2) + 1, vtx)
    }).collect()
}

/// OUT (NAK's opcode 0x124, form 1 - a register and RZ - so bits 11:0
/// read 0x324): (kind at 79:78, result register, handle register,
/// stream register).
fn outs(code: &[u32]) -> Vec<(u32, u32, u32, u32)> {
    instrs(code).into_iter().filter(|i| bits(*i, 0, 12) == 0x324)
        .map(|i| (bits(i, 78, 2), bits(i, 16, 8), bits(i, 24, 8), bits(i, 32, 8))).collect()
}

#[test]
fn a_vertex_shader_writes_the_layer_and_viewport_index() {
    let path = format!("{}/tests/glsl/viewport.vert.spv", env!("CARGO_MANIFEST_DIR"));
    let c = compile_with(&words(&std::fs::read(&path).unwrap()), &binding).unwrap();
    let h = &c.header;
    // OMAP_RT_ARRAY_INDEX 425 and OMAP_VIEWPORT_INDEX 426 (cla097sph.h),
    // not OMAP_PRIMITIVE_ID 424 or the point size 427; position 431:428.
    assert_eq!((field(h, 424, 1), field(h, 425, 1), field(h, 426, 1), field(h, 427, 1)), (0, 1, 1, 0));
    assert_eq!(field(h, 428, 4), 0xf);
    // The flat layer it passes on: generic word 0 (OMAP_GENERIC_VECTOR).
    assert_eq!(field(h, 432, 128), 1);
    // STORE_REQ_START is the layer's word (0x64 / 4), END generic word 0.
    assert_eq!((field(h, 140, 8), field(h, 152, 8)), (0x19, 0x20));
    assert!(c.writes_layer);
    // One word each at 0x64 and 0x68 - never a wider store from an
    // address that is not aligned to it (NAK's nak_nir_lower_vtg_io).
    let st = attrs(&c.code, 0x322);
    assert!(st.contains(&(0x64, 1, RZ)) && st.contains(&(0x68, 1, RZ)), "{st:x?}");
    for (addr, n, _) in &st {
        let most = if addr & 0xf == 0 { 4 } else if addr & 7 == 0 { 2 } else { 1 };
        assert!(*n <= most && (addr & 0xf) + 4 * n <= 16, "AST.{n} at {addr:#x}");
    }
}

#[test]
fn a_pixel_shader_reads_the_layer_flat() {
    let c = compile_with(&spirv("layer.frag"), &binding).unwrap();
    // IMAP_RT_ARRAY_INDEX, bit 185.
    assert_eq!(field(&c.header, 185, 1), 1);
    // IPA at 0x64, constant frequency (79:78 = 1), as NAK's load_fs_input.
    let ipa: Vec<(u32, u32)> = instrs(&c.code).into_iter().filter(|i| bits(*i, 0, 12) == 0x326)
        .map(|i| (bits(i, 64, 8) * 4, bits(i, 78, 2))).collect();
    assert!(ipa.contains(&(0x64, 1)), "{ipa:x?}");
    assert!(!c.writes_layer);
}

#[test]
fn the_point_to_quad_geometry_shader() {
    let c = compile_with(&spirv("quad.geom"), &binding).unwrap();
    assert_eq!(c.stage, Stage::Geometry);
    let h = &c.header;
    // SPH_TYPE 1 (VTG), VERSION 4, SHADER_TYPE 4 (geometry), SASS 1.
    assert_eq!((field(h, 0, 5), field(h, 5, 5), field(h, 10, 4), field(h, 17, 4)), (1, 4, 4, 1));
    // GS passthrough (24) and ISBE sharing (25, a vertex shader's) clear.
    assert_eq!((field(h, 24, 1), field(h, 25, 1)), (0, 0));
    // STREAM_OUT_MASK 31:28 stream 0, THREADS_PER_INPUT_PRIMITIVE 95:88
    // the two invocations, OUTPUT_TOPOLOGY 123:120 TRIANGLESTRIP (7),
    // MAX_OUTPUT_VERTEX_COUNT 139:128 four.
    assert_eq!((field(h, 28, 4), field(h, 88, 8), field(h, 120, 4), field(h, 128, 12)), (1, 2, 7, 4));
    // Reads the position (IMAP 191:188) and generic words 0 and 4-7.
    assert_eq!(field(h, 188, 4), 0xf);
    assert_eq!(field(h, 192, 128), 0xf1);
    // Writes the layer, the position and generic words 0-3.
    assert_eq!((field(h, 425, 1), field(h, 428, 4), field(h, 432, 128)), (1, 0xf, 0xf));
    assert!(c.writes_layer);
    let code = &c.code;
    // The prologue: S2R of INVOCATION_INFO (0x1d) and, for
    // gl_InvocationID, INVOCATION_ID (0x11) - S2R is 0x919, the register
    // at 79:72.
    let srs: Vec<u32> = instrs(code).into_iter().filter(|i| bits(*i, 0, 12) == 0x919).map(|i| bits(i, 72, 8)).collect();
    assert!(srs.contains(&0x1d) && srs.contains(&0x11), "{srs:x?}");
    // Every input read goes through a vertex handle from ISBERD.
    let isberd = instrs(code).into_iter().filter(|i| bits(*i, 0, 12) == 0x923).count();
    let ld = attrs(code, 0x321);
    assert!(isberd > 0 && ld.iter().all(|l| l.2 != RZ), "{ld:x?}");
    // Four EMITs, a CUT, and the final OUT with no result, last; each
    // OUT's stream RZ; each emit's stores at the handle it consumes.
    let o = outs(code);
    assert_eq!(o.iter().map(|x| x.0).collect::<Vec<_>>(), vec![1, 1, 1, 1, 2, 0], "{o:?}");
    assert!(o.iter().all(|x| x.3 == RZ));
    assert_eq!(o.last().unwrap().1, RZ);
    let st = attrs(code, 0x322);
    assert_eq!(st.len(), 12, "{st:x?}");
    assert!(st.iter().all(|s| s.2 != RZ));
}

#[test]
fn the_pass_through_geometry_shader_in_a_loop() {
    let c = compile_with(&spirv("loop.geom"), &binding).unwrap();
    let h = &c.header;
    assert_eq!((field(h, 10, 4), field(h, 88, 8), field(h, 120, 4), field(h, 128, 12)), (4, 1, 7, 3));
    // Reads gl_PrimitiveIDIn: IMAP_PRIMITIVE_ID 184, an ALD at 0x60 of
    // no vertex (NAK's load_primitive_id: vertex zero).
    assert_eq!(field(h, 184, 1), 1);
    assert!(attrs(&c.code, 0x321).contains(&(0x60, 1, RZ)));
    // A branch back (BRA 0x947), and one EMIT inside the loop.
    assert!(instrs(&c.code).iter().any(|i| bits(*i, 0, 12) == 0x947));
    let o = outs(&c.code);
    assert_eq!(o.iter().map(|x| x.0).collect::<Vec<_>>(), vec![1, 2, 0], "{o:?}");
}

/// The new encodings field by field against NAK's sm70_encode.rs: OUT
/// (encode_alu 0x124, the kind at 79:78), OUT final (dst RZ), ISBERD
/// (0x923, the index at 31:24, nothing else), and ALD and AST with a
/// vertex register (ALD's at 39:32, AST's at 71:64).
#[test]
fn geometry_encodings_match_nak() {
    use shader::encode::{encode, Deps, Instr, Op};
    let low = |op: Op| {
        let w = encode(&Instr { op, deps: Deps::default() });
        let i = (w[0] as u128) | ((w[1] as u128) << 32) | ((w[2] as u128) << 64) | (((w[3] & 0x1ff) as u128) << 96);
        // The guard predicate, 15:12, is PT (7) for all of them.
        assert_eq!(bits(i, 12, 4), 7);
        i & !(0xf << 12)
    };
    let out = low(Op::Out { dst: 8, handle: 1, cut: false });
    assert_eq!(out, 0x124 | 1 << 9 | 8 << 16 | 1 << 24 | 0xff << 32 | 1 << 78);
    let cut = low(Op::Out { dst: 3, handle: 9, cut: true });
    assert_eq!(cut, 0x124 | 1 << 9 | 3 << 16 | 9 << 24 | 0xff << 32 | 2 << 78);
    let fin = low(Op::OutFinal { handle: 5 });
    assert_eq!(fin, 0x124 | 1 << 9 | 0xff << 16 | 5 << 24 | 0xff << 32);
    let isb = low(Op::Isberd { dst: 4, src: 7 });
    assert_eq!(isb, 0x923 | 4 << 16 | 7 << 24);
    let ald = low(Op::ALd { dst: 2, addr: 0x70, comps: 4, output: false, vtx: 6 });
    assert_eq!(ald, 0x321 | 2 << 16 | 0xff << 24 | 6 << 32 | 0x70 << 40 | 3 << 74);
    let ast = low(Op::ASt { data: 4, addr: 0x64, comps: 1, vtx: 9 });
    assert_eq!(ast, 0x322 | 0xff << 24 | 4 << 32 | 0x64 << 40 | 9 << 64);
}

/// A vertex stream past 0 feeds transform feedback, which the driver
/// does not have: refused by name.
#[test]
fn a_second_vertex_stream_is_refused() {
    let mut w = spirv("loop.geom");
    // Rewrite OpEmitVertex (218, one word) as OpEmitStreamVertex of
    // constant 1 - the module's int 1 constant id, found by its value.
    let one = find_int_constant(&w, 1).expect("an int constant 1");
    let at = (5..w.len()).find(|&i| w[i] == (1 << 16 | 218)).expect("OpEmitVertex");
    w[at] = 2 << 16 | 220;
    w.insert(at + 1, one);
    let e = compile_with(&w, &binding).err().expect("refused");
    assert!(e.contains("stream other than 0"), "{e}");
}

fn find_int_constant(w: &[u32], value: u32) -> Option<u32> {
    let mut i = 5;
    while i < w.len() {
        let (n, op) = ((w[i] >> 16) as usize, w[i] & 0xffff);
        if op == 43 && n == 4 && w[i + 3] == value {
            return Some(w[i + 2]);
        }
        i += n.max(1);
    }
    None
}

/// A block of the shader's own varyings is refused, not read as the
/// position (its members have no BuiltIn): glslang's `in VS_OUT { ... }
/// gs_in[]` in a geometry shader.
#[test]
fn a_user_interface_block_is_refused() {
    let path = format!("{}/tests/glsl/block.geom.spv", env!("CARGO_MANIFEST_DIR"));
    let e = compile_with(&words(&std::fs::read(&path).unwrap()), &binding).err().expect("refused");
    assert!(e.contains("no BuiltIn"), "{e}");
}

/// gl_Position.y written alone lands in y (a second access-chain index).
#[test]
fn one_component_of_the_position() {
    let path = format!("{}/tests/glsl/flip.vert.spv", env!("CARGO_MANIFEST_DIR"));
    let c = compile_with(&words(&std::fs::read(&path).unwrap()), &binding).unwrap();
    // The input loaded into Rd..Rd+3, its second word (y) negated in
    // place - FADD Rd+1 = -Rd+1 + RZ - and all four stored from Rd: x
    // stays x.
    let all = instrs(&c.code);
    let ld = all.iter().find(|i| bits(**i, 0, 12) == 0x321).expect("ALD");
    let d = bits(*ld, 16, 8);
    let neg_y = all.iter().any(|i| bits(*i, 0, 12) == 0x421 && bits(*i, 16, 8) == d + 1 && bits(*i, 24, 8) == d + 1);
    assert!(neg_y, "no FADD negating y in place");
    // And nothing else negated: before, the chain's second index was
    // dropped and all four words were negated and stored.
    assert_eq!(all.iter().filter(|i| bits(**i, 0, 12) == 0x421).count(), 1);
    let st = all.iter().find(|i| bits(**i, 0, 12) == 0x322).expect("AST");
    assert_eq!((bits(*st, 40, 10), bits(*st, 74, 2) + 1, bits(*st, 32, 8)), (0x70, 4, d));
    assert_eq!(field(&c.header, 428, 4), 0xf);
}

#[test]
#[ignore]
fn dump() {
    for name in ["layer.vert", "quad.geom", "loop.geom"] {
        let c = compile_with(&spirv(name), &binding).unwrap();
        println!("== {name} regs {} header {:08x?}", c.registers, c.header);
        for i in instrs(&c.code) {
            println!("{:03x} d{:3} a{:3} b{:3} c{:3} 40:{:3x} 74:{} 78:{}  {:032x}", bits(i, 0, 12), bits(i, 16, 8), bits(i, 24, 8), bits(i, 32, 8), bits(i, 64, 8), bits(i, 40, 10), bits(i, 74, 2), bits(i, 78, 2), i);
        }
    }
}
