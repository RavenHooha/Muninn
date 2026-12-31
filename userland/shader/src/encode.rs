//! SM86 machine code: one 128-bit word per instruction.
//!
//! The bit positions here are NAK's, carried from Mesa's
//! `src/nouveau/compiler/nak/sm70_encode.rs` (the encoder for Volta
//! through Ampere and on), whose notice is:
//!
//! ```text
//! Copyright © 2022 Collabora, Ltd.
//! SPDX-License-Identifier: MIT
//! ```
//!
//! This is the one place the project carries another compiler's work
//! wholesale, and the reason is in the 2026-12-19 decision: the encoding
//! is a table of facts about the silicon - which bits hold which field -
//! and re-deriving it would cost years and teach nothing a passing test
//! does not. The shape around it (one enum, one function) is ours.
//!
//! Every instruction is 128 bits. Opcode in 11:0 (ALU ops use 8:0 with a
//! "form" in 11:9 saying what kind of second and third source follows),
//! predicate in 15:12, destination in 23:16, first source in 31:24,
//! second in 39:32 (or a 32-bit immediate in 63:32), third in 71:64, and
//! in 127:105 the scheduling the hardware does not do for itself: a
//! stall count, a yield hint, which scoreboard a long op signals when it
//! writes and when it has read its sources, which scoreboards to wait
//! for, and operand-reuse hints.

/// A register or what stands in for one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Src {
    /// A general register, 0..=254.
    R(u8),
    /// A general register, negated by the instruction's source modifier.
    Neg(u8),
    /// A uniform register, 0..=62.
    UR(u8),
    /// The zero register (R255 / UR63).
    Zero,
    /// A 32-bit immediate.
    Imm(u32),
    /// A constant buffer word, c[bank][offset] (offset in bytes), read
    /// by the instruction itself - no load, no register - negated when
    /// `neg`. As NAK's ALUSrc::CBuf: the second-source slot holds it,
    /// the offset at 53:38 and the bank at 58:54, form 5 for the second
    /// source and 3 for the third (the second then moved to 71:64).
    Cb { bank: u8, offset: u16, neg: bool },
}

const RZ: u8 = 255;
const URZ: u8 = 63;
/// The always-true predicate, P7.
const PT: u8 = 7;

/// Rounding, for the float ops that take it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Round {
    NearestEven = 0,
    NegInf = 1,
    PosInf = 2,
    Zero = 3,
}

/// What MUFU computes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MuFu {
    Cos = 0,
    Sin = 1,
    Exp2 = 2,
    Log2 = 3,
    Rcp = 4,
    Rsq = 5,
    Sqrt = 8,
}

/// How IPA interpolates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Freq {
    Pass = 0,
    Constant = 1,
    State = 2,
}

/// Where in the pixel IPA interpolates (NAK's InterpLoc, the field at
/// 77:76): the default - the pixel's centre; the centroid - of the
/// fragment, or of the samples one pass of the pixel shader covers when
/// it runs more than once a pixel (SET_HYBRID_ANTI_ALIAS_CONTROL's
/// CENTROID), which is how a sample's own place is interpolated at; or
/// the centre moved by an offset in a register, x in its low half and y
/// in its high, each a signed fraction of a pixel in 4096ths.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Loc {
    Default = 0,
    Centroid = 1,
    Offset = 2,
}

/// What PIXLD reads (NAK's PixVal, the field at 80:78): the samples of
/// the pixel the primitive covers, a bit each; or the index of this run
/// of the pixel shader among the runs for its pixel - the sample's
/// number when it runs once for each sample.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PixVal {
    CovMask = 1,
    MyIndex = 3,
}

/// One instruction's operation and operands.
/// What a load reads, in the encoding's numbering (NAK's set_mem_type).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mem {
    U8 = 0,
    I8 = 1,
    U16 = 2,
    I16 = 3,
    B32 = 4,
    B64 = 5,
    /// Memory loads and stores only (LDG, STG, LDS, STS): LDC has none.
    B128 = 6,
}

impl Mem {
    /// Registers the loaded value fills.
    pub fn words(self) -> u8 {
        match self {
            Mem::B64 => 2,
            Mem::B128 => 4,
            _ => 1,
        }
    }
}

/// What an atomic does, in the encoding's numbering (NAK's set_atom_op);
/// compare-and-swap is an opcode of its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Atom {
    Add = 0,
    Min = 1,
    Max = 2,
    Inc = 3,
    Dec = 4,
    And = 5,
    Or = 6,
    Xor = 7,
    Exch = 8,
    CmpExch = 15,
}

/// An atomic's operand type (NAK's set_atom_type before SM90).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AtomTy {
    U32 = 0,
    I32 = 1,
    F32 = 3,
}

/// A memory barrier's reach (NAK's OpMemBar scope field).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    Cta = 0,
    Gpu = 2,
    Sys = 3,
}

/// The system registers S2R reads (NAK's NAK_SV_*).
pub mod sr {
    pub const LANE_ID: u8 = 0x00;
    /// A geometry shader's invocation (NAK_SV_INVOCATION_ID).
    pub const INVOCATION_ID: u8 = 0x11;
    /// Byte 0 times byte 2 is where this primitive's input vertices
    /// start in the input-side buffer (NAK_SV_INVOCATION_INFO, as
    /// nak_nir_lower_vtg_io reads it).
    pub const INVOCATION_INFO: u8 = 0x1d;
    pub const TID_X: u8 = 0x21;
    pub const TID_Y: u8 = 0x22;
    pub const TID_Z: u8 = 0x23;
    pub const CTAID_X: u8 = 0x25;
    pub const CTAID_Y: u8 = 0x26;
    pub const CTAID_Z: u8 = 0x27;
    /// CS2R's: the core's cycle counter (NAK_SV_CLOCK) and the card's
    /// nanosecond timer, low words, the high ones after them.
    pub const CLOCK: u8 = 0x50;
    pub const GLOBAL_TIMER: u8 = 0x52;
}

/// Which texture instruction: a sample (TEX), a fetch at integer
/// coordinates (TLD), a four-texel gather of one component (TLD4), a
/// sample with explicit gradients (TXD), the level of detail a sample
/// would take (TMML), or a query of the header (TXQ: 0 the dimensions
/// and level count, 1 the texture type, whose third result is the
/// sample count).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TexOp {
    Tex,
    Tld,
    Tld4(u8),
    Txd,
    Tmml,
    Txq(u8),
}

/// A texture's shape, in the encoding's numbering.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TexDim {
    D1 = 0,
    D2 = 1,
    D3 = 2,
    Cube = 3,
    Array1 = 4,
    Array2 = 5,
    ArrayCube = 7,
}

/// A surface's shape as the surface instructions take it, in the
/// encoding's numbering (NAK's set_image_dim): there is no cube - a cube
/// is the 2D array of its faces.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SuDim {
    D1 = 0,
    Buffer = 1,
    Array1 = 2,
    D2 = 3,
    Array2 = 4,
    D3 = 5,
}

impl SuDim {
    /// The coordinate registers it takes, the layer last (NAK's
    /// ImageDim::coord_comps).
    pub fn coords(self) -> u8 {
        match self {
            SuDim::D1 | SuDim::Buffer => 1,
            SuDim::Array1 | SuDim::D2 => 2,
            SuDim::Array2 | SuDim::D3 => 3,
        }
    }
}

/// Which surface instruction: a formatted load (SULD.D) or store (SUST.D)
/// of the components `mask` names (1, 3 or 15 - one, two or four
/// registers), converted by the surface's texture header; or an atomic
/// (SUATOM) on one 32-bit texel, compare-and-swap taking the comparand
/// and the new value as a register pair.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SuOp {
    Ld { mask: u8 },
    St { mask: u8 },
    Atom { op: Atom, ty: AtomTy },
}

