//! The bit layouts of SEL, IMNMX and PLOP3, each expected word built
//! field by field from where Mesa's NAK encoder puts the field
//! (src/nouveau/compiler/nak/sm70_encode.rs: OpSel, OpIMnMx, OpPLop3,
//! and encode_alu_base for the shared source slots), independently of
//! our own `alu` helper. No NAK capture contains these instructions, so
//! this is the check that the encoder writes what NAK writes.

use shader::encode::{encode, Deps, Instr, Op, Src, TexDim, TexOp};

/// 128 bits from (low bit, width, value) fields, plus the scheduling
/// every test here leaves empty: no stall, no scoreboards (7 = none).
fn word(fields: &[(usize, usize, u64)]) -> [u32; 4] {
    let mut w = [0u32; 4];
    let mut put = |lo: usize, width: usize, v: u64| {
        for i in 0..width {
            if (v >> i) & 1 == 1 {
                w[(lo + i) / 32] |= 1 << ((lo + i) % 32);
            }
        }
    };
    for &(lo, width, v) in fields {
        put(lo, width, v);
    }
    put(110, 3, 7); // write scoreboard: none
    put(113, 3, 7); // read scoreboard: none
    w
}

fn op(o: Op) -> [u32; 4] {
    encode(&Instr { op: o, deps: Deps::default() })
}

const PT: u64 = 7;

#[test]
fn sel_with_a_register_and_with_an_immediate() {
    // SEL R3, R1, R9, P2: encode_alu(0x007, dst, src0, src1, None) -
    // opcode 8:0, form 1 (register b) at 11:9, dst 23:16, src0 31:24,
    // src1 39:32 - then set_pred_src(87..90, 90, cond).
    assert_eq!(
        op(Op::Sel { dst: 3, a: Src::R(1), b: Src::R(9), cond: (2, false) }),
        word(&[(0, 9, 0x007), (9, 3, 1), (12, 3, PT), (16, 8, 3), (24, 8, 1), (32, 8, 9), (87, 3, 2)]),
    );
    // SEL R4, RZ, 0x1, !P5: form 4, the immediate in 63:32, the not at 90.
    assert_eq!(
        op(Op::Sel { dst: 4, a: Src::Zero, b: Src::Imm(1), cond: (5, true) }),
        word(&[(0, 9, 0x007), (9, 3, 4), (12, 3, PT), (16, 8, 4), (24, 8, 255), (32, 32, 1), (87, 3, 5), (90, 1, 1)]),
    );
}

#[test]
fn imnmx_signed_max_and_unsigned_min() {
    // IMNMX R5, R2, R9, !PT (max), signed: encode_alu(0x017, ...), the
    // choosing predicate at 89:87 with its not at 90 (NAK: imax is
    // min = false, i.e. PT negated), cmp_type at 73 (I32 = 1).
    assert_eq!(
        op(Op::IMnMx { dst: 5, a: Src::R(2), b: Src::R(9), max: true, signed: true }),
        word(&[(0, 9, 0x017), (9, 3, 1), (12, 3, PT), (16, 8, 5), (24, 8, 2), (32, 8, 9), (73, 1, 1), (87, 3, PT), (90, 1, 1)]),
    );
    // IMNMX.U32 R0, R7, 0x40, PT (min): form 4, nothing at 73 or 90.
    assert_eq!(
        op(Op::IMnMx { dst: 0, a: Src::R(7), b: Src::Imm(0x40), max: false, signed: false }),
        word(&[(0, 9, 0x017), (9, 3, 4), (12, 3, PT), (16, 8, 0), (24, 8, 7), (32, 32, 0x40), (87, 3, PT)]),
    );
}

#[test]
fn plop3_and_of_two_predicates() {
    // PLOP3 P1, PT, P0, P2, PT, 0xc0, 0x00 - NAK's lop2(And, P0, P2):
    // opcode 0x81c in 11:0; srcs[0] 89:87 (not 90), srcs[1] 79:77
    // (not 80), srcs[2] = PT 70:68 (not 71); ops[0] low three bits
    // 66:64, high five 76:72; ops[1] (constant false) 23:16; dsts[0]
    // 83:81, dsts[1] none (PT) 86:84.
    let lut = 0xc0u64;
    assert_eq!(
        op(Op::PLop3 { dst: 1, a: 0, b: 2, lut: 0xc0 }),
        word(&[(0, 12, 0x81c), (12, 3, PT), (87, 3, 0), (77, 3, 2), (68, 3, PT),
               (64, 3, lut & 7), (72, 5, lut >> 3), (81, 3, 1), (84, 3, PT)]),
    );
    // A table with low bits set lands in 66:64: 0x3f (not (a and b)).
    let lut = 0x3fu64;
    assert_eq!(
        op(Op::PLop3 { dst: 6, a: 4, b: 3, lut: 0x3f }),
        word(&[(0, 12, 0x81c), (12, 3, PT), (87, 3, 4), (77, 3, 3), (68, 3, PT),
               (64, 3, lut & 7), (72, 5, lut >> 3), (81, 3, 6), (84, 3, PT)]),
    );
}

