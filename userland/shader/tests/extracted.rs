//! Every SPIR-V module found in a directory named by SPV_DIR, compiled,
//! with what stops each one. For DXVK's own built-in shaders, pulled out
//! of its DLLs: the list of what the compiler still lacks. Ignored by
//! default because the directory is not part of the repository.

use shader::{compile_specialized, compile_with, Kind};

fn any_binding(set: u32, binding: u32, kind: Kind) -> Option<(u8, u16)> {
    match kind {
        Kind::Texture => Some(((1 + set) as u8, (4 * binding) as u16)),
        Kind::Uniform => Some(((5 + binding) as u8, 0)),
        Kind::Push => Some((0, 0)),
        Kind::Storage => Some(((1 + set) as u8, (16 * binding) as u16)),
        Kind::DynamicOffset | Kind::UniformMemory => None,
    }
}

/// DXVK's presenter (dxvk_present_frag, the copy without scaling), as
/// extracted from d3d11.dll, by file name.
const PRESENT_FRAG: &str = "d3d11.dll_00666340_3914.spv";

/// VK_COLOR_SPACE_PASS_THROUGH_EXT, which DXVK's swapchain blitter
/// gives both colour spaces when source and destination already agree
/// (one sample, no HUD, no software cursor).
const PASS_THROUGH: u64 = 1000104013;

/// The presenter's specialization constants as dxvk_swapchain_blitter.cpp
/// sets them: 0 samples, 1 gamma bound, 2 source colour space, 3 source
/// is sRGB, 4 destination colour space, 5 destination is sRGB, 6 HUD,
/// 7 software cursor. Colour space 0 is sRGB non-linear.
fn present_variants() -> Vec<(&'static str, Vec<(u32, u64)>)> {
    let pass = |src_srgb: u64, gamma: u64| vec![
        (0, 1), (1, gamma), (2, PASS_THROUGH), (3, src_srgb), (4, PASS_THROUGH), (5, 0), (6, 0), (7, 0),
    ];
    let srgb = |dst_srgb: u64, hud: u64, cursor: u64| vec![
        (0, 1), (1, 0), (2, 0), (3, 0), (4, 0), (5, dst_srgb), (6, hud), (7, cursor),
    ];
    vec![
        ("the module's defaults", vec![]),
        ("pass-through, UNORM back buffer (Muninn's ordinary case)", pass(0, 0)),
        ("pass-through, sRGB back buffer", pass(1, 0)),
        ("pass-through, gamma ramp", pass(0, 1)),
        ("sRGB, HUD", srgb(0, 1, 0)),
        ("sRGB, software cursor", srgb(0, 0, 1)),
        ("sRGB, HUD and cursor", srgb(0, 1, 1)),
        ("sRGB to an sRGB swapchain, HUD and cursor", srgb(1, 1, 1)),
    ]
}

#[test]
#[ignore]
fn every_extracted_module() {
    let Ok(dir) = std::env::var("SPV_DIR") else { return };
    let mut names: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path()).collect();
    names.sort();
    let (mut ok, mut bad) = (0, 0);
    for p in names {
        let b = std::fs::read(&p).unwrap();
        let w: Vec<u32> = b.chunks(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
        let name = p.file_name().unwrap().to_string_lossy().to_string();
        match std::panic::catch_unwind(|| compile_with(&w, &any_binding)) {
            Ok(Ok(c)) => { ok += 1; println!("ok    {name}: {} instructions", c.code.len() / 4) }
            Ok(Err(e)) => { bad += 1; println!("FAIL  {name}: {e:?}") }
            Err(_) => { bad += 1; println!("PANIC {name}") }
        }
        if name == PRESENT_FRAG {
            for (what, spec) in present_variants() {
                match std::panic::catch_unwind(|| compile_specialized(&w, &any_binding, &spec)) {
                    Ok(Ok(c)) => println!("        {what}: {} instructions, {} registers", c.code.len() / 4, c.registers),
                    Ok(Err(e)) => { bad += 1; println!("FAIL    {what}: {e:?}") }
                    Err(_) => { bad += 1; println!("PANIC   {what}") }
                }
            }
        }
    }
    println!("{ok} compiled, {bad} did not");
}