impl SuOp {
    /// Registers its result takes.
    pub fn dst_regs(self) -> u8 {
        match self {
            SuOp::Ld { mask } => mask.count_ones() as u8,
            SuOp::St { .. } => 0,
            SuOp::Atom { .. } => 1,
        }
    }

    /// Registers its data source takes.
    pub fn data_regs(self) -> u8 {
        match self {
            SuOp::Ld { .. } => 0,
            SuOp::St { mask } => mask.count_ones() as u8,
            SuOp::Atom { op: Atom::CmpExch, .. } => 2,
            SuOp::Atom { .. } => 1,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    /// `dst = src`, a GPR destination.
    Mov { dst: u8, src: Src },
    /// `udst = src`, a uniform destination.
    UMov { dst: u8, src: Src },
    /// Load `comps` attribute words from `addr` into `dst..`, of the
    /// vertex whose handle is in register `vtx` (RZ: the shader's own -
    /// a vertex shader's inputs, a geometry shader's primitive id).
    ALd { dst: u8, addr: u16, comps: u8, output: bool, vtx: u8 },
    /// Store `comps` words from `data..` to attribute `addr` of the
    /// output vertex whose handle is in `vtx` (RZ: the vertex shader's
    /// own; a geometry shader's current output vertex, from OUT).
    ASt { data: u8, addr: u16, comps: u8, vtx: u8 },
    /// A geometry shader's OUT: `dst` the handle of the next output
    /// vertex, from the handle in `handle` - EMIT the vertex stored
    /// so far, or CUT the strip (78:79: 1 emit, 2 cut), on stream 0.
    Out { dst: u8, handle: u8, cut: bool },
    /// The geometry shader's last OUT, after its last emit: the
    /// primitive finished (NAK's OpOutFinal - OUT with no result).
    OutFinal { handle: u8 },
    /// ISBERD: the word of the input-side buffer at index `src` - for a
    /// geometry shader, the handle of input vertex `src` (NAK's
    /// nak_nir_lower_vtg_io: a map read, 8-bit, no offset).
    Isberd { dst: u8, src: u8 },
    /// Interpolate attribute `addr` into `dst`, at `loc` of the pixel -
    /// with `Loc::Offset`, the offset in register `offset` (RZ
    /// otherwise).
    Ipa { dst: u8, addr: u16, freq: Freq, loc: Loc, offset: u8 },
    /// PIXLD: something about the pixel being shaded into `dst`.
    PixLd { dst: u8, val: PixVal },
    MuFu { dst: u8, op: MuFu, src: Src },
    FMul { dst: u8, a: Src, b: Src, rnd: Round, ftz: bool },
    /// `sat` clamps the result to [0, 1].
    FAdd { dst: u8, a: Src, b: Src, rnd: Round, ftz: bool, sat: bool },
    /// The smaller of a and b, or with `max` the larger.
    FMnMx { dst: u8, a: Src, b: Src, max: bool },
    FFma { dst: u8, a: Src, b: Src, c: Src, rnd: Round, ftz: bool },
    /// A texture instruction (`op`), the handle a word of constant
    /// buffer `cb` at byte `offset` - or with `bindless`, a register in
    /// one of the source vectors. Up to four results in two register
    /// pairs (`dst1` RZ when two or fewer), `mask` saying which
    /// components are written. The sources are two register vectors of
    /// `n0` and `n1` registers (NAK's layout, nak_nir_lower_tex.c), or
    /// with `scalar` the rebalanced form that takes them as pairs or
    /// single registers. `lod_mode` (87:89): 0 implicit, 1 level zero,
    /// 2 bias, 3 a level (NAK's TexLodMode); `dc` a depth comparison
    /// (78) - or on a fetch, where the same bit is NAK's `is_ms`, a
    /// fetch from a multisampled image, the sample its last source;
    /// `aoffi` texel offsets from a source (76).
    Tex {
        op: TexOp, dst0: u8, dst1: u8, src0: u8, src1: u8, n0: u8, n1: u8, cb: u8, offset: u16,
        dim: TexDim, mask: u8, scalar: bool, nodep: bool, bindless: bool, lod_mode: u8, dc: bool, aoffi: bool,
    },
    /// a * b + c on 32-bit integers.
    IMad { dst: u8, a: Src, b: Src, c: Src, signed: bool },
    /// IADD3: a + b + c, no carries in or out - for x + k, where IMAD
    /// would need x * 1 + k and so a register for one of its two
    /// immediates.
    IAdd3 { dst: u8, a: Src, b: Src, c: Src },
    /// A 32-bit shift by a constant: left, or right (arithmetic when
    /// `signed`). NAK's SHF forms: left takes the value low, right
    /// takes it high and keeps the high word.
    Shf { dst: u8, x: u8, by: u8, right: bool, signed: bool },
    /// Load from bound constant buffer `cb` at byte `offset`, plus the
    /// register `index` (RZ for none), into registers from `dst`: one
    /// word, two, or a 16- or 8-bit value widened. There is no 128-bit LDC.
    Ldc { dst: u8, cb: u8, offset: u16, mem: Mem, index: u8 },
    /// A 32-bit shift by a register amount. Not wrapped: a shift of 32
    /// or more gives 0 (or the sign, shifting right signed).
    ShfR { dst: u8, x: u8, by: u8, right: bool, signed: bool },
    /// Any function of three sources' bits. `lut` is its truth table
    /// over a = 0xf0, b = 0xcc, c = 0xaa (NAK's LogicOp3).
    Lop3 { dst: u8, a: Src, b: Src, c: Src, lut: u8 },
    /// A 32-bit integer to a 32-bit float, rounded to nearest even.
    I2F { dst: u8, src: Src, signed: bool },
    /// A 32-bit float to a 32-bit integer, rounded toward zero, as
    /// SPIR-V's conversions are.
    F2I { dst: u8, src: Src, signed: bool },
    /// Round to an integral float, 32-bit: `mode` 0 nearest even, 1
    /// toward -inf (floor), 2 toward +inf (ceil), 3 toward zero.
    FRnd { dst: u8, src: Src, mode: u8 },
    /// SHFL with an immediate lane (57:53) and clamp/segment word
    /// (52:40), `mode` at 59:58; no in-bounds predicate.
    Shfl { dst: u8, src: u8, lane: u8, c: u16, mode: u8 },
    /// FSWZADD (0x822): `a` at 31:24, `b` at 71:64, the four lanes'
    /// operations at 39:32.
    FSwzAdd { dst: u8, a: u8, b: u8, ops: u8 },
    Exit,
    Nop,
    /// A place a branch can name; no instruction of its own.
    Label(u32),
    /// Branch to a label, under a predicate (register, negated) or always.
    Bra { to: u32, cond: Option<(u8, bool)> },
    /// Kill (demote) the thread, under a predicate or always.
    Kill { cond: Option<(u8, bool)> },
    /// Reconvergence: BSSY arms barrier `bar` with the label after the
    /// matching BSYNC; BSYNC waits there for every thread that armed it;
    /// BMOV.CLEAR empties the barrier first.
    BSsy { bar: u8, to: u32 },
    BSync { bar: u8 },
    /// The active threads leave convergence barrier `bar`.
    Break { bar: u8 },
    BClear { bar: u8 },
    /// Compare into a predicate; `abs` compares |a| (the first source's
    /// absolute-value modifier, bit 73).
    FSetP { dst: u8, a: Src, b: Src, cmp: FCmp, abs: bool },
    /// F2F.F32.F16: the half-precision float in the low (or with `high`
    /// the high) 16 bits of `src` widened to 32 bits - exact, so no
    /// rounding to choose and denormals kept (NAK's OpF2F, the half
    /// chosen by the source's swizzle, H0 or H1 at 61:60).
    F2F16 { dst: u8, src: Src, high: bool },
    /// F2FP.F16.F32.PACK_AB: `a` and `b` rounded to nearest even as
    /// halves, `a` into the high 16 bits and `b` into the low (NAK's
    /// OpF2FP, which pack_half_2x16_split lowers to on SM86).
    F2FP { dst: u8, a: Src, b: Src },
    ISetP { dst: u8, a: Src, b: Src, cmp: ICmp, signed: bool },
    /// `dst = cond ? a : b`, the condition a predicate register, negated
    /// or not. `a` a register (or RZ), `b` a register or an immediate.
    Sel { dst: u8, a: Src, b: Src, cond: (u8, bool) },
    /// The smaller (or with `max` the larger) of two 32-bit integers,
    /// signed or not. `a` a register.
    IMnMx { dst: u8, a: Src, b: Src, max: bool, signed: bool },
    /// A predicate made from two predicates by truth table `lut` over
    /// a = 0xf0, b = 0xcc and a third source fixed true (0xaa).
    PLop3 { dst: u8, a: u8, b: u8, lut: u8 },
    /// IMAD.WIDE: `a * b + c` with `c` and the result 64-bit register
    /// pairs (`c` RZ for zero) - an address plus a 32-bit offset in one.
    IMadWide { dst: u8, a: Src, b: Src, c: u8, signed: bool },
    /// LDG: `mem` from global memory at the 64-bit address in the pair
    /// from `addr` plus the signed 24-bit `offset`, into registers from
    /// `dst`. Read only where `pred` (a predicate register, negated or
    /// not) holds; elsewhere the registers get zeros - NAK's
    /// load_global_nv, which bounds-checked buffers lower to.
    /// `constant`: the read-only path (LDG.E.CONSTANT), cached in the
    /// SM's L1 - for a shader that writes no buffer memory; otherwise
    /// strong at GPU scope (LDG.E.STRONG.GPU), which goes to L2 each time.
    Ldg { dst: u8, addr: u8, offset: i32, mem: Mem, pred: Option<(u8, bool)>, constant: bool },
    /// STG: `mem` from registers `data..` to global memory, the thread
    /// guarded by `guard`.
    Stg { addr: u8, offset: i32, data: u8, mem: Mem, guard: Option<(u8, bool)> },
    /// ATOMG: an atomic on the 32-bit word at the address, the old value
    /// to `dst` (RZ: unwanted). `cmp`: compare-and-swap's comparand.
    AtomG { dst: u8, addr: u8, offset: i32, data: u8, cmp: Option<u8>, op: Atom, ty: AtomTy, guard: Option<(u8, bool)> },
    /// LDS and STS: shared memory at the 32-bit address in `addr` (RZ:
    /// none) plus `offset`.
    Lds { dst: u8, addr: u8, offset: i32, mem: Mem },
    Sts { addr: u8, offset: i32, data: u8, mem: Mem },
    /// ATOMS: an atomic on shared memory.
    AtomS { dst: u8, addr: u8, offset: i32, data: u8, cmp: Option<u8>, op: Atom, ty: AtomTy },
    /// A system register (thread and block ids) into `dst`.
    S2R { dst: u8, sr: u8 },
    /// CS2R: a counter (`sr::CLOCK`, `sr::GLOBAL_TIMER`) into `dst`, or
    /// `wide` its 64 bits into the pair - fixed latency, no scoreboard.
    Cs2r { dst: u8, sr: u8, wide: bool },
    /// BAR.SYNC: wait for every thread of the workgroup.
    Bar,
    /// MEMBAR: order this thread's memory accesses before and after,
    /// the thread guarded by `guard` (the shared memory check's, which
    /// waits only in a thread that has just written a record).
    MemBar { scope: Scope, guard: Option<(u8, bool)> },
    /// POPC: the set bits of `src`.
    PopC { dst: u8, src: Src },
    /// The bits of a register in reverse order.
    BRev { dst: u8, src: Src },
    /// |src|.
    IAbs { dst: u8, src: Src },
    /// Find leading one: the bit's position, or 31 minus it (`shift`);
    /// signed, the leading bit unlike the sign. -1 when there is none.
    Flo { dst: u8, src: Src, signed: bool, shift: bool },
    /// ((1 << (width & 31)) - 1) << (pos & 31): the wrapping form.
    BMsk { dst: u8, pos: Src, width: Src },
    /// CCTL on every global line the SM caches: `op` 4 IVALL (drop
    /// them, to see other threads' stores) or 7 WBALL (write them back).
    CCtl { op: u8 },
    /// A surface instruction on the texel at the coordinates in the
    /// vector from `coord` (`dim.coords()` registers) of the surface
    /// whose texture header index is in `handle`: results from `dst`
    /// (RZ for none), data from `data` (RZ for none) - as `op` says.
    Su { op: SuOp, dst: u8, coord: u8, data: u8, handle: u8, dim: SuDim },
}

/// FSETP comparisons, NAK's set_float_cmp_op numbering.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FCmp {
    OrdLt = 1, OrdEq = 2, OrdLe = 3, OrdGt = 4, OrdNe = 5, OrdGe = 6,
    UnordLt = 9, UnordEq = 10, UnordLe = 11, UnordGt = 12, UnordNe = 13, UnordGe = 14,
}

impl FCmp {
    /// The comparison with its operands swapped.
    pub fn flip(self) -> FCmp {
        use FCmp::*;
        match self {
            OrdLt => OrdGt, OrdGt => OrdLt, OrdLe => OrdGe, OrdGe => OrdLe,
            UnordLt => UnordGt, UnordGt => UnordLt, UnordLe => UnordGe, UnordGe => UnordLe,
            x => x,
        }
    }
}

/// ISETP comparisons, NAK's set_int_cmp_op numbering.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ICmp {
    Lt = 1, Eq = 2, Le = 3, Gt = 4, Ne = 5, Ge = 6,
}

