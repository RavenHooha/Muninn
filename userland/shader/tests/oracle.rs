//! NAK's final assembly for shaders captured on this card, written in
//! our machine form, must encode to exactly NAK's words - and the headers
//! to exactly NAK's headers. Every number here is copied from
//! tools/tridump/capture-2026-12-21/tridump.stderr.log.

use shader::encode::{encode, encode_all, Deps, Freq, Instr, Loc, MuFu, Op, Round, Src, TexDim, TexOp};
use shader::sph::{Header, PixelImap, Stage};

fn d(delay: u8, wr: Option<u8>, rd: Option<u8>, wait: u8) -> Deps {
    Deps { delay, yld: false, wr, rd, wait, reuse: 0 }
}

fn check(name: &str, got: &[u32], want: &[u32]) {
    if got != want {
        let show = |w: &[u32]| w.iter().map(|x| format!("{x:08x}")).collect::<Vec<_>>().join(" ");
        panic!("{name}:\n  got  {}\n  want {}", show(got), show(want));
    }
}

#[test]
fn tri_vert() {
    // r0..3 = ald a[0x80]       // delay=1 wr:0
    // r3    = mov 0x3f800000    // delay=5
    //         ast a[0x70] r0..4 // delay=2 wt=000001 rd:0
    //         exit              // delay=1 wt=000001
    let code = [
        Instr { op: Op::ALd { dst: 0, addr: 0x80, comps: 3, output: false, vtx: 255 }, deps: d(1, Some(0), None, 0) },
        Instr { op: Op::Mov { dst: 3, src: Src::Imm(0x3f80_0000) }, deps: d(5, None, None, 0) },
        Instr { op: Op::ASt { data: 0, addr: 0x70, comps: 4, vtx: 255 }, deps: d(2, None, Some(0), 1) },
        Instr { op: Op::Exit, deps: d(1, None, None, 1) },
    ];
    check("tri.vert code", &encode_all(&code), &[
        0xff007321, 0x000080ff, 0x00000800, 0x000e0200, 0x00037802, 0x3f800000, 0x00000f00, 0x000fca00,
        0xff007322, 0x00007000, 0x00000cff, 0x0011c400, 0x0000794d, 0x00000000, 0x03800000, 0x001fc200,
    ]);

    let mut h = Header::new(Stage::Vertex);
    h.set_vertex_inputs(0x7);
    h.set_writes_position(0xf);
    h.set_store_range(28, 31);
    let mut want = [0u32; 32];
    want[0] = 0x02020481;
    want[4] = 0x1f01c000;
    want[6] = 0x00000007;
    want[13] = 0x0000f000;
    check("tri.vert header", &h.words, &want);
}

#[test]
fn tri_frag() {
    // ur0 = mov 0x3f800000 // delay=2
    // r3  = mov ur0        // delay=1
    // r2  = mov rZ         // delay=1
    // r1  = mov rZ         // delay=1
    // r0  = mov ur0        // delay=1
    //       exit           // delay=1
    let code = [
        Instr { op: Op::UMov { dst: 0, src: Src::Imm(0x3f80_0000) }, deps: d(2, None, None, 0) },
        Instr { op: Op::Mov { dst: 3, src: Src::UR(0) }, deps: d(1, None, None, 0) },
        Instr { op: Op::Mov { dst: 2, src: Src::Zero }, deps: d(1, None, None, 0) },
        Instr { op: Op::Mov { dst: 1, src: Src::Zero }, deps: d(1, None, None, 0) },
        Instr { op: Op::Mov { dst: 0, src: Src::UR(0) }, deps: d(1, None, None, 0) },
        Instr { op: Op::Exit, deps: d(1, None, None, 0) },
    ];
    check("tri.frag code", &encode_all(&code), &[
        0x00007882, 0x3f800000, 0x00000000, 0x000fc400, 0x00037c02, 0x00000000, 0x08000f00, 0x000fc200,
        0x00027202, 0x000000ff, 0x00000f00, 0x000fc200, 0x00017202, 0x000000ff, 0x00000f00, 0x000fc200,
        0x00007c02, 0x00000000, 0x08000f00, 0x000fc200, 0x0000794d, 0x00000000, 0x03800000, 0x000fc200,
    ]);

    let mut h = Header::new(Stage::Fragment);
    h.set_system_values_in_ab(0x8000_0000);
    h.set_pixel_outputs(0xf);
    let mut want = [0u32; 32];
    want[0] = 0x00025482;
    want[5] = 0x80000000;
    want[18] = 0x0000000f;
    check("tri.frag header", &h.words, &want);
}

