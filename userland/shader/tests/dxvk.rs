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
    }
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