impl ICmp {
    pub fn flip(self) -> ICmp {
        use ICmp::*;
        match self {
            Lt => Gt, Gt => Lt, Le => Ge, Ge => Le, x => x,
        }
    }
}

/// The scheduling the hardware leaves to the compiler.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Deps {
    /// Cycles to stall before the next instruction issues (0..=15).
    pub delay: u8,
    pub yld: bool,
    /// Scoreboard signalled when a long op's result is written.
    pub wr: Option<u8>,
    /// Scoreboard signalled when a long op has read its sources.
    pub rd: Option<u8>,
    /// Scoreboards to wait for before issuing, one bit each.
    pub wait: u8,
    pub reuse: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Instr {
    pub op: Op,
    pub deps: Deps,
}

/// The 128 bits being built, low word first.
struct Bits([u32; 4]);

impl Bits {
    fn set(&mut self, lo: usize, width: usize, value: u64) {
        debug_assert!(width == 64 || value < (1u64 << width), "{value:#x} too wide for {width} bits");
        for i in 0..width {
            let bit = lo + i;
            let (w, b) = (bit / 32, bit % 32);
            if (value >> i) & 1 == 1 {
                self.0[w] |= 1 << b;
            } else {
                self.0[w] &= !(1 << b);
            }
        }
    }

    fn bit(&mut self, at: usize, on: bool) {
        self.set(at, 1, on as u64);
    }
}