#[test]
fn quad_vert() {
    // r0..2 = ald a[0x80]       // delay=1 wr:0
    // r2..4 = ald a[0x90]       // delay=2 wr:1
    //         ast a[0x80] r2..4 // delay=2 wt=000010 rd:1
    // r2    = mov rZ            // delay=1 wt=000010
    // r3    = mov 0x3f800000    // delay=5
    //         ast a[0x70] r0..4 // delay=2 wt=000001 rd:0
    //         exit              // delay=1 wt=000001
    let code = [
        Instr { op: Op::ALd { dst: 0, addr: 0x80, comps: 2, output: false, vtx: 255 }, deps: d(1, Some(0), None, 0) },
        Instr { op: Op::ALd { dst: 2, addr: 0x90, comps: 2, output: false, vtx: 255 }, deps: d(2, Some(1), None, 0) },
        Instr { op: Op::ASt { data: 2, addr: 0x80, comps: 2, vtx: 255 }, deps: d(2, None, Some(1), 0b10) },
        Instr { op: Op::Mov { dst: 2, src: Src::Zero }, deps: d(1, None, None, 0b10) },
        Instr { op: Op::Mov { dst: 3, src: Src::Imm(0x3f80_0000) }, deps: d(5, None, None, 0) },
        Instr { op: Op::ASt { data: 0, addr: 0x70, comps: 4, vtx: 255 }, deps: d(2, None, Some(0), 1) },
        Instr { op: Op::Exit, deps: d(1, None, None, 1) },
    ];
    check("quad.vert code", &encode_all(&code), &[
        0xff007321, 0x000080ff, 0x00000400, 0x000e0200, 0xff027321, 0x000090ff, 0x00000400, 0x000e4400,
        0xff007322, 0x00008002, 0x000004ff, 0x0023c400, 0x00027202, 0x000000ff, 0x00000f00, 0x002fc200,
        0x00037802, 0x3f800000, 0x00000f00, 0x000fca00, 0xff007322, 0x00007000, 0x00000cff, 0x0011c400,
        0x0000794d, 0x00000000, 0x03800000, 0x001fc200,
    ]);

    let mut h = Header::new(Stage::Vertex);
    h.set_vertex_inputs(0x33);
    h.set_writes_position(0xf);
    h.set_vertex_outputs(0x3);
    h.set_store_range(28, 33);
    let mut want = [0u32; 32];
    want[0] = 0x02020481;
    want[4] = 0x2101c000;
    want[6] = 0x00000033;
    want[13] = 0x0003f000;
    check("quad.vert header", &h.words, &want);
}

