//! The bit layouts of SEL, IMNMX and PLOP3, each expected word built
//! field by field from where Mesa's NAK encoder puts the field
//! (src/nouveau/compiler/nak/sm70_encode.rs: OpSel, OpIMnMx, OpPLop3,
//! and encode_alu_base for the shared source slots), independently of
//! our own `alu` helper. No NAK capture contains these instructions, so
//! this is the check that the encoder writes what NAK writes.

use shader::encode::{encode, Atom, AtomTy, Deps, Instr, Op, Round, Src, SuDim, SuOp, TexDim, TexOp};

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

// ---- the surface instructions -----------------------------------------------
//
// SULD, SUST and SUATOM, each expected word built from where nouveau's
// GL compiler puts the fields for Volta and later - a second encoder,
// written apart from NAK (src/gallium/drivers/nouveau/codegen/
// nv50_ir_emit_gv100.cpp: emitSULD, emitSUST, emitSUATOM, emitSUTarget,
// emitSUHandle, emitLDSTc, emitPRED; Mesa, MIT) - plus the eviction
// priority (86:84 = 1, normal), which only NAK sets (set_eviction_priority).
// Both put the order at 80:77 on SM80 and later, 0x7 being .STRONG.GPU
// (emitLDSTc's CACHE_CG); NAK's choice for image accesses.

const STRONG_GPU: (usize, usize, u64) = (77, 4, 0x7);
const EVICT_NORMAL: (usize, usize, u64) = (84, 3, 1);

#[test]
fn suld_formatted_of_a_2d_array_and_a_buffer() {
    // SULD.D.2DARRAY RGBA R8, [R4], R12: 0x998, target 63:61 = 4 (2D
    // array, cube and cube array alike), the channel mask 75:72 = 0xf,
    // no fault predicate (PT at 83:81), dst 23:16, coordinates 31:24,
    // the handle register 71:64.
    assert_eq!(
        op(Op::Su { op: SuOp::Ld { mask: 0xf }, dst: 8, coord: 4, data: 255, handle: 12, dim: SuDim::Array2 }),
        word(&[(0, 12, 0x998), (12, 3, PT), (16, 8, 8), (24, 8, 4), (61, 3, 4), (64, 8, 12), (72, 4, 0xf),
               STRONG_GPU, (81, 3, PT), EVICT_NORMAL]),
    );
    // A buffer is target 1; one channel is mask 1.
    assert_eq!(
        op(Op::Su { op: SuOp::Ld { mask: 1 }, dst: 2, coord: 3, data: 255, handle: 5, dim: SuDim::Buffer }),
        word(&[(0, 12, 0x998), (12, 3, PT), (16, 8, 2), (24, 8, 3), (61, 3, 1), (64, 8, 5), (72, 4, 1),
               STRONG_GPU, (81, 3, PT), EVICT_NORMAL]),
    );
}

#[test]
fn sust_formatted_of_a_3d_image_and_a_1d_array() {
    // SUST.D.3D RGBA [R4], R8, R1: 0x99c, target 5, mask 0xf, the data
    // at 39:32, no destination (23:16 zero) and no fault field.
    assert_eq!(
        op(Op::Su { op: SuOp::St { mask: 0xf }, dst: 255, coord: 4, data: 8, handle: 1, dim: SuDim::D3 }),
        word(&[(0, 12, 0x99c), (12, 3, PT), (24, 8, 4), (32, 8, 8), (61, 3, 5), (64, 8, 1), (72, 4, 0xf),
               STRONG_GPU, EVICT_NORMAL]),
    );
    // Two channels, a 1D array (target 2), a 2D image is 3, a 1D one 0.
    assert_eq!(
        op(Op::Su { op: SuOp::St { mask: 3 }, dst: 255, coord: 6, data: 10, handle: 0, dim: SuDim::Array1 }),
        word(&[(0, 12, 0x99c), (12, 3, PT), (24, 8, 6), (32, 8, 10), (61, 3, 2), (64, 8, 0), (72, 4, 3),
               STRONG_GPU, EVICT_NORMAL]),
    );
    let d2 = op(Op::Su { op: SuOp::St { mask: 1 }, dst: 255, coord: 0, data: 1, handle: 2, dim: SuDim::D2 });
    assert_eq!((d2[1] >> 29) & 7, 3);
    let d1 = op(Op::Su { op: SuOp::St { mask: 1 }, dst: 255, coord: 0, data: 1, handle: 2, dim: SuDim::D1 });
    assert_eq!((d1[1] >> 29) & 7, 0);
}