fn gpr(src: Src) -> u8 {
    match src {
        Src::R(r) | Src::Neg(r) => r,
        Src::Zero => RZ,
        _ => panic!("not a general register: {src:?}"),
    }
}

/// A constant buffer word into the second-source slot (NAK's
/// set_src_cb: the offset at 53:38, the bank at 58:54, bit 91 clear for
/// a bound buffer).
fn cbuf(e: &mut Bits, bank: u8, offset: u16) {
    e.set(38, 16, offset as u64);
    e.set(54, 5, bank as u64);
    e.bit(91, false);
}

/// The ALU's three-source layout: `a` in 31:24 always a register, then
/// the form - `b` a register (form 1), a uniform register (6), an
/// immediate (4) or a constant buffer word (5); or `c` an immediate (2)
/// or a constant buffer word (3) with `b` moved to 71:64.
fn alu(e: &mut Bits, opcode: u16, dst: Option<u8>, a: Option<Src>, b: Option<Src>, c: Option<Src>) {
    if let Some(d) = dst {
        e.set(16, 8, d as u64);
    }
    if let Some(a) = a {
        e.set(24, 8, gpr(a) as u64);
    }
    let form = match c {
        None | Some(Src::R(_)) | Some(Src::Neg(_)) | Some(Src::Zero) => {
            if let Some(c) = c {
                e.set(64, 8, gpr(c) as u64);
            }
            match b {
                None => 1,
                Some(Src::R(_)) | Some(Src::Neg(_)) | Some(Src::Zero) => {
                    e.set(32, 8, gpr(b.unwrap()) as u64);
                    1
                }
                Some(Src::UR(u)) => {
                    e.set(32, 6, u as u64);
                    e.bit(91, true);
                    6
                }
                Some(Src::Imm(i)) => {
                    e.set(32, 32, i as u64);
                    4
                }
                Some(Src::Cb { bank, offset, .. }) => {
                    cbuf(e, bank, offset);
                    5
                }
            }
        }
        Some(Src::Cb { bank, offset, .. }) => {
            cbuf(e, bank, offset);
            if let Some(b) = b {
                e.set(64, 8, gpr(b) as u64);
            }
            3
        }
        Some(Src::Imm(i)) => {
            e.set(32, 32, i as u64);
            if let Some(b) = b {
                e.set(64, 8, gpr(b) as u64);
            }
            2
        }
        Some(Src::UR(u)) => {
            e.set(32, 6, u as u64);
            e.bit(91, true);
            if let Some(b) = b {
                e.set(64, 8, gpr(b) as u64);
            }
            7
        }
    };
    e.set(0, 9, opcode as u64);
    e.set(9, 3, form);
    // Negation modifiers, by the slot each source landed in: src0 72,
    // the 39:32 slot 63, the 71:64 slot 75 (NAK's set_alu_reg).
    // Only where the slot holds a register: in form 4 bits 63:32 are
    // b's immediate, and bit 63 its sign.
    let neg = |s: Option<Src>| matches!(s, Some(Src::Neg(_)) | Some(Src::Cb { neg: true, .. }));
    e.bit(72, neg(a));
    match form {
        2 | 7 => e.bit(75, neg(b)),
        // A third source in the 63:32 slot: its sign at 63, the second's
        // at 75 where it moved.
        3 => {
            e.bit(63, neg(c));
            e.bit(75, neg(b));
        }
        4 => e.bit(75, neg(c)),
        _ => {
            e.bit(63, neg(b));
            e.bit(75, neg(c));
        }
    }
}

/// One instruction, as the four words the hardware fetches.
pub fn encode(i: &Instr) -> [u32; 4] {
    encode_at(i, 0)
}

