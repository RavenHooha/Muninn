//! VKSYNC's shaders (userland/vksync/shaders, built with glslang 16.7.0)
//! compile: the cell shader reads InstanceIndex and DrawIndex from the
//! driver's draw-parameter constant buffer - which an indirect draw's
//! fragment fills - and the compute shaders count and write indirect
//! arguments. VKSYNC runs them on the card and checks the values.

use shader::{compile_with, Kind};

fn words(bytes: &[u8]) -> Vec<u32> {
    bytes.chunks(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
}

fn binding(set: u32, binding: u32, kind: Kind) -> Option<(u8, u16)> {
    match kind {
        Kind::Texture => Some(((1 + set) as u8, (4 * binding) as u16)),
        Kind::Storage => Some(((1 + set) as u8, (64 + 16 * binding) as u16)),
        Kind::Push => Some((0, 0)),
        _ => None,
    }
}

fn spirv(name: &str) -> Vec<u32> {
    let path = format!("{}/../vksync/shaders/{name}.spv", env!("CARGO_MANIFEST_DIR"));
    words(&std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}")))
}

#[test]
fn every_vksync_shader_compiles() {
    for name in ["cell.vert", "cell.frag", "count.comp", "args.comp"] {
        let c = compile_with(&spirv(name), &binding).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(!c.code.is_empty(), "{name}: no code");
    }
}

/// The cell shader's draw parameters: base instance (byte 4) and draw
/// index (byte 8) are loaded from constant buffer 16, as the driver's
/// `draw_params` and an indirect fragment write them.
#[test]
fn the_cell_shader_reads_base_instance_and_draw_index() {
    let c = compile_with(&spirv("cell.vert"), &binding).unwrap();
    // LDC: opcode 0xb82 in bits 11:0, the constant buffer in 58:54, the
    // byte offset in 53:38 (NAK's sm70 encoding, as tests/compile.rs reads).
    let ldc: Vec<(u32, u32)> = c.code.chunks(4).filter(|i| i[0] & 0xfff == 0xb82).map(|i| {
        let w = (i[1] as u64) | ((i[2] as u64) << 32);
        (((w >> 22) & 0x1f) as u32, ((w >> 6) & 0xffff) as u32)
    }).collect();
    assert!(ldc.contains(&(16, 4)), "base instance not read: {ldc:x?}");
    assert!(ldc.contains(&(16, 8)), "draw index not read: {ldc:x?}");
}