#[test]
fn suatom_add_signed_max_and_cas() {
    // SUATOM.D.ADD.U32 R9, [R4], R6, R12 on a buffer: 0x394, the op at
    // 90:87 (ADD 0), the type 75:73 (U32 0), .BA (72) clear, PT at
    // 83:81, dst 23:16, coordinates 31:24, data 39:32, handle 71:64.
    assert_eq!(
        op(Op::Su { op: SuOp::Atom { op: Atom::Add, ty: AtomTy::U32 }, dst: 9, coord: 4, data: 6, handle: 12,
                    dim: SuDim::Buffer }),
        word(&[(0, 12, 0x394), (12, 3, PT), (16, 8, 9), (24, 8, 4), (32, 8, 6), (61, 3, 1), (64, 8, 12),
               STRONG_GPU, (81, 3, PT), EVICT_NORMAL]),
    );
    // MAX (2) on S32 (type 1), a 2D array.
    assert_eq!(
        op(Op::Su { op: SuOp::Atom { op: Atom::Max, ty: AtomTy::I32 }, dst: 1, coord: 8, data: 3, handle: 2,
                    dim: SuDim::Array2 }),
        word(&[(0, 12, 0x394), (12, 3, PT), (16, 8, 1), (24, 8, 8), (32, 8, 3), (61, 3, 4), (64, 8, 2),
               (73, 3, 1), STRONG_GPU, (81, 3, PT), EVICT_NORMAL, (87, 4, 2)]),
    );
    // EXCH is 8 (emitSUATOM's NV50_IR_SUBOP_ATOM_EXCH).
    let x = op(Op::Su { op: SuOp::Atom { op: Atom::Exch, ty: AtomTy::U32 }, dst: 1, coord: 8, data: 3, handle: 2,
                        dim: SuDim::D2 });
    assert_eq!((x[2] >> (87 - 64)) & 0xf, 8);
    // CAS: 0x396 with nothing in the op field; the data a register pair.
    assert_eq!(
        op(Op::Su { op: SuOp::Atom { op: Atom::CmpExch, ty: AtomTy::U32 }, dst: 0, coord: 2, data: 4, handle: 6,
                    dim: SuDim::D2 }),
        word(&[(0, 12, 0x396), (12, 3, PT), (16, 8, 0), (24, 8, 2), (32, 8, 4), (61, 3, 3), (64, 8, 6),
               STRONG_GPU, (81, 3, PT), EVICT_NORMAL]),
    );
}

#[test]
fn fsetp_with_the_absolute_value_of_its_first_source() {
    // FSETP.EQ.AND P1, PT, |R4|, +INF, PT: encode_alu(0x00b, None, src0,
    // src1, None) - form 4, the immediate in 63:32 - src0's abs at 73
    // (set_alu_reg(24..32, 73, 72, ..)), set_pred_dst(81..84) P1,
    // dst1 PT at 86:84, accumulate PT at 89:87, set op AND (0) at 75:74,
    // the comparison at 79:76 (OrdEq 2).
    assert_eq!(
        op(Op::FSetP { dst: 1, a: Src::R(4), b: Src::Imm(0x7f80_0000), cmp: shader::encode::FCmp::OrdEq, abs: true }),
        word(&[(0, 9, 0x00b), (9, 3, 4), (12, 3, PT), (24, 8, 4), (32, 32, 0x7f80_0000), (73, 1, 1),
               (76, 4, 2), (81, 3, 1), (84, 3, PT), (87, 3, PT)]),
    );
}