#[test]
fn frnd_floor_and_nearest_even() {
    // FRND.FLOOR R6, R11: NAK OpFRnd (32-bit) - encode_alu_base(0x107,
    // dst, None, src, None), so the source in 39:32 (register form 1);
    // then src size 85:84 = log2(4 bytes) = 2, ftz 80 = 0, rounding
    // 79:78 (set_rnd_mode: NegInf = 1), dst size 76:75 = 2.
    assert_eq!(
        op(Op::FRnd { dst: 6, src: Src::R(11), mode: 1 }),
        word(&[(0, 9, 0x107), (9, 3, 1), (12, 3, PT), (16, 8, 6), (32, 8, 11), (75, 2, 2), (78, 2, 1), (84, 2, 2)]),
    );
    // FRND R2, R3 (nearest even, mode 0): the rounding field clear.
    assert_eq!(
        op(Op::FRnd { dst: 2, src: Src::R(3), mode: 0 }),
        word(&[(0, 9, 0x107), (9, 3, 1), (12, 3, PT), (16, 8, 2), (32, 8, 3), (75, 2, 2), (84, 2, 2)]),
    );
}

#[test]
fn shfl_butterfly_and_fswzadd_for_a_derivative() {
    // SHFL.BFLY PT, R4, R2, 0x1, 0x1c03: NAK OpShfl with lane and c both
    // immediate - opcode 0xf89, c at 52:40, lane at 57:53, op 59:58 (BFLY
    // 3), in-bounds predicate 83:81 = PT, src 31:24, dst 23:16.
    assert_eq!(
        op(Op::Shfl { dst: 4, src: 2, lane: 1, c: 0x1c03, mode: 3 }),
        word(&[(0, 12, 0xf89), (12, 3, PT), (16, 8, 4), (24, 8, 2), (40, 13, 0x1c03), (53, 5, 1), (58, 2, 3), (81, 3, PT)]),
    );
    // FSWZADD R5, R4, R2 with ddx's lanes (SubLeft, SubRight, SubLeft,
    // SubRight = 1,2,1,2 from the top pair: 0x66): opcode 0x822, srcs[0]
    // at 31:24, srcs[1] at 71:64, subop 39:32.
    assert_eq!(
        op(Op::FSwzAdd { dst: 5, a: 4, b: 2, ops: 0x66 }),
        word(&[(0, 12, 0x822), (12, 3, PT), (16, 8, 5), (24, 8, 4), (32, 8, 0x66), (64, 8, 2)]),
    );
}

#[test]
fn tex_with_an_explicit_level() {
    // TEX (bound) with LOD mode 3: NAK's non-scalar form, the coordinate
    // pair from src0 (R2..R3), the level in src1 (R6); 0xb60, cb 1 at
    // byte 0x10 (offset/4 at 53:40, cb 58:54), dim at 63:61 (the 2D code
    // the captured NAK TEX carries), mask
    // 75:72, fault predicate PT, eviction 86:84 = 1, LOD mode 89:87 = 3.
    assert_eq!(
        op(Op::Tex {
            op: TexOp::Tex, dst0: 8, dst1: 10, src0: 2, src1: 6, n0: 2, n1: 1, cb: 1, offset: 0x10,
            dim: TexDim::D2, mask: 0xf, scalar: false, nodep: false, bindless: false, lod_mode: 3, dc: false,
            aoffi: false,
        }),
        word(&[(0, 12, 0xb60), (12, 3, PT), (16, 8, 8), (24, 8, 2), (32, 8, 6), (40, 14, 4), (54, 5, 1), (61, 3, TexDim::D2 as u64),
               (64, 8, 10), (72, 4, 0xf), (81, 3, PT), (84, 3, 1), (87, 3, 3)]),
    );
    // TEX.B at level zero (mode 1): no level source, the handle in src1.
    assert_eq!(
        op(Op::Tex {
            op: TexOp::Tex, dst0: 4, dst1: 6, src0: 2, src1: 1, n0: 2, n1: 1, cb: 0, offset: 0,
            dim: TexDim::D2, mask: 0xf, scalar: false, nodep: true, bindless: true, lod_mode: 1, dc: false,
            aoffi: false,
        }),
        word(&[(0, 12, 0x361), (12, 3, PT), (16, 8, 4), (24, 8, 2), (32, 8, 1), (59, 1, 1), (61, 3, TexDim::D2 as u64),
               (64, 8, 6), (72, 4, 0xf), (81, 3, PT), (84, 3, 1), (87, 3, 1), (90, 1, 1)]),
    );
}