/// An instruction whose branch target is `rel` 32-bit words from the
/// instruction after it (NAK's get_rel_offset).
fn encode_at(i: &Instr, rel: i64) -> [u32; 4] {
    let mut e = Bits([0; 4]);
    let mut guard: Option<(u8, bool)> = None;
    match i.op {
        Op::Mov { dst, src } => {
            alu(&mut e, 0x002, Some(dst), None, Some(src), None);
            e.set(72, 4, 0xf); // all four quad lanes
        }
        Op::UMov { dst, src } => {
            e.set(0, 12, 0xc82);
            e.set(16, 6, dst as u64);
            let form = match src {
                Src::UR(u) => {
                    e.set(32, 6, u as u64);
                    e.bit(91, true);
                    6
                }
                Src::Zero => {
                    e.set(32, 6, URZ as u64);
                    e.bit(91, true);
                    6
                }
                Src::Imm(v) => {
                    e.set(32, 32, v as u64);
                    4
                }
                Src::R(_) | Src::Neg(_) => panic!("umov from a general register"),
                Src::Cb { .. } => panic!("umov from a constant buffer"),
            };
            e.set(9, 3, form);
        }
        Op::ALd { dst, addr, comps, output, vtx } => {
            e.set(0, 12, 0x321);
            e.set(16, 8, dst as u64);
            e.set(32, 8, vtx as u64); // the vertex (RZ: none)
            e.set(24, 8, RZ as u64); // offset: none
            e.set(40, 10, addr as u64);
            e.set(74, 2, (comps - 1) as u64);
            e.bit(79, output);
        }
        Op::ASt { data, addr, comps, vtx } => {
            e.set(0, 12, 0x322);
            e.set(32, 8, data as u64);
            e.set(64, 8, vtx as u64);
            e.set(24, 8, RZ as u64);
            e.set(40, 10, addr as u64);
            e.set(74, 2, (comps - 1) as u64);
        }
        // NAK OpOut: encode_alu(0x124, dst, handle, stream) with the
        // stream RZ (stream 0 is NAK's Src from 0, the zero register),
        // the kind at 79:78.
        Op::Out { dst, handle, cut } => {
            alu(&mut e, 0x124, Some(dst), Some(Src::R(handle)), Some(Src::Zero), None);
            e.set(78, 2, if cut { 2 } else { 1 });
        }
        // NAK OpOutFinal: the same opcode, no result (RZ), stream RZ,
        // kind 0.
        Op::OutFinal { handle } => {
            alu(&mut e, 0x124, Some(RZ), Some(Src::R(handle)), Some(Src::Zero), None);
        }
        // NAK OpIsberd: 0x923, the index at 31:24; the immediate offset
        // (55:40), size (75:74, 0 = U8), access (77:76, 0 = MAP), skew
        // and output bits all zero.
        Op::Isberd { dst, src } => {
            e.set(0, 12, 0x923);
            e.set(16, 8, dst as u64);
            e.set(24, 8, src as u64);
        }
        // NAK OpIpa: 0x326, the attribute at 71:64, the location at
        // 77:76, the frequency at 79:78, the offset's register at 39:32
        // (RZ for none), no predicate result.
        Op::Ipa { dst, addr, freq, loc, offset } => {
            e.set(0, 12, 0x326);
            e.set(16, 8, dst as u64);
            e.set(64, 8, (addr >> 2) as u64);
            e.set(76, 2, loc as u64);
            e.set(78, 2, freq as u64);
            e.set(32, 8, offset as u64);
            e.set(81, 3, PT as u64);
        }
        // NAK OpPixLd: 0x925, what is read at 80:78, no predicate result.
        Op::PixLd { dst, val } => {
            e.set(0, 12, 0x925);
            e.set(16, 8, dst as u64);
            e.set(78, 3, val as u64);
            e.set(81, 3, PT as u64);
        }
        Op::MuFu { dst, op, src } => {
            alu(&mut e, 0x108, Some(dst), None, Some(src), None);
            e.set(74, 6, op as u64);
        }
        Op::FMul { dst, a, b, rnd, ftz } => {
            alu(&mut e, 0x020, Some(dst), Some(a), Some(b), Some(Src::Zero));
            e.set(78, 2, rnd as u64);
            e.bit(80, ftz);
            e.set(84, 3, 0x4);
        }
        Op::FAdd { dst, a, b, rnd, ftz, sat } => {
            match b {
                Src::R(_) | Src::Neg(_) | Src::Zero => alu(&mut e, 0x021, Some(dst), Some(a), Some(b), None),
                _ => alu(&mut e, 0x021, Some(dst), Some(a), Some(Src::Zero), Some(b)),
            }
            e.bit(77, sat);
            e.set(78, 2, rnd as u64);
            e.bit(80, ftz);
        }
        Op::FMnMx { dst, a, b, max } => {
            alu(&mut e, 0x009, Some(dst), Some(a), Some(b), None);
            // The choosing predicate: PT picks the minimum, !PT the
            // maximum (NAK's OpFMnMx, `min` at 89:87 with not at 90).
            e.set(87, 3, PT as u64);
            e.bit(90, max);
        }
        Op::FFma { dst, a, b, c, rnd, ftz } => {
            alu(&mut e, 0x023, Some(dst), Some(a), Some(b), Some(c));
            e.set(78, 2, rnd as u64);
            e.bit(80, ftz);
        }
        // NAK OpTxq: 0x370 with .B for a bindless handle (the pair
        // [handle, level] in src0), 0xb6f with the constant buffer word
        // otherwise; the query at 63:62.
        Op::Tex { op: TexOp::Txq(q), dst0, dst1, src0, cb, offset, mask, nodep, bindless, .. } => {
            if bindless {
                e.set(0, 12, 0x370);
                e.bit(59, true);
            } else {
                e.set(0, 12, 0xb6f);
                e.set(40, 14, (offset / 4) as u64);
                e.set(54, 5, cb as u64);
            }
            e.set(16, 8, dst0 as u64);
            e.set(64, 8, dst1 as u64);
            e.set(24, 8, src0 as u64);
            e.set(62, 2, q as u64);
            e.set(72, 4, mask as u64);
            e.bit(90, nodep);
        }
        // NAK OpTex, OpTld, OpTld4, OpTxd and OpTmml for SM70-SM90: the
        // opcode by instruction and handle (TexRef::Bindless with .B at
        // 59, or TexRef::CBuf at 58:40), results at 23:16 and 71:64,
        // sources at 31:24 and 39:32, dim 63:61, mask 75:72, then each
        // one's own fields as sm70_encode.rs sets them.
        Op::Tex { op, dst0, dst1, src0, src1, cb, offset, dim, mask, scalar, nodep, bindless, lod_mode, dc, aoffi, .. } => {
            let (bound, free) = match op {
                TexOp::Tex => (0xb60, 0x361),
                TexOp::Tld => (0xb66, 0x367),
                TexOp::Tld4(_) => (0xb63, 0x364),
                TexOp::Txd => (0xb6c, 0x36d),
                TexOp::Tmml => (0xb69, 0x36a),
                TexOp::Txq(_) => unreachable!(),
            };
            if bindless {
                e.set(0, 12, free);
                e.bit(59, true);
            } else {
                e.set(0, 12, bound);
                e.set(40, 14, (offset / 4) as u64);
                e.set(54, 5, cb as u64);
            }
            e.set(16, 8, dst0 as u64);
            e.set(64, 8, dst1 as u64);
            e.set(24, 8, src0 as u64);
            e.set(32, 8, src1 as u64);
            e.set(61, 3, dim as u64);
            e.set(72, 4, mask as u64);
            // TMML has no fault predicate or eviction priority; the
            // others take PT (no fault) and Normal (1).
            if op != TexOp::Tmml {
                e.set(81, 3, PT as u64);
                e.set(84, 3, 1);
            }
            match op {
                TexOp::Tex => {
                    e.bit(60, scalar);
                    e.bit(76, aoffi);
                    e.bit(78, dc);
                    e.set(87, 3, lod_mode as u64);
                }
                TexOp::Tld => {
                    // A fetch's level is always explicit: 1, level zero,
                    // or 3, a level from the sources. Bit 78 is .MS, a
                    // fetch of one sample of a multisampled image
                    // (sm70_encode.rs OpTld: `set_bit(78, self.is_ms)`
                    // below SM120).
                    e.bit(60, scalar);
                    e.bit(76, aoffi);
                    e.bit(78, dc);
                    e.set(87, 3, if lod_mode == 0 { 1 } else { lod_mode } as u64);
                }
                TexOp::Tld4(comp) => {
                    e.bit(60, scalar);
                    e.set(76, 2, aoffi as u64);
                    e.bit(78, dc);
                    e.set(87, 2, comp as u64);
                }
                TexOp::Txd => e.bit(76, aoffi),
                TexOp::Tmml | TexOp::Txq(_) => {}
            }
            e.bit(90, nodep);
        }
        Op::Shf { dst, x, by, right, signed } => {
            let (low, high) = if right { (Src::Zero, Src::R(x)) } else { (Src::R(x), Src::Zero) };
            alu(&mut e, 0x019, Some(dst), Some(low), Some(Src::Imm(by as u32)), Some(high));
            // Data type I32 2 / U32 3 (a left shift is I32 in NAK), wrap,
            // direction, and for right shifts the high word.
            e.set(73, 2, if right && !signed { 3 } else { 2 });
            e.bit(75, true);
            e.bit(76, right);
            e.bit(80, right);
        }
        Op::ShfR { dst, x, by, right, signed } => {
            let (low, high) = if right { (Src::Zero, Src::R(x)) } else { (Src::R(x), Src::Zero) };
            alu(&mut e, 0x019, Some(dst), Some(low), Some(Src::R(by)), Some(high));
            e.set(73, 2, if right && !signed { 3 } else { 2 });
            e.bit(75, false); // clamp, not wrap
            e.bit(76, right);
            e.bit(80, right);
        }
        // NAK sm70_encode.rs OpLop3: 0x012, the table in 79:72, no .PAND,
        // the predicate result to PT and the predicate input false.
        Op::Lop3 { dst, a, b, c, lut } => {
            // The third source is a register or RZ (NAK's legalizer never
            // makes anything else there; form 2, an immediate, is the
            // suspect of 2026-12-25's illegal encoding), and no source
            // has a negation: LOP3 has none, and bits 63 and 75 are its
            // immediate's sign and its table here.
            assert!(!matches!(c, Src::Imm(_) | Src::UR(_)), "LOP3's third source must be a register: {c:?}");
            assert!(!matches!(b, Src::Neg(_)) && !matches!(c, Src::Neg(_)), "LOP3 takes no negated source");
            alu(&mut e, 0x012, Some(dst), Some(a), Some(b), Some(c));
            e.set(72, 8, lut as u64);
            e.bit(80, false);
            e.set(81, 3, PT as u64);
            e.set(87, 3, PT as u64);
            e.bit(90, true);
        }
        // NAK OpI2F (32-bit): 0x106, the source in the second slot,
        // signedness 74, sizes as log2 of bytes at 76:75 (dst) and 85:84
        // (src), rounding 79:78 nearest even.
        Op::I2F { dst, src, signed } => {
            alu(&mut e, 0x106, Some(dst), None, Some(src), None);
            e.bit(74, signed);
            e.set(75, 2, 2);
            e.set(78, 2, 0);
            e.set(84, 2, 2);
        }
        // NAK OpF2I (32-bit): 0x105, destination signedness 72, rounding
        // toward zero (3) at 79:78, no flush-to-zero.
        Op::F2I { dst, src, signed } => {
            alu(&mut e, 0x105, Some(dst), None, Some(src), None);
            e.bit(72, signed);
            e.set(75, 2, 2);
            e.bit(77, false);
            e.set(78, 2, 3);
            e.bit(80, false);
            e.set(84, 2, 2);
        }
        // NAK OpShfl, both lane and c immediate: opcode 0xf89, c at
        // 52:40 (masked to 0x1f1f), lane at 57:53 (masked to 0x1f), op
        // at 59:58, the in-bounds predicate destination 83:81 PT, the
        // source at 31:24.
        Op::Shfl { dst, src, lane, c, mode } => {
            e.set(0, 12, 0xf89);
            e.set(16, 8, dst as u64);
            e.set(24, 8, src as u64);
            e.set(40, 13, (c & 0x1f1f) as u64);
            e.set(53, 5, (lane & 0x1f) as u64);
            e.set(58, 2, mode as u64);
            e.set(81, 3, PT as u64);
        }
        // NAK OpFSwzAdd: 0x822, srcs[0] at 31:24 and srcs[1] at 71:64,
        // the subop at 39:32; ndv 77, rounding 79:78 and ftz 80 clear.
        Op::FSwzAdd { dst, a, b, ops } => {
            e.set(0, 12, 0x822);
            e.set(16, 8, dst as u64);
            e.set(24, 8, a as u64);
            e.set(64, 8, b as u64);
            e.set(32, 8, ops as u64);
        }
        // NAK OpFRnd (32-bit): 0x107, source size 85:84 and destination
        // size 76:75 (log2 bytes, 2), rounding 79:78, flush-to-zero 80.
        Op::FRnd { dst, src, mode } => {
            alu(&mut e, 0x107, Some(dst), None, Some(src), None);
            e.set(75, 2, 2);
            e.set(78, 2, mode as u64);
            e.bit(80, false);
            e.set(84, 2, 2);
        }
        // NAK OpIAdd3: 0x010, the ALU layout; both carry-ins the false
        // predicate (PT, not) at 89:87/90 and 79:77/80, both carry-outs
        // PT at 83:81 and 86:84.
        Op::IAdd3 { dst, a, b, c } => {
            alu(&mut e, 0x010, Some(dst), Some(a), Some(b), Some(c));
            e.set(87, 3, PT as u64);
            e.bit(90, true);
            e.set(77, 3, PT as u64);
            e.bit(80, true);
            e.set(81, 3, PT as u64);
            e.set(84, 3, PT as u64);
        }
        Op::IMad { dst, a, b, c, signed } => {
            alu(&mut e, 0x024, Some(dst), Some(a), Some(b), Some(c));
            e.set(81, 3, PT as u64); // no carry-out predicate
            e.bit(73, signed);
        }
        Op::Ldc { dst, cb, offset, mem, index } => {
            e.set(0, 12, 0xb82);
            e.set(16, 8, dst as u64);
            e.set(24, 8, index as u64);
            e.set(38, 16, offset as u64);
            e.set(54, 5, cb as u64);
            // Memory type: B32 4, B64 5. Mode 79:78 indexed (0);
            // bit 91 clear: a bound buffer, not a bindless handle.
            e.set(73, 3, mem as u64);
        }
        Op::Label(_) => {}
        Op::Bra { cond, .. } => {
            e.set(0, 12, 0x947);
            e.bit(32, false); // not .U
            e.set(87, 3, PT as u64);
            e.set(34, 48, rel as u64 & ((1u64 << 48) - 1));
            guard = cond;
        }
        Op::Kill { cond } => {
            e.set(0, 12, 0x95b);
            e.set(87, 3, PT as u64);
            guard = cond;
        }
        Op::BSsy { bar, .. } => {
            e.set(0, 12, 0x945);
            e.set(16, 4, bar as u64);
            e.set(34, 30, rel as u64 & ((1u64 << 30) - 1));
            e.set(87, 3, PT as u64);
        }
        Op::BSync { bar } => {
            e.set(0, 12, 0x941);
            e.set(16, 4, bar as u64);
            e.set(87, 3, PT as u64);
        }
        // NAK OpBreak: 0x942, the barrier at 19:16 (in and out the same),
        // the predicate at 89:87 (PT).
        Op::Break { bar } => {
            e.set(0, 12, 0x942);
            e.set(16, 4, bar as u64);
            e.set(87, 3, PT as u64);
        }
        Op::BClear { bar } => {
            e.set(0, 12, 0x355);
            e.set(16, 8, RZ as u64);
            e.set(24, 4, bar as u64);
            e.bit(84, true);
        }
        Op::FSetP { dst, a, b, cmp, abs } => {
            alu(&mut e, 0x00b, None, Some(a), Some(b), None);
            e.bit(73, abs);
            e.set(81, 3, dst as u64);
            e.set(84, 3, PT as u64); // no second destination
            e.set(87, 3, PT as u64); // accumulate with true, AND
            e.set(74, 2, 0);
            e.set(76, 4, cmp as u64);
        }
        // NAK OpF2F (32 bits or less): 0x104, the source in the second
        // slot with an F16 swizzle at 61:60 (H0 0, H1 1), destination size
        // 76:75 (log2 bytes: 2), source size 85:84 (1), rounding 79:78
        // and flush-to-zero 80 clear.
        Op::F2F16 { dst, src, high } => {
            alu(&mut e, 0x104, Some(dst), None, Some(src), None);
            e.set(60, 2, high as u64);
            e.set(75, 2, 2);
            e.set(78, 2, 0);
            e.bit(80, false);
            e.set(84, 2, 1);
        }
        // NAK OpF2FP (not uniform): 0x03e with the third source RZ, no
        // .MERGE_C (78) or .H1 (72), rounding at 80:79 nearest even.
        Op::F2FP { dst, a, b } => {
            alu(&mut e, 0x03e, Some(dst), Some(a), Some(b), Some(Src::Zero));
            e.bit(78, false);
            e.bit(72, false);
            e.set(79, 2, 0);
        }
        Op::ISetP { dst, a, b, cmp, signed } => {
            alu(&mut e, 0x00c, None, Some(a), Some(b), None);
            e.set(68, 3, PT as u64); // low_cmp: true
            e.bit(73, signed);
            e.set(74, 2, 0);
            e.set(76, 3, cmp as u64);
            e.set(81, 3, dst as u64);
            e.set(84, 3, PT as u64);
            e.set(87, 3, PT as u64);
        }
        // NAK OpSel: 0x007, the condition at 89:87 with its not at 90.
        Op::Sel { dst, a, b, cond } => {
            alu(&mut e, 0x007, Some(dst), Some(a), Some(b), None);
            e.set(87, 3, cond.0 as u64);
            e.bit(90, cond.1);
        }
        // NAK OpIMnMx: 0x017, the choosing predicate at 89:87 (PT picks
        // the minimum, !PT the maximum, as FMNMX), signedness at 73.
        Op::IMnMx { dst, a, b, max, signed } => {
            alu(&mut e, 0x017, Some(dst), Some(a), Some(b), None);
            e.set(87, 3, PT as u64);
            e.bit(90, max);
            e.bit(73, signed);
        }
        // NAK OpPLop3 (warp form): 0x81c; sources 0, 1, 2 at 89:87,
        // 79:77, 70:68 with their nots at 90, 80, 71; the first table's
        // low three bits at 66:64 and high five at 76:72; the second
        // table (for the second destination, unused: PT, constant
        // false) at 23:16; destinations at 83:81 and 86:84.
        Op::PLop3 { dst, a, b, lut } => {
            e.set(0, 12, 0x81c);
            e.set(87, 3, a as u64);
            e.bit(90, false);
            e.set(77, 3, b as u64);
            e.bit(80, false);
            e.set(68, 3, PT as u64);
            e.bit(71, false);
            e.set(64, 3, (lut & 7) as u64);
            e.set(72, 5, (lut >> 3) as u64);
            e.set(16, 8, 0);
            e.set(81, 3, dst as u64);
            e.set(84, 3, PT as u64);
        }
        // NAK OpIMad64: IMAD's layout under 0x025, c a register pair
        // (never an immediate), no carry-out predicate.
        Op::IMadWide { dst, a, b, c, signed } => {
            alu(&mut e, 0x025, Some(dst), Some(a), Some(b), Some(Src::R(c)));
            e.set(81, 3, PT as u64);
            e.bit(73, signed);
        }
        // NAK OpLd, MemSpace::Global with UGPRs (SM73+): 0x981; the
        // address pair at 31:24 with its 64-bit bit 90; URZ at 37:32,
        // counted 64-bit (bit 72); the load predicate at 66:64 stored
        // backwards (7 - P, so PT is 0) with its not at 67; no fault
        // predicate (PT at 83:81); type 75:73, order 80:77 strong GPU
        // (7 on SM80+), eviction 86:84 normal; the offset in 63:40;
        // bit 91, UGPR mode.
        Op::Ldg { dst, addr, offset, mem, pred, constant } => {
            e.set(0, 12, 0x981);
            e.set(16, 8, dst as u64);
            e.set(24, 8, addr as u64);
            e.bit(90, addr != RZ);
            e.set(32, 6, URZ as u64);
            e.bit(72, true);
            let (p, not) = pred.unwrap_or((PT, false));
            e.set(64, 3, (7 - p) as u64);
            e.bit(67, not);
            e.set(81, 3, PT as u64);
            e.set(73, 3, mem as u64);
            // The memory order, SM80's four bits (NAK set_mem_order):
            // 0x4 constant, 0x7 strong at GPU scope.
            e.set(77, 4, if constant { 0x4 } else { 0x7 });
            e.set(84, 3, 1);
            e.set(40, 24, (offset as u32 & 0xff_ffff) as u64);
            e.bit(91, true);
        }
        // NAK OpSt, global: 0x986, the address as LDG's, URZ at 69:64
        // (64-bit, bit 72), the data at 39:32.
        Op::Stg { addr, offset, data, mem, guard: g } => {
            e.set(0, 12, 0x986);
            e.set(24, 8, addr as u64);
            e.bit(90, addr != RZ);
            e.set(64, 6, URZ as u64);
            e.bit(72, true);
            e.set(73, 3, mem as u64);
            e.set(77, 4, 0x7);
            e.set(84, 3, 1);
            e.set(32, 8, data as u64);
            e.set(40, 24, (offset as u32 & 0xff_ffff) as u64);
            e.bit(91, true);
            guard = g;
        }
        // NAK OpAtom, global, with a destination: 0x9a8 (UGPR form), the
        // op at 90:87; the address at 31:24 with its 64-bit bit at 70
        // and URZ at 69:64 (bit 72); compare-and-swap is 0x3a9, the
        // comparand at 39:32 and the data at 71:64, the address's size
        // bit then at 72. Type 75:73, order 80:77 strong GPU, eviction
        // normal, no fault predicate.
        Op::AtomG { dst, addr, offset, data, cmp, op, ty, guard: g } => {
            e.set(16, 8, dst as u64);
            e.set(24, 8, addr as u64);
            match cmp {
                Some(c) => {
                    e.set(0, 12, 0x3a9);
                    e.bit(72, addr != RZ);
                    e.set(32, 8, c as u64);
                    e.set(64, 8, data as u64);
                }
                None => {
                    e.set(0, 12, 0x9a8);
                    e.set(87, 4, op as u64);
                    e.bit(70, addr != RZ);
                    e.set(64, 6, URZ as u64);
                    e.bit(72, true);
                    e.set(32, 8, data as u64);
                    e.bit(91, true);
                }
            }
            e.set(40, 24, (offset as u32 & 0xff_ffff) as u64);
            e.set(81, 3, PT as u64);
            e.set(73, 3, ty as u64);
            e.set(77, 4, 0x7);
            e.set(84, 3, 1);
            guard = g;
        }
        // NAK OpLd, shared: 0x984, the address at 31:24, URZ at 37:32,
        // type 75:73, offset stride 79:78 (x1, 0), bit 87 clear, UGPR
        // mode at 91. No order or eviction fields.
        Op::Lds { dst, addr, offset, mem } => {
            e.set(0, 12, 0x984);
            e.set(16, 8, dst as u64);
            e.set(24, 8, addr as u64);
            e.set(32, 6, URZ as u64);
            e.set(73, 3, mem as u64);
            e.set(78, 2, 0);
            e.set(40, 24, (offset as u32 & 0xff_ffff) as u64);
            e.bit(91, true);
        }
        // NAK OpSt, shared: 0x988, URZ at 69:64, the data at 39:32.
        Op::Sts { addr, offset, data, mem } => {
            e.set(0, 12, 0x988);
            e.set(24, 8, addr as u64);
            e.set(64, 6, URZ as u64);
            e.set(32, 8, data as u64);
            e.set(73, 3, mem as u64);
            e.set(78, 2, 0);
            e.set(40, 24, (offset as u32 & 0xff_ffff) as u64);
            e.bit(91, true);
        }
        // NAK OpAtom, shared: 0x98c (UGPR form, URZ at 69:64, bit 91),
        // the op at 90:87, the data at 39:32; compare-and-swap 0x38d,
        // the comparand at 39:32 and the data at 71:64.
        Op::AtomS { dst, addr, offset, data, cmp, op, ty } => {
            e.set(16, 8, dst as u64);
            e.set(24, 8, addr as u64);
            match cmp {
                Some(c) => {
                    e.set(0, 12, 0x38d);
                    e.set(32, 8, c as u64);
                    e.set(64, 8, data as u64);
                }
                None => {
                    e.set(0, 12, 0x98c);
                    e.set(64, 6, URZ as u64);
                    e.bit(91, true);
                    e.set(32, 8, data as u64);
                    e.set(87, 4, op as u64);
                }
            }
            e.set(40, 24, (offset as u32 & 0xff_ffff) as u64);
            e.set(78, 2, 0);
            e.set(73, 3, ty as u64);
        }
        // NAK OpS2R (not uniform): 0x919, the register index at 79:72.
        Op::S2R { dst, sr } => {
            e.set(0, 12, 0x919);
            e.set(16, 8, dst as u64);
            e.set(72, 8, sr as u64);
        }
        // NAK OpCS2R: 0x805, the register index at 79:72, .64 at 80.
        Op::Cs2r { dst, sr, wide } => {
            e.set(0, 12, 0x805);
            e.set(16, 8, dst as u64);
            e.set(72, 8, sr as u64);
            e.bit(80, wide);
        }
        // NAK OpBar: 0xb1d, every other field zero - BAR.SYNC on
        // barrier 0 for every thread.
        Op::Bar => {
            e.set(0, 12, 0xb1d);
        }
        // NAK OpMemBar: 0x992, not MMIO (72), the scope at 78:76, not
        // .SC (80).
        Op::MemBar { scope, guard: g } => {
            e.set(0, 12, 0x992);
            e.bit(72, false);
            e.set(76, 3, scope as u64);
            e.bit(80, false);
            guard = g;
        }
        // NAK OpPopC: 0x109, the source in the second slot, its bitwise
        // not at 63 (clear).
        Op::PopC { dst, src } => {
            alu(&mut e, 0x109, Some(dst), None, Some(src), None);
            e.bit(63, false);
        }
        // NAK OpBRev: 0x101, the source in the second slot as POPC's is.
        Op::BRev { dst, src } => {
            alu(&mut e, 0x101, Some(dst), None, Some(src), None);
        }
        // NAK OpIAbs: 0x013, the source in the second slot.
        Op::IAbs { dst, src } => {
            alu(&mut e, 0x013, Some(dst), None, Some(src), None);
        }
        // NAK OpFlo: 0x100, the source in the second slot, no predicate
        // destination (PT at 83:81), .SH at 74, .S32 at 73, no bitwise not
        // at 63.
        Op::Flo { dst, src, signed, shift } => {
            alu(&mut e, 0x100, Some(dst), None, Some(src), None);
            e.set(81, 3, PT as u64);
            e.bit(74, shift);
            e.bit(73, signed);
            e.bit(63, false);
        }
        // NAK OpBMsk: 0x01b, position first, width second, .W at 75 (the
        // wrapping form nir_op_bfm wants: both operands taken mod 32).
        Op::BMsk { dst, pos, width } => {
            alu(&mut e, 0x01b, Some(dst), Some(pos), Some(width), None);
            e.bit(75, true);
        }
        // NAK OpCCtl, global: 0x98f, the address RZ at 31:24 with no
        // offset (63:32), the op at 90:87 (IVALL 4, WBALL 7).
        Op::CCtl { op } => {
            e.set(0, 12, 0x98f);
            e.set(24, 8, RZ as u64);
            e.set(87, 4, op as u64);
        }
        // NAK OpSuLd, OpSuSt and OpSuAtom for SM70-SM90 (sm70_encode.rs):
        // the coordinates at 31:24, the data at 39:32, the handle - a
        // register, the header index - at 71:64, the shape at 63:61,
        // order 80:77 strong GPU (7 on SM80+, NAK's choice for every
        // image access it does not know to be read-only), eviction 86:84
        // normal (1). SULD.D 0x998 and SUST.D 0x99c carry the channel
        // mask at 75:72; SULD and SUATOM no fault predicate (PT at
        // 83:81). SUATOM with a result 0x394, its op at 90:87 (NAK's
        // set_atom_op), CAS 0x396 with no op field; .BA (72) clear and
        // the type at 75:73 (U32 0, S32 1, F32 3 - set_atom_type, su).
        Op::Su { op, dst, coord, data, handle, dim } => {
            match op {
                SuOp::Ld { mask } => {
                    debug_assert!(matches!(mask, 1 | 3 | 15));
                    e.set(0, 12, 0x998);
                    e.set(72, 4, mask as u64);
                    e.set(16, 8, dst as u64);
                    e.set(81, 3, PT as u64);
                }
                SuOp::St { mask } => {
                    debug_assert!(matches!(mask, 1 | 3 | 15));
                    e.set(0, 12, 0x99c);
                    e.set(72, 4, mask as u64);
                    e.set(32, 8, data as u64);
                }
                SuOp::Atom { op, ty } => {
                    if op == Atom::CmpExch {
                        e.set(0, 12, 0x396);
                    } else {
                        e.set(0, 12, 0x394);
                        e.set(87, 4, op as u64);
                    }
                    e.set(16, 8, dst as u64);
                    e.set(32, 8, data as u64);
                    e.set(81, 3, PT as u64);
                    e.bit(72, false);
                    e.set(73, 3, ty as u64);
                }
            }
            e.set(24, 8, coord as u64);
            e.set(64, 8, handle as u64);
            e.set(61, 3, dim as u64);
            e.set(77, 4, 0x7);
            e.set(84, 3, 1);
        }
        Op::Exit => {
            e.set(0, 12, 0x94d);
            e.set(87, 3, PT as u64);
        }
        Op::Nop => {
            e.set(0, 12, 0x918);
        }
    }
    // The guard predicate (always true unless the op carries one), then
    // the scheduling.
    let (p, not) = guard.unwrap_or((PT, false));
    e.set(12, 3, p as u64);
    e.bit(15, not);
    let d = i.deps;
    e.set(105, 4, d.delay as u64);
    e.bit(109, d.yld);
    e.set(110, 3, d.wr.unwrap_or(7) as u64);
    e.set(113, 3, d.rd.unwrap_or(7) as u64);
    e.set(116, 6, d.wait as u64);
    e.set(122, 4, d.reuse as u64);
    e.0
}