#[test]
fn f2f_widens_either_half_and_f2fp_packs_two() {
    // F2F.F32.F16 R2, R7.H1: encode_alu_base(0x104, dst, None, src, None,
    // F16) - the source in 39:32 with its swizzle at 61:60 (F16 Yy = 1),
    // dst size 76:75 = log2(4 bytes) = 2, src size 85:84 = log2(2) = 1,
    // rounding 79:78 nearest even (0), ftz 80 clear.
    assert_eq!(
        op(Op::F2F16 { dst: 2, src: Src::R(7), high: true }),
        word(&[(0, 9, 0x104), (9, 3, 1), (12, 3, PT), (16, 8, 2), (32, 8, 7), (60, 2, 1), (75, 2, 2), (84, 2, 1)]),
    );
    assert_eq!(
        op(Op::F2F16 { dst: 2, src: Src::R(7), high: false }),
        word(&[(0, 9, 0x104), (9, 3, 1), (12, 3, PT), (16, 8, 2), (32, 8, 7), (75, 2, 2), (84, 2, 1)]),
    );
    // F2FP.F16.F32.PACK_AB R3, R5, R6: encode_alu(0x03e, dst, src0, src1,
    // ZERO) - src0 (the high half) 31:24, src1 39:32, RZ in 71:64, form 1;
    // no .MERGE_C (78), no .H1 (72), rounding 80:79 nearest even.
    assert_eq!(
        op(Op::F2FP { dst: 3, a: Src::R(5), b: Src::R(6) }),
        word(&[(0, 9, 0x03e), (9, 3, 1), (12, 3, PT), (16, 8, 3), (24, 8, 5), (32, 8, 6), (64, 8, 255)]),
    );
    // With the low half a constant: form 4, the immediate in 63:32.
    assert_eq!(
        op(Op::F2FP { dst: 3, a: Src::R(5), b: Src::Imm(0x3f80_0000) }),
        word(&[(0, 9, 0x03e), (9, 3, 4), (12, 3, PT), (16, 8, 3), (24, 8, 5), (32, 32, 0x3f80_0000), (64, 8, 255)]),
    );
}

#[test]
fn lop3_with_registers_and_with_an_immediate_second_source() {
    // LOP3.LUT R1, R1, R2, R3, 0xd8, !PT: encode_alu(0x012, ...) form 1,
    // the table at 79:72, no .PAND (80), PT as the predicate written
    // (83:81), and !PT as the predicate source (89:87, 90).
    assert_eq!(
        op(Op::Lop3 { dst: 1, a: Src::R(1), b: Src::R(2), c: Src::R(3), lut: 0xd8 }),
        word(&[(0, 9, 0x012), (9, 3, 1), (12, 3, PT), (16, 8, 1), (24, 8, 1), (32, 8, 2), (64, 8, 3), (72, 8, 0xd8),
               (81, 3, PT), (87, 3, PT), (90, 1, 1)]),
    );
    // LOP3.LUT R1, R1, 0x2, R2, 0xb8, !PT: form 4, the immediate in the
    // second source - where the insert's mask goes since 2026-12-25.
    assert_eq!(
        op(Op::Lop3 { dst: 1, a: Src::R(1), b: Src::Imm(2), c: Src::R(2), lut: 0xb8 }),
        word(&[(0, 9, 0x012), (9, 3, 4), (12, 3, PT), (16, 8, 1), (24, 8, 1), (32, 32, 2), (64, 8, 2), (72, 8, 0xb8),
               (81, 3, PT), (87, 3, PT), (90, 1, 1)]),
    );
}