#[test]
fn imad_wide_with_an_immediate() {
    // IMAD.WIDE.U32 R4, R2, 0xaaaaaaab, RZ: NAK OpIMad64 - encode_alu(
    // 0x025, dst, src0, src1, src2) with src1 immediate (form 4, the
    // value at 63:32) and src2 the RZ pair at 71:64; carry-out predicate
    // 83:81 PT; signed at 73 clear.
    assert_eq!(
        op(Op::IMadWide { dst: 4, a: Src::R(2), b: Src::Imm(0xaaaa_aaab), c: 255, signed: false }),
        word(&[(0, 9, 0x025), (9, 3, 4), (12, 3, PT), (16, 8, 4), (24, 8, 2), (32, 32, 0xaaaa_aaab), (64, 8, 255), (81, 3, PT)]),
    );
    // Signed, with a register: form 1, the register at 39:32, 73 set.
    assert_eq!(
        op(Op::IMadWide { dst: 6, a: Src::R(1), b: Src::R(3), c: 255, signed: true }),
        word(&[(0, 9, 0x025), (9, 3, 1), (12, 3, PT), (16, 8, 6), (24, 8, 1), (32, 8, 3), (64, 8, 255), (73, 1, 1), (81, 3, PT)]),
    );
}

/// The rest of the texture family, each field where NAK's sm70_encode.rs
/// puts it (OpTex, OpTld4, OpTxd, OpTmml, OpTxq; bindless forms with .B
/// at 59): results 23:16 and 71:64, sources 31:24 and 39:32, dim 63:61,
/// mask 75:72, fault predicate 83:81 PT and eviction 86:84 Normal (1)
/// except on TMML and TXQ, which have neither.
#[test]
fn the_texture_family() {
    let t = |op: TexOp, dim: TexDim, mask: u8, lod_mode: u8, dc: bool, aoffi: bool| Op::Tex {
        op, dst0: 4, dst1: 6, src0: 8, src1: 12, n0: 4, n1: 4, cb: 0, offset: 0, dim, mask, scalar: false,
        nodep: true, bindless: true, lod_mode, dc, aoffi,
    };
    let common = |opcode: u64, dim: TexDim, mask: u64| vec![(0usize, 12usize, opcode), (12, 3, PT), (16, 8, 4),
        (24, 8, 8), (32, 8, 12), (59, 1, 1), (61, 3, dim as u64), (64, 8, 6), (72, 4, mask), (90, 1, 1)];
    // TEX.B on a cube array, with a bias (LOD mode 2), offsets (76) and a
    // depth comparison (78).
    let mut f = common(0x361, TexDim::ArrayCube, 0x1);
    f.extend([(76, 1, 1), (78, 1, 1), (81, 3, PT), (84, 3, 1), (87, 3, 2)]);
    assert_eq!(op(t(TexOp::Tex, TexDim::ArrayCube, 0x1, 2, true, true)), word(&f));
    // TLD4.B, component 2 at 88:87, the offset mode at 77:76 (AOFFI 1),
    // a comparison at 78.
    let mut f = common(0x364, TexDim::D2, 0xf);
    f.extend([(76, 2, 1), (78, 1, 1), (81, 3, PT), (84, 3, 1), (87, 2, 2)]);
    assert_eq!(op(t(TexOp::Tld4(2), TexDim::D2, 0xf, 0, true, true)), word(&f));
    // TXD.B on a 3D texture: no LOD mode, no comparison, offsets at 76.
    let mut f = common(0x36d, TexDim::D3, 0xf);
    f.extend([(76, 1, 1), (81, 3, PT), (84, 3, 1)]);
    assert_eq!(op(t(TexOp::Txd, TexDim::D3, 0xf, 0, false, true)), word(&f));
    // TMML.B: two components, nothing past the mask but nodep.
    let f = common(0x36a, TexDim::Array2, 0x3);
    assert_eq!(op(t(TexOp::Tmml, TexDim::Array2, 0x3, 0, false, false)), word(&f));
    // TLD.B at a level (LOD mode 3) with offsets.
    let mut f = common(0x367, TexDim::D3, 0xf);
    f.extend([(76, 1, 1), (81, 3, PT), (84, 3, 1), (87, 3, 3)]);
    assert_eq!(op(t(TexOp::Tld, TexDim::D3, 0xf, 3, false, true)), word(&f));
    // TXQ.B, the texture-type query (1 at 63:62): only src0, the result
    // registers, the mask and nodep.
    let f = [(0, 12, 0x370), (12, 3, PT), (16, 8, 4), (24, 8, 8), (59, 1, 1), (62, 2, 1), (64, 8, 6),
             (72, 4, 0xf), (90, 1, 1)];
    assert_eq!(op(t(TexOp::Txq(1), TexDim::D2, 0xf, 0, false, false)), word(&f));
}