#[test]
fn quad_frag_interpolation() {
    // The first six of quad.frag: three interpolations, a reciprocal,
    // two multiplies. (Its texture fetch comes with textures.)
    // r0 = ipa.pass a[0x7c] rZ          // delay=1 wr:0
    // r1 = ipa.pass a[0x80] rZ          // delay=1 wr:1
    // r2 = ipa.pass a[0x84] rZ          // delay=1 wr:2
    // r0 = mufu.rcp.f32 r0              // delay=2 wt=000001 wr:0
    // r1 = fmul.rz.ftz r1 r0            // delay=1 wt=000011
    // r0 = fmul.rz.ftz r2 r0            // delay=4 wt=000100
    let code = [
        Instr { op: Op::Ipa { dst: 0, addr: 0x7c, freq: Freq::Pass, loc: Loc::Default, offset: 255 }, deps: d(1, Some(0), None, 0) },
        Instr { op: Op::Ipa { dst: 1, addr: 0x80, freq: Freq::Pass, loc: Loc::Default, offset: 255 }, deps: d(1, Some(1), None, 0) },
        Instr { op: Op::Ipa { dst: 2, addr: 0x84, freq: Freq::Pass, loc: Loc::Default, offset: 255 }, deps: d(1, Some(2), None, 0) },
        Instr { op: Op::MuFu { dst: 0, op: MuFu::Rcp, src: Src::R(0) }, deps: d(2, Some(0), None, 1) },
        Instr { op: Op::FMul { dst: 1, a: Src::R(1), b: Src::R(0), rnd: Round::Zero, ftz: true }, deps: d(1, None, None, 0b11) },
        Instr { op: Op::FMul { dst: 0, a: Src::R(2), b: Src::R(0), rnd: Round::Zero, ftz: true }, deps: d(4, None, None, 0b100) },
    ];
    check("quad.frag interpolation", &encode_all(&code), &[
        0x00007326, 0x000000ff, 0x000e001f, 0x000e0200, 0x00017326, 0x000000ff, 0x000e0020, 0x000e4200,
        0x00027326, 0x000000ff, 0x000e0021, 0x000e8200, 0x00007308, 0x00000000, 0x00001000, 0x001e0400,
        0x01017220, 0x00000000, 0x0041c0ff, 0x003fc200, 0x02007220, 0x00000000, 0x0041c0ff, 0x004fc800,
    ]);

    let mut h = Header::new(Stage::Fragment);
    h.set_system_values_in_ab(0x8000_0000);
    h.set_pixel_input(0, PixelImap::Perspective);
    h.set_pixel_input(1, PixelImap::Perspective);
    h.set_pixel_outputs(0xf);
    let mut want = [0u32; 32];
    want[0] = 0x00025482;
    want[5] = 0x80000000;
    want[6] = 0x0000000a;
    want[18] = 0x0000000f;
    check("quad.frag header", &h.words, &want);
}

/// An immediate in the second source keeps its sign: bit 63 is the
/// immediate's own top bit there, not a negation flag.
#[test]
fn a_negative_immediate_stays_negative() {
    let i = Instr {
        op: Op::Mov { dst: 3, src: Src::Imm(0xbf80_0000) },
        deps: Deps { delay: 1, yld: false, wr: None, rd: None, wait: 0, reuse: 0 },
    };
    assert_eq!(encode(&i)[1], 0xbf80_0000);
    let i = Instr {
        op: Op::FMul { dst: 0, a: Src::R(1), b: Src::Imm(0xc000_0000), rnd: Round::NearestEven, ftz: false },
        deps: Deps { delay: 1, yld: false, wr: None, rd: None, wait: 0, reuse: 0 },
    };
    assert_eq!(encode(&i)[1], 0xc000_0000);
}

/// The TEX of the captured quad.frag (NAK, 2026-12-21; the bytes are in
/// nvpush's QUAD_FRAGMENT): `tex.2d.scr.nodep r4..5 r2..3, c[1][0], r1 r0`.
#[test]
fn quad_frag_tex() {
    let i = Instr {
        op: Op::Tex {
            op: TexOp::Tex, dst0: 4, dst1: 2, src0: 1, src1: 0, n0: 1, n1: 1, cb: 1, offset: 0,
            dim: TexDim::D2, mask: 0xf, scalar: true, nodep: true, bindless: false, lod_mode: 0, dc: false,
            aoffi: false,
        },
        deps: Deps { delay: 2, yld: false, wr: Some(0), rd: None, wait: 0, reuse: 0 },
    };
    assert_eq!(encode(&i), [0x01047b60, 0x30400000, 0x041e0f02, 0x000e0400]);
}

/// A TLD NVK compiled for one of its own copy shaders, captured on this
/// card (tools/tridump/capture-2026-12-21/tridump.stderr.log, the compute
/// shader with `tld.a2d.lz.scr.rgba c[0x1][0x0] r12..14 r2`, its encoded
/// words): a fetch from a 2D array at level zero, the handle a constant
/// buffer word, the scalar form - src0 the pair [layer, x], src1 [y].
#[test]
fn nvk_copy_shader_tld() {
    let i = Instr {
        op: Op::Tex {
            op: TexOp::Tld, dst0: 10, dst1: 8, src0: 12, src1: 2, n0: 2, n1: 1, cb: 1, offset: 0,
            dim: TexDim::Array2, mask: 0xf, scalar: true, nodep: false, bindless: false, lod_mode: 1, dc: false,
            aoffi: false,
        },
        deps: Deps { delay: 2, yld: false, wr: Some(0), rd: None, wait: 0, reuse: 0 },
    };
    assert_eq!(encode(&i), [0x0c0a7b66, 0xb0400002, 0x009e0f08, 0x000e0400]);
}