/// The general registers a fixed-latency ALU operation reads in each of
/// the three operand slots the reuse bits name - a at bit 122, b at 123,
/// c at 124 - and the register it writes. The slot is the operand's
/// place in the operation, not the field holding it: FFMA R4, R5, R6,
/// c[3][0x10] carries R6 in bits 71:64 and its reuse at 123, and FFMA
/// R4, R5, 1, R7 carries R7 there with its reuse at 124 (nvdisasm, SM86,
/// 2026-12-27) - all but FADD, below. None for every operation not
/// listed: what reads late, or reads pairs, keeps no reuse.
pub fn reuse_slots(op: &Op) -> Option<([Option<u8>; 3], Option<u8>)> {
    let r = |s: Src| match s {
        Src::R(x) | Src::Neg(x) if x != RZ => Some(x),
        _ => None,
    };
    let reg = |s: Src| matches!(s, Src::R(_) | Src::Neg(_) | Src::Zero);
    Some(match *op {
        Op::Mov { dst, src } => ([None, r(src), None], Some(dst)),
        Op::FMul { dst, a, b, .. } => ([r(a), r(b), None], Some(dst)),
        // FADD reads its second register through the third port: FADD
        // R0, R1, R2 marks R2 with bit 124, and bit 123 is no encoding
        // at all (nvdisasm, every form, 2026-12-27).
        Op::FAdd { dst, a, b, .. } => ([r(a), None, if reg(b) { r(b) } else { None }], Some(dst)),
        Op::FMnMx { dst, a, b, .. } | Op::Sel { dst, a, b, .. } | Op::IMnMx { dst, a, b, .. } => {
            ([r(a), r(b), None], Some(dst))
        }
        Op::FFma { dst, a, b, c, .. } | Op::IMad { dst, a, b, c, .. } | Op::IAdd3 { dst, a, b, c }
        | Op::Lop3 { dst, a, b, c, .. } => ([r(a), r(b), r(c)], Some(dst)),
        Op::FSetP { a, b, .. } | Op::ISetP { a, b, .. } => ([r(a), r(b), None], None),
        _ => return None,
    })
}

/// A whole program, as words.
/// The program: labels take no space; branch targets resolved to word
/// offsets from the instruction after the branch.
pub fn encode_all(instrs: &[Instr]) -> alloc::vec::Vec<u32> {
    let mut at = alloc::collections::BTreeMap::new();
    let mut n = 0i64;
    for i in instrs {
        match i.op {
            Op::Label(l) => {
                at.insert(l, n);
            }
            _ => n += 1,
        }
    }
    let mut out = alloc::vec::Vec::new();
    let mut k = 0i64;
    for i in instrs {
        let target = match i.op {
            Op::Label(_) => continue,
            Op::Bra { to, .. } | Op::BSsy { to, .. } => Some(*at.get(&to).expect("a branch to no label")),
            _ => None,
        };
        let rel = target.map(|t| (t - k - 1) * 4).unwrap_or(0);
        out.extend_from_slice(&encode_at(i, rel));
        k += 1;
    }
    out
}