#[test]
#[should_panic(expected = "LOP3's third source must be a register")]
fn lop3_with_an_immediate_third_source_is_refused() {
    // Form 2 (0x412): NAK's legalizer never makes it, and it is the
    // suspect of the illegal encoding of 2026-12-24/25.
    op(Op::Lop3 { dst: 1, a: Src::R(1), b: Src::R(2), c: Src::Imm(2), lut: 0xd8 });
}

/// Constant buffer operands - the arithmetic reading c[bank][offset]
/// itself - checked against nvdisasm (CUDA 13, -b SM86), which reads
/// these words back as: FFMA R0, R1, c[0x3][0x10], R2 (form 5);
/// FFMA R4, R5, R6, c[0x1][0x220] (form 3); FMUL R7, R8, -c[0x2][0x8];
/// FADD R9, -R10, c[0x0][-0x4] (the offset field is signed: 0xfffc);
/// FFMA R11, R12, -R13, -c[0x7][0x40].
#[test]
fn constant_buffer_operands_as_nvdisasm_reads_them() {
    let d = Deps { delay: 1, ..Default::default() };
    let at = |op: Op| encode(&Instr { op, deps: d });
    let cb = |bank, offset, neg| Src::Cb { bank, offset, neg };
    let near = Round::NearestEven;
    assert_eq!(at(Op::FFma { dst: 0, a: Src::R(1), b: cb(3, 0x10, false), c: Src::R(2), rnd: near, ftz: false }),
               [0x0100_7a23, 0x00c0_0400, 0x0000_0002, 0x000f_c200]);
    assert_eq!(at(Op::FFma { dst: 4, a: Src::R(5), b: Src::R(6), c: cb(1, 0x220, false), rnd: near, ftz: false }),
               [0x0504_7623, 0x0040_8800, 0x0000_0006, 0x000f_c200]);
    assert_eq!(at(Op::FMul { dst: 7, a: Src::R(8), b: cb(2, 0x8, true), rnd: near, ftz: false }),
               [0x0807_7a20, 0x8080_0200, 0x0040_00ff, 0x000f_c200]);
    assert_eq!(at(Op::FAdd { dst: 9, a: Src::Neg(10), b: cb(0, 0xfffc, false), rnd: near, ftz: false, sat: false }),
               [0x0a09_7621, 0x003f_ff00, 0x0000_01ff, 0x000f_c200]);
    assert_eq!(at(Op::FFma { dst: 11, a: Src::R(12), b: Src::Neg(13), c: cb(7, 0x40, true), rnd: near, ftz: false }),
               [0x0c0b_7623, 0x81c0_1000, 0x0000_080d, 0x000f_c200]);
}

/// IADD3 with an immediate and RZ - x + k in one instruction - as
/// nvdisasm (CUDA 13, -b SM86) reads these words back:
/// IADD3 R3, R4, 0x10, RZ; IADD3 R88, R87, 0x1, RZ; IADD3 R5, R6, -0x4, RZ.
#[test]
fn iadd3_as_nvdisasm_reads_it() {
    let d = Deps { delay: 1, ..Default::default() };
    let at = |op: Op| encode(&Instr { op, deps: d });
    assert_eq!(at(Op::IAdd3 { dst: 3, a: Src::R(4), b: Src::Imm(0x10), c: Src::Zero }),
               [0x0403_7810, 0x0000_0010, 0x07ff_e0ff, 0x000f_c200]);
    assert_eq!(at(Op::IAdd3 { dst: 88, a: Src::R(87), b: Src::Imm(0x1), c: Src::Zero }),
               [0x5758_7810, 0x0000_0001, 0x07ff_e0ff, 0x000f_c200]);
    assert_eq!(at(Op::IAdd3 { dst: 5, a: Src::R(6), b: Src::Imm(0xffff_fffc), c: Src::Zero }),
               [0x0605_7810, 0xffff_fffc, 0x07ff_e0ff, 0x000f_c200]);
}
