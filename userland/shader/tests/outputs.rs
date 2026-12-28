//! A pixel shader's colour outputs: which register each target's
//! components leave in, the header's OMAP_TARGET bits, and the second
//! colour of a dual-source blend. Shaders in tests/glsl, built with
//! glslang 16.7.0. The rule is NAK's (from_nir.rs, copy_fs_outputs_nv):
//! every target with any component written takes the next four
//! registers in target order; one with none takes none. Location 0
//! index 1 is target 1 (nak_fs_out_addr). OMAP_TARGET is bits 607:576
//! of the header, four a target (clc797sph.h's SPHV4 T2 layout,
//! cla097sph.h's SPHV3_T2_OMAP_TARGET0_R at 576).
//!
//! The expected registers are worked out from the rule by hand and
//! checked by running the code (constant outputs compile to moves and
//! EXIT, which `run` executes) - not read off our own output.

use shader::{compile_with, Kind};

fn words(bytes: &[u8]) -> Vec<u32> {
    bytes.chunks(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
}

fn binding(_set: u32, _binding: u32, _kind: Kind) -> Option<(u8, u16)> {
    None
}

fn spirv(name: &str) -> Vec<u32> {
    let path = format!("{}/tests/glsl/{name}.spv", env!("CARGO_MANIFEST_DIR"));
    words(&std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}")))
}

/// OMAP_TARGET: header bits 607:576.
fn omap(h: &[u32; 32]) -> u32 {
    h[576 / 32]
}

/// Code that is only register moves and EXIT, run: every register at
/// EXIT (MOV 0x202 register, 0x802 immediate; RZ is 255). Anything else
/// fails the test - constant outputs need nothing else.
fn run(code: &[u32]) -> [u32; 256] {
    let mut r = [0xbad0_bad0u32; 256];
    for i in code.chunks(4) {
        r[255] = 0;
        match i[0] & 0xfff {
            0x94d => return r,
            0x202 => r[((i[0] >> 16) & 0xff) as usize] = r[(i[1] & 0xff) as usize],
            0x802 => r[((i[0] >> 16) & 0xff) as usize] = i[1],
            other => panic!("not a move: {other:#x}"),
        }
    }
    panic!("no EXIT");
}

fn f(x: f32) -> u32 {
    x.to_bits()
}

/// Four targets of four kinds (vec4, vec4, vec3, uint): sixteen
/// registers in order, the vec3's fourth left alone, OMAP 0x1777f...
/// precisely: targets 0 and 1 all four (0xff), target 2 RGB (0x700),
/// target 3 R alone (0x1000).
#[test]
fn four_targets_take_sixteen_registers_in_order() {
    let c = compile_with(&spirv("mrt.frag"), &binding).unwrap();
    assert_eq!(omap(&c.header), 0x0000_17ff);
    assert_eq!(c.color_outputs, 0x0000_17ff);
    let r = run(&c.code);
    assert_eq!(&r[0..4], &[f(0.25), f(0.5), f(0.75), f(1.0)]);
    assert_eq!(&r[4..8], &[f(-1.5), f(2.0), f(0.125), f(8.0)]);
    assert_eq!(&r[8..11], &[f(3.0), f(0.5), f(0.0625)]);
    assert_eq!(r[12], 0xdead_beef);
    assert!(c.registers >= 13);
}

/// Locations 0 and 2: location 2 is R4..R7, not R8..R11 - target 1
/// writes nothing and so takes no registers.
#[test]
fn a_target_with_no_output_takes_no_registers() {
    let c = compile_with(&spirv("gap.frag"), &binding).unwrap();
    assert_eq!(omap(&c.header), 0x0000_0f0f);
    let r = run(&c.code);
    assert_eq!(&r[0..8], &[f(1.0), f(2.0), f(3.0), f(4.0), f(5.0), f(6.0), f(7.0), f(8.0)]);
    // Nothing was put in R8..R11.
    assert!(r[8..12].iter().all(|&x| x == 0xbad0_bad0));
}

/// Location 2 alone, two components: R0 and R1, OMAP bits 8 and 9.
#[test]
fn location_two_alone_is_the_first_registers() {
    let c = compile_with(&spirv("only2.frag"), &binding).unwrap();
    assert_eq!(omap(&c.header), 0x0000_0300);
    assert_eq!(c.color_outputs, 0x300);
    let r = run(&c.code);
    assert_eq!(&r[0..2], &[f(9.0), f(10.0)]);
}

/// Location 0 index 1 is target 1: its colour in R4..R7, OMAP 0xff.
#[test]
fn the_second_colour_of_location_zero_is_target_one() {
    let c = compile_with(&spirv("dual.frag"), &binding).unwrap();
    assert_eq!(omap(&c.header), 0x0000_00ff);
    assert_eq!(c.color_outputs, 0xff);
    let r = run(&c.code);
    assert_eq!(&r[0..4], &[f(0.5), f(0.25), f(1.0), f(0.75)]);
    assert_eq!(&r[4..8], &[f(0.125), f(1.0), f(0.5), f(0.0)]);
}

/// Location 1 beside location 0 index 1 would be two outputs in one
/// target: refused by name.
#[test]
fn location_one_beside_a_second_colour_is_refused() {
    let e = compile_with(&spirv("clash.frag"), &binding).err().expect("refused");
    assert!(e.contains("location 0 index 1"), "{e}");
}

/// The rule itself, on keys (4 * target + component).
#[test]
fn the_register_rule() {
    use shader::compile::output_register;
    // Targets 1 and 3: 1 is R0.., 3 is R4...
    let keys = [4, 5, 12, 15];
    assert_eq!([4, 5, 12, 15].map(|k| output_register(&keys, k)), [0, 1, 4, 7]);
    // Every target: 4 * target + component.
    let all: Vec<u16> = (0..32).collect();
    for k in 0..32u16 {
        assert_eq!(output_register(&all, k), k as u8);
    }
}

fn vkblend(name: &str) -> Vec<u32> {
    let path = format!("{}/../vkblend/shaders/{name}.spv", env!("CARGO_MANIFEST_DIR"));
    words(&std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}")))
}

/// VKPRESS's shaders (userland/vkpress/shaders) compile here before the
/// program is built: the one that writes no colour and the one that
/// writes only a depth say they have no colour target.
#[test]
fn every_vkpress_shader_compiles_with_its_targets() {
    let bind = |_: u32, _: u32, kind: Kind| match kind {
        Kind::Push => Some((0, 0)),
        Kind::Texture => Some((0, 128)),
        _ => None,
    };
    for (name, targets) in [("full.vert", None), ("paint.frag", Some(0xf)), ("fetch.frag", Some(0xf)),
                            ("deep.frag", Some(0)), ("none.frag", Some(0))] {
        let path = format!("{}/../vkpress/shaders/{name}.spv", env!("CARGO_MANIFEST_DIR"));
        let w = words(&std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}")));
        let c = compile_with(&w, &bind).unwrap_or_else(|e| panic!("{name}: {e}"));
        if let Some(targets) = targets {
            assert_eq!(c.color_outputs, targets, "{name}");
        }
    }
}

/// And its compute shaders: a store to each shape of image, and a fetch
/// of each into a storage buffer.
#[test]
fn every_vkpress_compute_shader_compiles() {
    let bind = |_: u32, binding: u32, kind: Kind| match kind {
        Kind::Push => Some((0, 0)),
        Kind::Texture => Some((1, (4 * binding) as u16)),
        Kind::Storage => Some((1, (64 + 16 * binding) as u16)),
        _ => None,
    };
    for name in ["store3", "store2", "load3", "load2"] {
        let path = format!("{}/../vkpress/shaders/{name}.comp.spv", env!("CARGO_MANIFEST_DIR"));
        let w = words(&std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}")));
        compile_with(&w, &bind).unwrap_or_else(|e| panic!("{name}: {e}"));
    }
}

/// VKBLEND's shaders (userland/vkblend/shaders) compile here before the
/// program is built, and their pixel shaders say in their headers the
/// targets the cases rely on: four (the fourth an integer's one word),
/// one, location 0's two colours, locations 0 and 2, and the layered
/// pair - with the push constants as slot 0.
#[test]
fn every_vkblend_shader_compiles_with_its_targets() {
    let push = |_: u32, _: u32, kind: Kind| match kind {
        Kind::Push => Some((0, 0)),
        _ => None,
    };
    for name in ["tri.vert", "layer.vert"] {
        compile_with(&vkblend(name), &push).unwrap_or_else(|e| panic!("{name}: {e}"));
    }
    for (name, targets) in [("mrt.frag", 0x1fff), ("one.frag", 0xf), ("dual.frag", 0xff), ("gap.frag", 0xf0f),
                            ("layer.frag", 0x1f)] {
        let c = compile_with(&vkblend(name), &push).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(omap(&c.header), targets, "{name}");
        assert_eq!(c.color_outputs, targets, "{name}");
    }
}
