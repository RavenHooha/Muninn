//! The SPIR-V DXVK made of a lit, textured, alpha-tested mesh
//! (tools/dxvkdump/lit.hlsl), captured on Windows 2026-12-22 under
//! DXVK 3.2.1 with descriptor heaps and buffers off - the path a driver
//! without them gets. What each shader needs that the compiler does not
//! yet do is the work list toward DXVK; this test says how far each
//! gets, and fails only if one that compiled stops compiling.

use shader::{compile_with, Kind};

fn words(bytes: &[u8]) -> Vec<u32> {
    bytes.chunks(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
}

/// DXVK's layout as a pipeline would give it: every binding exists,
/// uniform buffers at slots from 5, textures' words in set s at 4 * b.
fn any_binding(set: u32, binding: u32, kind: Kind) -> Option<(u8, u16)> {
    match kind {
        Kind::Texture => Some(((1 + set) as u8, (4 * binding) as u16)),
        Kind::Uniform => Some(((5 + binding) as u8, 0)),
        Kind::Push => Some((0, 0)),
    }
}

fn show(words: &[u32]) -> String {
    words.chunks(4).map(|c| c.iter().map(|w| format!("{w:08x}")).collect::<Vec<_>>().join(" "))
        .collect::<Vec<_>>().join("\n    ")
}

/// plain.hlsl: a texture sample times a tint, no branches - a sampler
/// from DXVK's heap by a 16-bit push-constant index, an image alone.
#[test]
fn dxvk_plain_shaders_compile() {
    let vs = words(include_bytes!("../../../tools/dxvkdump/capture-2026-12-22/plain.vs.spv"));
    let fs = words(include_bytes!("../../../tools/dxvkdump/capture-2026-12-22/plain.fs.spv"));
    let v = compile_with(&vs, &any_binding).unwrap();
    let f = compile_with(&fs, &any_binding).unwrap();
    println!("plain.vs: {} instructions\nplain.fs:\n    {}", v.code.len() / 4, show(&f.code));
    let ops: Vec<u32> = f.code.chunks(4).map(|i| i[0] & 0xfff).collect();
    // The push constant's 16-bit index, the image word, the sampler
    // word at a register offset, the handle, a bindless TEX.
    assert!(f.code.chunks(4).any(|i| i[0] & 0xfff == 0xb82 && (i[2] >> 9) & 7 == 2), "LDC.U16");
    assert!(ops.contains(&0x361), "bindless TEX");
    assert!(ops.iter().any(|o| o & 0x1ff == 0x024), "IMAD");
    // The coordinate pair's second register is read by the TEX too:
    // the move into it is four cycles or more before (ALU to TEX).
    let tex = ops.iter().position(|o| *o == 0x361).unwrap();
    let delay = |i: usize| (f.code[4 * i + 3] >> 9) & 0xf;
    assert!(delay(tex - 1) >= 4, "move into the pair's second register stalls {}", delay(tex - 1));
}

#[test]
fn dxvk_vertex_shader_compiles() {
    let spirv = words(include_bytes!("../../../tools/dxvkdump/capture-2026-12-22/lit.vs.spv"));
    let c = compile_with(&spirv, &any_binding).unwrap();
    println!("lit.vs: {} instructions", c.code.len() / 4);
}

#[test]
fn dxvk_pixel_shader_progress() {
    let spirv = words(include_bytes!("../../../tools/dxvkdump/capture-2026-12-22/lit.fs.spv"));
    match compile_with(&spirv, &any_binding) {
        Ok(c) => println!("lit.fs: compiled, {} instructions", c.code.len() / 4),
        Err(e) => println!("lit.fs: {e}"),
    }
}

#[test]
fn dxvk_vertex_shader_shape() {
    let spirv = words(include_bytes!("../../../tools/dxvkdump/capture-2026-12-22/lit.vs.spv"));
    let c = compile_with(&spirv, &any_binding).unwrap();
    let mut counts = std::collections::BTreeMap::new();
    for i in c.code.chunks(4) {
        *counts.entry(match i[0] & 0xfff {
            0xb82 => "ldc", 0x321 => "ald", 0x322 => "ast", 0x94d => "exit",
            x if x & 0x1ff == 0x020 => "fmul", x if x & 0x1ff == 0x021 => "fadd",
            x if x & 0x1ff == 0x023 => "ffma", x if x & 0x1ff == 0x002 => "mov",
            _ => "other",
        }).or_insert(0) += 1;
    }
    println!("lit.vs: {counts:?}");
    assert_eq!(counts.get("other"), None);
}
