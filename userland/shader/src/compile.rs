//! SPIR-V to SM86: lowering, register allocation, scheduling, header.
//!
//! The shape is the textbook one, kept small enough to read in one go:
//!
//! 1. **Lower** the SPIR-V body to a list of operations on scalar values
//!    (`Ir`), each value numbered once, with every call inlined; control
//!    flow becomes labels, branches and barriers (CONTROL_FLOW.md).
//!    Interface loads become attribute loads (vertex) or interpolations
//!    (pixel); interface stores are collected and written once at the
//!    end. Copies lowering left that change nothing are then removed.
//! 2. **Allocate** registers in one pass: a value takes the lowest free
//!    register (or block, for a load of several words), gives it back
//!    after its last use, and a store whose words already sit in a run
//!    of registers is stored from where they are.
//! 3. **Schedule**: the stall counts and scoreboards the hardware leaves
//!    to the compiler. The rule is NAK's, read back out of its output on
//!    this card: a long-latency op takes the lowest free scoreboard and
//!    a wait frees it; fixed latencies are covered by stalls (Ampere's
//!    table, from NAK's sm80_instr_latencies.rs); an instruction that
//!    sets a scoreboard the next one waits on stalls two.
//! 4. **Header**: what the shader reads and writes, for the hardware.

use crate::encode::{Atom, AtomTy, Deps, FCmp, Freq, ICmp, Instr, Loc, Mem, MuFu, Op, PixVal, Round, Scope, Src, SuDim, SuOp, TexDim, TexOp};
use crate::spirv::{self, op, Id, Inst, Module, Type};
use crate::sph::{Header, PixelImap, Stage};
use alloc::collections::{BTreeMap, BTreeSet, BinaryHeap};
use core::cmp::Reverse;
use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

mod check;
mod image;
mod memory;
mod pressure;
mod relieve;
mod run;
mod sample;
mod shared_check;
use image::{Comp, ImageKind};
pub use memory::NUM_WORKGROUPS_AT;
pub use pressure::{allocation_checked, pressure};
pub use run::{relief_agrees, Agreed};
pub use shared_check::{
    read_shared_record, shared_limit, SharedRecord, SHARED_CHECK_AT, SHARED_CHECK_BYTES, SHARED_GRANULE,
    SHARED_RECORD_MAGIC, SHARED_RECORD_WORDS,
};

/// What the card runs: the program header, the code, and how many
/// registers a thread needs (SET_PIPELINE_REGISTER_COUNT). A compute
/// shader has no header; what its dispatch's QMD needs is `compute`.
pub struct Compiled {
    pub stage: Stage,
    pub header: [u32; 32],
    pub code: Vec<u32>,
    pub registers: u32,
    pub compute: Option<ComputeInfo>,
    /// A vertex or geometry shader writes the layer (RT_ARRAY_INDEX):
    /// as the last stage before the rasterizer, the draw takes the
    /// layer from it (SET_RT_LAYER's GEOMETRY_SHADER_SELECTS_LAYER, as
    /// NVK sets it from NAK's writes_layer).
    pub writes_layer: bool,
    /// The colour components a pixel shader writes, four bits a target
    /// (red lowest), as its header's OMAP_TARGET: what a draw may write
    /// at all, and whether target 1 holds a dual-source blend's second
    /// colour (location 0 index 1). Zero for any other stage.
    pub color_outputs: u32,
    /// A pixel shader that runs once for each sample of a pixel, because
    /// of what it reads: which sample it is (SampleId), where that is
    /// (SamplePosition), or an input interpolated at the sample (the
    /// Sample decoration) - Vulkan's rule, and NIR's uses_sample_shading
    /// as NVK takes it. The pipeline then runs it as many times a pixel
    /// as there are samples, whatever it says of sample shading itself.
    pub per_sample: bool,
    /// A pixel shader that writes the sample mask (its header's
    /// OMAP_SAMPLE_MASK): the samples of those it covers that are written.
    pub writes_sample_mask: bool,
    /// With the shared memory check (`Options::shared_check`), each
    /// site's instruction - the index in `code`, sixteen bytes an
    /// instruction - by site number, the number a record names. Empty
    /// without the check.
    pub shared_sites: Vec<u32>,
}

/// What a compile may be asked for beyond the module, its layout and
/// its specialization. The default is the plain compile.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Options {
    /// A compute shader's every shared memory access checked first, and
    /// a thread about to run past the end recording what it was about
    /// to do before doing it anyway (compile/shared_check.rs). Off, the
    /// code is the plain compile's, byte for byte.
    pub shared_check: bool,
    /// Bit 80 set on every BAR - an experiment, not a default. NAK
    /// encodes BAR.SYNC as the opcode alone; NVIDIA's compiler's
    /// `BAR.SYNC.DEFER_BLOCKING 0x0`, as remembered from its disassembly,
    /// has bit 80 set too. On the card our barrier let one warp through
    /// before the other arrived (VKCOMPUTE steps 7 and 8, 2026-12-25);
    /// VKCOMPUTE step 12 asks for this (`BAR_BIT80_SPEC_ID`) to see
    /// whether that bit is the difference.
    pub bar_bit80: bool,
    /// Shared loads and stores in the form NVIDIA's compiler gives them
    /// - an experiment, not a default. We (as NAK) use the uniform
    /// register form: STS 0x988 and LDS 0x984 with bit 91 set, the
    /// address RZ + URZ + offset. ptxas gives STS 0x388 and LDS with bit
    /// 91 clear, the address a register plus offset. VKCOMPUTE's failing
    /// barrier steps all keep their shared word at a constant address -
    /// RZ + URZ - and so does the count M&M read as garbage; step 20 asks
    /// for this (`SHARED_PLAIN_SPEC_ID`) to see whether the form is it.
    pub shared_plain: bool,
    /// A pixel shader's pipeline: the samples a pixel has
    /// (rasterizationSamples; zero is one). Where a sample is in its
    /// pixel is Vulkan's standard location for that count
    /// (`sample_location`), which is where the driver puts them.
    pub samples: u8,
    /// The pipeline asks for sample shading (sampleShadingEnable): every
    /// input is interpolated where this run of the shader shades, not at
    /// the pixel's centre, and the sample mask read is this run's samples
    /// (NAK's `force_sample_shading`).
    pub force_sample_shading: bool,
    /// With `force_sample_shading`, how many times the shader runs for a
    /// pixel (`shading_passes` of the samples and minSampleShading; zero
    /// is one): which samples each run covers follows from it
    /// (`pass_samples`).
    pub passes: u8,
    /// Nothing made again where it is read (compile/relieve.rs): the
    /// values a shader holds at its peak stay held, as before that
    /// pass. For telling its work apart from the rest on the card - the
    /// same shader both ways - and what a test asks for to see what the
    /// pass did (`NO_RELIEF_SPEC_ID`).
    pub hold: bool,
    /// The registers to declare for a thread, when that is more than
    /// the code needs (zero: what it needs) - an experiment, not a
    /// default. The card gives every thread the registers its program
    /// declares, out of one file an SM's threads share, and so runs
    /// fewer threads at once the more are declared: the same code
    /// declared at 32, 64, 128 and 250 shows on the card what a
    /// register costs, which nothing on the build machine can.
    /// VKCOMPUTE's sweep asks for this (`REGISTERS_SPEC_ID`).
    pub registers: u8,
}

/// Vulkan's standard sample locations for one sample and for four, in
/// sixteenths of a pixel from its upper left: the centre; and (0.375,
/// 0.125), (0.875, 0.375), (0.125, 0.625), (0.625, 0.875). The driver
/// sets the card's to these with every draw (nvpush's
/// `blend::sample_locations`, which the driver checks this against), so
/// what a shader is told of a sample's place is where it is. NVK loads
/// the same numbers into a table the shader reads; here they are
/// constants of the compile, since a pipeline's sample count is.
pub const fn sample_location(samples: u8, s: u32) -> (u32, u32) {
    if samples == 4 {
        [(6, 2), (14, 6), (2, 10), (10, 14)][(s & 3) as usize]
    } else {
        (8, 8)
    }
}

/// How many times a pixel shader runs for a pixel of `samples` samples
/// when a pipeline asks for sample shading with `min_sample_shading`:
/// the least power of two that is at least samples x minSampleShading,
/// as NVK works it out (nvk_mme_anti_alias_min_sample_shading and its
/// SET_ANTI_ALIAS macro: the samples' log2 less the floor of the log2 of
/// 1 / minSampleShading, that reciprocal held between 1 and 16, and
/// never less than one run).
pub fn shading_passes(samples: u32, min_sample_shading: f32) -> u32 {
    let samples_log2 = samples.max(1).ilog2();
    let rcp = (1.0 / min_sample_shading.clamp(0.0, 1.0)).clamp(1.0, 16.0);
    let rcp_log2 = (rcp as u32).max(1).ilog2();
    1 << samples_log2.saturating_sub(rcp_log2)
}

/// The samples of a pixel one run of the pixel shader covers, when it
/// runs `passes` times for a pixel of `samples`, for the run whose
/// index (PIXLD's MY_INDEX) is `index` - a bit a sample. What NVK's
/// SET_ANTI_ALIAS macro loads into the table its shaders read
/// (nvk_mme_set_anti_alias, nvk_cmd_set_sample_layout): one run a
/// sample, the sample itself; one run a pixel, all of them; and for two
/// runs over the 2x2 of four samples the pairs 0x5 and 0xa - samples 0
/// and 2, then 1 and 3 - its scratch words 0x000a0005, two sixteen-bit
/// masks a word, by index. None for a combination with no table here.
pub const fn pass_samples(samples: u32, passes: u32, index: u32) -> Option<u32> {
    if passes <= 1 {
        Some(0xffff)
    } else if passes >= samples {
        Some(1 << (index & 15))
    } else if samples == 4 && passes == 2 {
        Some(if index & 1 == 0 { 0x5 } else { 0xa })
    } else {
        None
    }
}

/// The specialization constant by which a program asks for
/// `Options::shared_plain` on one pipeline.
pub const SHARED_PLAIN_SPEC_ID: u32 = 0x4d55_0388;

/// The specialization constant by which a program asks the driver to
/// compile one compute pipeline without the shared memory check - for a
/// hardware experiment the check's own code would change (VKCOMPUTE
/// step 21).
pub const NO_SHARED_CHECK_SPEC_ID: u32 = 0x4d55_0c0f;

/// A specialization constant ID no shader declares, by which a program
/// asks the driver for `Options::bar_bit80` on one pipeline.
pub const BAR_BIT80_SPEC_ID: u32 = 0x4d55_0080;
/// The specialization constant that asks for `Options::hold`.
pub const NO_RELIEF_SPEC_ID: u32 = 0x4d55_0a9a;
/// The specialization constant whose value is `Options::registers`.
pub const REGISTERS_SPEC_ID: u32 = 0x4d55_0ec0;

/// The colour targets a pixel shader can write (SPHV3_T2's OMAP_TARGET
/// has eight; NVK_MAX_RTS).
pub const MAX_COLOR_TARGETS: u32 = 8;

/// The register a pixel shader leaves output word `key` (4 * target +
/// component) in, `keys` being every word it writes: each target with
/// any component written takes the next four registers, in target order,
/// and a target with none takes none - NAK's copy_fs_outputs_nv ("even
/// though the mask is per-component, the actual output space is
/// per-output vec4s"), whose registers the hardware reads by OMAP_TARGET.
/// Location 2 alone is R0..R3, not R8..R11.
///
/// One rule, `pixel_output_registers`, which the compiler uses: this is
/// the same answer for one colour word, kept for the tests that state
/// the rule on its own.
pub fn output_register(keys: &[u16], key: u16) -> u8 {
    let (regs, _, _) = pixel_output_registers(keys.iter().copied().filter(|&k| k < 32));
    regs[(key / 4) as usize] + (key % 4) as u8
}

/// A compute shader's facts for the QMD: the workgroup size, the bytes
/// of shared memory a workgroup needs, and whether it waits at a
/// barrier.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ComputeInfo {
    pub local_size: [u32; 3],
    pub shared_bytes: u32,
    pub barriers: bool,
}

impl Compiled {
    /// Header then code, as bytes: the blob a pipeline points at. A
    /// compute shader's is its code alone.
    pub fn bytes(&self) -> Vec<u8> {
        let header: &[u32] = if self.stage == Stage::Compute { &[] } else { &self.header };
        header.iter().chain(self.code.iter()).flat_map(|w| w.to_le_bytes()).collect()
    }
}

// ---- the intermediate form ------------------------------------------------

type V = u32;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Val {
    Imm(u32),
    /// A value negated: free as an ALU source (a modifier bit), made
    /// real only where a modifier cannot go (stores, outputs, samples).
    N(V),
    V(V),
    /// A constant buffer word the instruction reads itself, negated when
    /// `neg`: put in only by `fold_constants`, just before allocation,
    /// and only where the encoding takes one (`Src::Cb`).
    C { cb: u8, offset: u16, neg: bool },
}

#[derive(Clone, Debug)]
enum Ir {
    /// Load attribute words from `addr` into consecutive values - of
    /// the vertex whose handle `vtx` holds (a geometry shader's input
    /// vertex, from ISBERD), or the shader's own.
    Ald { dst: Vec<V>, addr: u16, vtx: Option<V> },
    /// Interpolate attribute `addr`, at `loc` of the pixel; with
    /// `Loc::Offset`, the packed offset in `offset`.
    Ipa { dst: V, addr: u16, freq: Freq, loc: Loc, offset: Option<V> },
    /// PIXLD: the samples covered, or this run's index among the pixel's.
    PixLd { dst: V, val: PixVal },
    /// A special function (reciprocal, square root, exp2, ...).
    MuFu { dst: V, op: MuFu, src: Val },
    /// The smaller (or with `max` the larger) of two values.
    FMnMx { dst: V, a: Val, b: Val, max: bool },
    Mov { dst: V, src: Val },
    FMul { dst: V, a: Val, b: Val, rnd: Round, ftz: bool },
    FAdd { dst: V, a: Val, b: Val, sat: bool },
    /// a * b + c, rounded once.
    FFma { dst: V, a: Val, b: Val, c: Val },
    /// Load `dst.len()` (1 or 2) words of constant buffer `cb` from
    /// byte `offset`.
    Ldc { dst: Vec<V>, cb: u8, offset: u16, mem: Mem, index: Option<Val> },
    /// a * b + c on integers.
    IMad { dst: V, a: Val, b: Val, c: Val },
    /// A shift by a constant.
    Shf { dst: V, x: V, by: u8, right: bool, signed: bool },
    /// A shift by a value (clamped: 32 or more gives 0 or the sign).
    ShfR { dst: V, x: V, by: V, right: bool, signed: bool },
    /// A bitwise function of `a` and up to two more sources, by truth
    /// table (a = 0xf0, b = 0xcc, c = 0xaa). At most one of `b` and `c`
    /// a constant other than zero.
    Lop3 { dst: V, a: V, b: Val, c: Val, lut: u8 },
    /// Integer to float (`to_float`) or float to integer, 32-bit.
    Cvt { dst: V, src: V, to_float: bool, signed: bool, frnd: Option<u8> },
    /// A value from another lane of the warp: SHFL with an immediate
    /// lane and clamp/segment word, `mode` 0 index, 1 up, 2 down, 3
    /// butterfly (lane XOR `lane`).
    Shfl { dst: V, src: V, lane: u8, c: u16, mode: u8 },
    /// FSWZADD: per lane of a quad, `a` and `b` added or subtracted as
    /// `ops` says (two bits a lane, lane 0 in the top pair: 0 add, 1
    /// subtract-left, 2 subtract-right, 3 move-left).
    FSwzAdd { dst: V, a: V, b: V, ops: u8 },
    /// The high 32 bits of the 64-bit product a * b (IMAD.WIDE).
    IMulHi { dst: V, a: V, b: Val, signed: bool },
    /// A half-precision float in the low (or `high`) half of `src`,
    /// widened (F2F.F32.F16).
    F2F16 { dst: V, src: V, high: bool },
    /// Two floats rounded to halves and packed, `a` high and `b` low
    /// (F2FP.PACK_AB).
    F2FP { dst: V, a: V, b: Val },
    /// Control flow: a block's start, a branch (on a predicate value,
    /// negated or not), demote, reconvergence, a no-op for BSSY to name.
    Label(u32),
    Bra { to: u32, cond: Option<(V, bool)> },
    Kill { cond: Option<(V, bool)> },
    BSsy { bar: u8, to: u32 },
    BSync { bar: u8 },
    /// The threads here leave barrier `bar`: its BSYNC stops waiting for them.
    Break { bar: u8 },
    BClear { bar: u8 },
    Nop,
    /// A comparison into a predicate value.
    SetP { dst: V, a: Val, b: Val, cmp: Cmp },
    /// `dst = cond ? a : b` on a predicate value (negated or not): SEL,
    /// NAK's choice for a 32-bit OpSelect, float or integer.
    Sel { dst: V, cond: (V, bool), a: Val, b: Val },
    /// The smaller (or with `max` the larger) of two integers.
    IMnMx { dst: V, a: Val, b: Val, max: bool, signed: bool },
    /// A predicate value from two by truth table (a = 0xf0, b = 0xcc),
    /// any negation folded into the table: PLOP3, as NAK's lop2 makes it.
    PLop3 { dst: V, a: V, b: V, lut: u8 },
    /// A parallel copy into values defined in several places (phis,
    /// variables): every source read before any destination written.
    Copy { moves: Vec<(V, Val)> },
    /// Store words to consecutive attributes from `addr` - of the
    /// output vertex whose handle `vtx` holds (a geometry shader's), or
    /// the shader's own.
    Ast { addr: u16, vals: Vec<Val>, vtx: Option<V> },
    /// A geometry shader's OUT: the vertex stored at `handle` emitted
    /// (or, with `cut`, the strip ended); `dst` the next vertex's handle.
    Emit { dst: V, handle: V, cut: bool },
    /// The geometry shader's last OUT, at its end.
    OutFinal { handle: V },
    /// ISBERD: input vertex `src`'s handle.
    Isberd { dst: V, src: V },
    /// The pixel shader's outputs, in the registers the header names.
    Out { vals: Vec<(u8, Val)> },
    /// A texture instruction (`op`) into the components `mask` names,
    /// one value each in `dst`, from two source vectors laid out as NAK
    /// lays them for SM70 and later (nak_nir_lower_tex.c): for all but
    /// TXD, `src0` the array index then the coordinates and `src1` the
    /// handle, the level or bias, the packed offsets and the depth
    /// reference, each when there is one; for TXD, `src0` the handle,
    /// the coordinates and the array index (with the offsets in its high
    /// half), `src1` the gradients, x then y per component; for TXQ,
    /// `src0` [handle, level]. `cb`: the handle is that constant buffer
    /// word instead, and in neither vector. `nodep`: no helper
    /// invocation needs the result (nothing takes a derivative of it).
    Tex { op: TexOp, dst: Vec<V>, src0: Vec<Val>, src1: Vec<Val>, cb: Option<(u8, u16)>, dim: TexDim, lod_mode: u8, dc: bool, aoffi: bool, mask: u8, nodep: bool },
    /// Memory (compile/memory.rs): global loads, stores and atomics at
    /// an address pair, bounded by a predicate value; shared memory at an
    /// address value (or none) plus an offset; a system register;
    /// barriers; an address plus a 32-bit offset. A load `fixed` reads
    /// memory no shader can store to - a uniform buffer's, read by
    /// address - so what it reads is the same wherever it is read from.
    Ldg { dst: Vec<V>, addr: [V; 2], offset: i32, pred: Option<(V, bool)>, fixed: bool },
    Stg { addr: [V; 2], offset: i32, vals: Vec<Val>, pred: Option<(V, bool)> },
    AtomG { dst: V, addr: [V; 2], offset: i32, data: Val, cmp: Option<Val>, op: Atom, ty: AtomTy, pred: Option<(V, bool)> },
    Lds { dst: Vec<V>, addr: Option<V>, offset: i32 },
    Sts { addr: Option<V>, offset: i32, vals: Vec<Val> },
    AtomS { dst: V, addr: Option<V>, offset: i32, data: Val, cmp: Option<Val>, op: Atom, ty: AtomTy },
    S2R { dst: V, sr: u8 },
    Bar,
    /// A memory barrier, in every thread or only where `pred` holds
    /// (the shared memory check's: compile/shared_check.rs).
    MemBar { scope: Scope, pred: Option<(V, bool)> },
    CCtl { op: u8 },
    IMadWide { dst: [V; 2], a: V, b: Val, c: [V; 2] },
    /// The set bits of a value (POPC).
    PopC { dst: V, src: V },
    BRev { dst: V, src: V },
    /// |src|, two's complement (NAK OpIAbs).
    IAbs { dst: V, src: V },
    /// The position of the leading one (or, signed, the leading bit unlike
    /// the sign), -1 for none; `shift`: 31 minus that (NAK OpFlo).
    Flo { dst: V, src: V, signed: bool, shift: bool },
    /// ((1 << (width & 31)) - 1) << (pos & 31) (NAK OpBMsk, .W).
    BMsk { dst: V, pos: V, width: V },
    /// A surface instruction (compile/image.rs): a load, store or atomic
    /// on the texel at `coord` of the surface whose header index is
    /// `handle` - results into `dst`, data from `data` (CAS: comparand,
    /// then the new value).
    Su { op: SuOp, dst: Vec<V>, coord: Vec<Val>, data: Vec<Val>, handle: V, dim: SuDim },
}

/// What a SPIR-V boolean is at a branch: known when the compiler made
/// it (a constant, a specialization constant, a comparison of
/// constants), or a predicate value, negated or not.
#[derive(Clone, Copy, Debug)]
enum Cond {
    Known(bool),
    Pred(V, bool),
}

/// A comparison: float (FSETP), float of the first operand's absolute
/// value (FSETP with |a|), or integer (ISETP, signed or not).
#[derive(Clone, Copy, Debug)]
enum Cmp {
    F(FCmp),
    FAbs(FCmp),
    I(ICmp, bool),
}

/// What kind of resource a binding is, as the shader uses it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    /// A combined image-sampler: its handle word is read from a
    /// constant buffer at an offset.
    Texture,
    /// A uniform buffer: bound as a constant buffer of its own.
    Uniform,
    /// The push constants (set and binding mean nothing).
    Push,
    /// A storage buffer: its sixteen-byte descriptor (address, then
    /// range) is read from a constant buffer at an offset.
    Storage,
    /// A dynamic buffer's offset (storage, or uniform read by address):
    /// the word (one per element) added to its address. None: not
    /// dynamic.
    DynamicOffset,
    /// A uniform buffer with no constant buffer of its own (Uniform
    /// said None - the stage's slots are taken): its sixteen-byte
    /// descriptor in its set's constant buffer, as a storage buffer's,
    /// and the buffer read by address, bounds-checked against its range.
    UniformMemory,
}

/// One word of a descriptor set: its constant buffer and byte offset,
/// and a dynamic element index for an array of them.
#[derive(Clone, Copy, Debug)]
struct Word {
    cb: u8,
    offset: u16,
    index: Option<Val>,
}

/// What a sample is taken through: a combined image-sampler's handle
/// word, or an image's word and a sampler's word to put together.
#[derive(Clone, Copy, Debug)]
enum TexSrc {
    Bound(u8, u16),
    Pair(Word, Word),
}

/// A sample's image operands, as far as they are compiled: a bias, a
/// level, gradients (x then y), constant texel offsets, and which
/// sample of a multisampled image a fetch reads.
#[derive(Default)]
struct ImageOperands {
    bias: Option<Val>,
    lod: Option<Val>,
    grad: Option<(Vec<Val>, Vec<Val>)>,
    offset: Option<Vec<u32>>,
    sample: Option<Val>,
}

/// The coordinate components a shape takes, its array layer included.
fn coordinates(dim: TexDim) -> usize {
    match dim {
        TexDim::D1 => 1,
        TexDim::D2 | TexDim::Array1 => 2,
        TexDim::D3 | TexDim::Cube | TexDim::Array2 => 3,
        TexDim::ArrayCube => 4,
    }
}

fn is_array(dim: TexDim) -> bool {
    matches!(dim, TexDim::Array1 | TexDim::Array2 | TexDim::ArrayCube)
}

/// Texel offsets packed as the hardware takes them from a source: each
/// component clamped to `bits` signed bits and packed from bit 0 - four
/// bits a component for a sample or fetch, eight for a gather (NAK's
/// nir_format_clamp_sint and nir_format_pack_uint).
fn pack_offsets(v: &[u32], bits: u32) -> u32 {
    let (lo, hi) = (-(1i32 << (bits - 1)), (1i32 << (bits - 1)) - 1);
    let mask = (1u32 << bits) - 1;
    v.iter().take(3).enumerate()
        .fold(0, |acc, (k, c)| acc | (((*c as i32).clamp(lo, hi) as u32) & mask) << (bits * k as u32))
}

/// Where a pipeline's layout puts a descriptor (set, binding, kind):
/// the constant buffer slot it is read from, and for a texture the
/// byte offset of its handle word. None: the layout has no such
/// binding of that kind.
pub type Bindings<'a> = &'a dyn Fn(u32, u32, Kind) -> Option<(u8, u16)>;

/// The attribute address of an input or output word.
const GENERIC: u16 = 0x80;
const POSITION: u16 = 0x70;
const POSITION_W: u16 = 0x7c;
/// The vertex id system value's attribute address (NAK_ATTR_VERTEX_ID).
const VERTEX_ID: u16 = 0x2fc;
/// The primitive id, layer and viewport index attributes
/// (NAK_ATTR_PRIMITIVE_ID, NAK_ATTR_RT_ARRAY_INDEX, NAK_ATTR_VIEWPORT_INDEX).
const PRIMITIVE_ID: u16 = 0x60;
const LAYER: u16 = 0x64;
const VIEWPORT_INDEX: u16 = 0x68;
const POINT_SIZE: u16 = 0x6c;
/// A pixel shader's outputs are kept by register-like keys, 4 * location
/// + component (`output_key`); the depth it writes is key 33, NAK's
/// NAK_FS_OUT_DEPTH / 4 (0x84 / 4), and this is the address that key
/// comes from. Where it lands is worked out at the end (`finish`).
const FRAG_DEPTH_KEY: u16 = 33;
const FRAG_DEPTH: u16 = GENERIC + 4 * FRAG_DEPTH_KEY;
/// The sample mask a pixel shader writes is key 32, NAK's
/// NAK_FS_OUT_SAMPLE_MASK / 4 (0x80 / 4): the register after the colour
/// targets', before the depth's.
const FRAG_SAMPLE_MASK_KEY: u16 = 32;
const FRAG_SAMPLE_MASK: u16 = GENERIC + 4 * FRAG_SAMPLE_MASK_KEY;
/// SPIR-V's BuiltIn numbers for a pixel shader's sample: which it is,
/// where it is in its pixel, and the mask of samples (read: those
/// covered; written: those kept).
const BUILTIN_SAMPLE_ID: u32 = 18;
const BUILTIN_SAMPLE_POSITION: u32 = 19;
const BUILTIN_SAMPLE_MASK: u32 = 20;
/// SPIR-V's BuiltIn numbers for them.
const BUILTIN_PRIMITIVE_ID: u32 = 7;
const BUILTIN_INVOCATION_ID: u32 = 8;
const BUILTIN_LAYER: u32 = 9;
const BUILTIN_VIEWPORT_INDEX: u32 = 10;

/// The attribute of one of those built-ins.
fn system_attr(builtin: u32) -> u16 {
    match builtin {
        BUILTIN_PRIMITIVE_ID => PRIMITIVE_ID,
        BUILTIN_LAYER => LAYER,
        _ => VIEWPORT_INDEX,
    }
}
/// The instance id system value's attribute address (NAK_ATTR_INSTANCE_ID).
const INSTANCE_ID: u16 = 0x2f8;
/// The constant buffer the driver writes each draw's parameters to
/// (nvpush's DRAW_PARAMS_SLOT).
const DRAW_PARAMS_CB: u8 = 16;

/// Where in the pixel a pixel shader's input is interpolated, as its
/// decorations say: the pixel (neither), the centroid of what is
/// covered, or each sample.
#[derive(Clone, Copy, Debug, PartialEq)]
enum At {
    Pixel,
    Centroid,
    Sample,
}

/// Where a pointer points: an interface word, or a local variable.
#[derive(Clone, Copy, Debug)]
enum Place {
    /// `at`: where a pixel shader interpolates it (its Centroid or
    /// Sample decoration).
    Input { addr: u16, comps: u32, flat: bool, linear: bool, at: At },
    /// A draw parameter word (base vertex 0, base instance 4, draw index
    /// 8) in the driver's draw-parameter constant buffer; with
    /// `instance`, InstanceIndex: the instance id attribute plus the
    /// base instance.
    DrawParam { offset: u16, instance: bool },
    Output { addr: u16, comps: u32 },
    PerVertex,
    /// A geometry shader's per-vertex input, before a vertex is chosen:
    /// `len` vertices of `comps` words from `addr`, or with `block` an
    /// array of gl_PerVertex blocks (that struct type), whose member
    /// picks the attribute.
    VertexArray { addr: u16, comps: u32, len: u32, block: Option<Id> },
    /// The same, one vertex's block, before its member is chosen.
    VertexBlock { vertex: Val, block: Id },
    /// One input vertex's attribute words.
    VertexIn { vertex: Val, addr: u16, comps: u32 },
    /// A geometry shader's invocation number (gl_InvocationID).
    Invocation,
    Local(Id),
    /// Part of a local variable: the words from `at` of the variable's
    /// value, a value of type `ty` (a vector component, a matrix column).
    LocalAt { var: Id, at: u32, ty: Id },
    /// Part of a local variable chosen at run time: element `idx` of
    /// `count` that start at word `at` of the variable, `stride` words
    /// apart, and within the element the words from `inner` - a value of
    /// type `ty`. Read and written by comparing the index with each
    /// element's (NIR's nir_lower_indirect_derefs_to_if_else_trees, as
    /// selects), the variable staying in registers.
    LocalDyn { var: Id, at: u32, stride: u32, count: u32, idx: Val, inner: u32, ty: Id },
    /// A combined image and sampler, by descriptor set and binding; `ms`
    /// a multisampled one, which only a fetch and the queries read.
    Texture { set: u32, binding: u32, dim: TexDim, ms: bool },
    /// An image or a sampler alone (dim None), perhaps one element of
    /// an array of them.
    Part { set: u32, binding: u32, dim: Option<ImageKind>, index: Option<Val> },
    /// An array of images or samplers, before an element is chosen.
    PartArray { set: u32, binding: u32, dim: Option<ImageKind> },
    /// One texel of a storage image (OpImageTexelPointer), for an atomic:
    /// its descriptor word, shape, coordinates (as many as the shape
    /// takes) and component type (compile/image.rs).
    Texel { word: Word, dim: SuDim, coord: [Val; 3], ty: Comp },
    /// A place in a uniform buffer: its constant buffer, the byte
    /// offset known now and the part known at run time (an index into
    /// an array, a matrix or a vector, in a register LDC adds) with the
    /// alignment that part keeps, the type there, the stride and order
    /// of a matrix met on the way, and the stride between a vector's
    /// components (four, or a row-major matrix's stride for one of its
    /// columns).
    Uniform { cb: u8, offset: u32, dynoff: Option<V>, align: u32, ty: Id, mstride: u32, row_major: bool, vstride: u32 },
    /// A place in memory (compile/memory.rs): which memory, the byte
    /// offset known now and the part known at run time, the type there,
    /// a matrix's stride and order and a vector's component stride as
    /// for uniforms, and the alignment the address before `offset` is
    /// known to keep.
    Mem { space: Space, offset: u32, dynoff: Option<V>, ty: Id, mstride: u32, row_major: bool, vstride: u32, align: u32 },
    /// An array of storage buffers, before an element is chosen; `ty`
    /// the element's (block) type.
    BufferArray { set: u32, binding: u32, ty: Id },
    /// A compute system value (its BuiltIn), whole or one component.
    Builtin { which: u32, comp: Option<u32> },
}

/// Which memory a `Place::Mem` is in: a storage buffer, by where its
/// descriptor is (and the element of an array of them, and where a
/// dynamic offset is), or the workgroup's shared memory. `uniform`: a
/// uniform buffer read the same way (`Kind::UniformMemory`), which
/// shaders only read.
#[derive(Clone, Copy, Debug)]
enum Space {
    Buffer { cb: u8, desc: u16, index: Option<Val>, dynamic: Option<(u8, u16)>, uniform: bool },
    Shared,
}

struct Lower<'a> {
    m: &'a Module,
    bind: Bindings<'a>,
    /// What each loaded or combined texture value samples through, and
    /// which of them are multisampled images.
    textures: BTreeMap<Id, (TexSrc, TexDim)>,
    ms_textures: BTreeSet<Id>,
    /// Loaded images (with their kind) and samplers, not yet combined.
    parts: BTreeMap<Id, (Word, Option<ImageKind>)>,
    stage: Stage,
    ir: Vec<Ir>,
    next: V,
    values: BTreeMap<Id, Vec<Val>>,
    places: BTreeMap<Id, Place>,
    locals: BTreeMap<Id, Vec<Val>>,
    /// Output words by attribute address (vertex) or register (pixel).
    outputs: BTreeMap<u16, Val>,
    /// Input words read, and the pixel interpolation of each.
    inputs: BTreeMap<u16, PixelImap>,
    /// 1 / w, interpolated at the pixel's centre and at the centroid.
    rcp_w: [Option<V>; 2],
    /// What the pipeline says of samples (`Options`), and whether the
    /// shader runs for each sample because of what it reads
    /// (`Compiled::per_sample`).
    opts: Options,
    per_sample: bool,
    /// Control flow: whether the shader has more than one block, the
    /// block being lowered, predicate values and the SPIR-V booleans they
    /// hold (negated or not, with their block; a boolean the compiler
    /// knows is a value instead, Imm(1) or Imm(0)), the variables a
    /// store writes when control flow makes a store conditional, whether
    /// it demotes, and the next label a construct of the compiler's own
    /// takes.
    has_cf: bool,
    block: usize,
    preds: BTreeSet<V>,
    bools: BTreeMap<Id, (V, bool, usize)>,
    out_vars: BTreeMap<u16, V>,
    local_vars: BTreeMap<Id, Vec<V>>,
    kills: bool,
    next_label: u32,
    calls: u32,
    /// The SPIR-V type of each value, for extracts from composites.
    types: BTreeMap<Id, Id>,
    /// Vectors of booleans, component by component, with the block that
    /// made them (their predicates are that block's, like `bools`).
    bvecs: BTreeMap<Id, (Vec<Cond>, usize)>,
    /// Boolean local variables: what was last stored, and in which
    /// block. A load is only compiled in that same block, where the
    /// store is certainly the one it reads.
    bool_locals: BTreeMap<Id, (Vec<Cond>, usize)>,
    /// With control flow, what a local was last given and in which
    /// block: a load in that block is that value, no copy (so a
    /// constant stored stays a constant to what reads it there).
    local_known: BTreeMap<Id, (Vec<Val>, usize)>,
    /// Boolean phis: each held as a register, 1 or 0, which each edge
    /// in copies and the phi's block turns back into a predicate.
    bool_phis: BTreeMap<Id, V>,
    /// Booleans used in a block other than the one that made them: each
    /// component as a register holding 1 or 0 (a SEL where it was made),
    /// or the constant it is; a block that reads one turns it back into
    /// a predicate of its own (ISETP.NE), as a boolean phi is.
    bool_regs: BTreeMap<Id, Vec<Val>>,
    /// How many reconvergence barriers the constructs around the code
    /// being lowered hold: a callee inlined inside them numbers its own
    /// from here. And a count that numbers every block lowered, so a
    /// predicate is known to be its own block's.
    depth: u8,
    blocks_lowered: usize,
    /// Workgroup variables' byte offsets, the bytes they take, and
    /// whether the shader waits at a workgroup barrier.
    shared: BTreeMap<Id, u32>,
    shared_bytes: u32,
    barrier: bool,
    /// Output words a store writes (attribute addresses), for the
    /// header.
    stored: BTreeSet<u16>,
    /// A geometry shader: the variable holding the current output
    /// vertex's handle, the value where this primitive's input vertices
    /// start in the input-side buffer, and every output word the shader
    /// stores anywhere (found by a first pass) - each EmitVertex stores
    /// all of them, a word stored only later in the code (round a loop)
    /// included.
    gs_handle: V,
    gs_vbase: V,
    emit_keys: Vec<u16>,
}

impl Lower<'_> {
    fn value(&mut self) -> V {
        self.next += 1;
        self.next
    }

    /// An integer value in a register: a constant is moved into one.
    fn int_reg(&mut self, v: Val) -> V {
        match v {
            Val::V(x) => x,
            // A float negated by OpFNegate and then taken as an integer
            // (OpBitcast): its sign flipped for real first - MOV takes no
            // modifier, and an integer op's negation is two's complement.
            Val::N(_) => match self.plain(v) {
                Val::V(x) => x,
                _ => unreachable!(),
            },
            other => {
                let d = self.value();
                self.ir.push(Ir::Mov { dst: d, src: other });
                d
            }
        }
    }

    fn get(&self, id: Id) -> Result<Vec<Val>, String> {
        if let Some(v) = self.values.get(&id) {
            return Ok(v.clone());
        }
        if let Some(bits) = self.m.constants.get(&id) {
            return Ok(vec![Val::Imm(*bits)]);
        }
        if let Some(parts) = self.m.composites.get(&id) {
            let mut out = Vec::new();
            for p in parts {
                out.extend(self.get(*p)?);
            }
            return Ok(out);
        }
        Err(format!("value %{id} is not known"))
    }

    fn place_of_variable(&self, var: Id) -> Result<Place, String> {
        let (ptr, storage) = self.m.variables[&var];
        let pointee = self.m.pointee(ptr).ok_or("a variable that is not a pointer")?;
        let d = self.m.decor.get(&var).copied().unwrap_or_default();
        // Private: a module-level variable each invocation has its own
        // copy of. With every function inlined into the entry point it
        // is a local like any other.
        if storage == spirv::STORAGE_FUNCTION || storage == 6 {
            return Ok(Place::Local(var));
        }
        if storage == spirv::STORAGE_STORAGE_BUFFER
            || (storage == spirv::STORAGE_UNIFORM && self.is_buffer_block(pointee))
        {
            return self.buffer_variable(pointee, d);
        }
        if storage == spirv::STORAGE_WORKGROUP {
            return self.shared_variable(var, pointee);
        }
        if storage == spirv::STORAGE_INPUT && self.stage == Stage::Compute {
            let which = d.builtin.ok_or("a compute shader input that is not a system value")?;
            return Ok(Place::Builtin { which, comp: None });
        }
        if storage == spirv::STORAGE_PUSH_CONSTANT {
            let (cb, _) = (self.bind)(0, 0, Kind::Push).ok_or("push constants the pipeline layout has no room for")?;
            return Ok(Place::Uniform { cb, offset: 0, dynoff: None, align: 16, ty: pointee, mstride: 0, row_major: false, vstride: 4 });
        }
        if storage == spirv::STORAGE_UNIFORM {
            let block = self.m.decor.get(&pointee).map(|d| d.block).unwrap_or(false);
            if !block {
                return Err("a uniform variable that is not a Block (an array of uniform buffers is not compiled yet)".into());
            }
            let (Some(set), Some(binding)) = (d.set, d.binding) else {
                return Err("a uniform buffer without a descriptor set and binding".into());
            };
            // A constant buffer of its own (or an inline block's bytes in
            // its set's, from an offset); or, past the slots a stage has,
            // its descriptor in its set's, the buffer read by address.
            if let Some((cb, at)) = (self.bind)(set, binding, Kind::Uniform) {
                return Ok(Place::Uniform {
                    cb, offset: at as u32, dynoff: None, align: 16, ty: pointee, mstride: 0, row_major: false, vstride: 4,
                });
            }
            return self.uniform_memory(set, binding, pointee).ok_or_else(|| {
                format!("uniform buffer set {set} binding {binding} is not in the pipeline layout")
            });
        }
        if storage == spirv::STORAGE_UNIFORM_CONSTANT {
            let (Some(set), Some(binding)) = (d.set, d.binding) else {
                return Err("a texture without a descriptor set and binding".into());
            };
            // An image, a sampler, or an array of either: the element
            // type says which.
            let (element, array) = match self.m.types.get(&pointee) {
                Some(Type::Array { element, .. }) | Some(Type::RuntimeArray { element }) => (*element, true),
                _ => (pointee, false),
            };
            let piece = match self.m.types.get(&element) {
                Some(Type::SampledImage { image }) if !array => {
                    let (dim, ms) = self.image_shape(*image)?;
                    return Ok(Place::Texture { set, binding, dim, ms });
                }
                Some(Type::Image { .. }) => Some(self.image_kind(element)?),
                Some(Type::Sampler) => None,
                _ => return Err("a uniform-constant variable of a type not carried yet".into()),
            };
            return Ok(if array {
                Place::PartArray { set, binding, dim: piece }
            } else {
                Place::Part { set, binding, dim: piece, index: None }
            });
        }
        if storage == spirv::STORAGE_INPUT && self.stage == Stage::Geometry {
            return self.geometry_input(pointee, d);
        }
        if let Some(Type::Struct { .. }) = self.m.types.get(&pointee) {
            return Ok(Place::PerVertex);
        }
        // A pixel shader's sample: its number, its place, the mask of
        // samples covered (an array of one word) - and the mask it
        // writes, the same shape (`load_sample`, `finish`).
        if self.stage == Stage::Fragment {
            match (storage, d.builtin) {
                (spirv::STORAGE_INPUT, Some(which @ (BUILTIN_SAMPLE_ID | BUILTIN_SAMPLE_POSITION | BUILTIN_SAMPLE_MASK))) => {
                    return Ok(Place::Builtin { which, comp: None });
                }
                (spirv::STORAGE_OUTPUT, Some(BUILTIN_SAMPLE_MASK)) => {
                    return Ok(Place::Output { addr: FRAG_SAMPLE_MASK, comps: 1 });
                }
                _ => {}
            }
        }
        let comps = self.m.components(pointee).ok_or("an interface variable of a type not carried yet")?;
        let addr = |loc: u32| GENERIC + (loc as u16) * 16 + (d.component.unwrap_or(0) as u16) * 4;
        match (storage, d.builtin, d.location) {
            (spirv::STORAGE_OUTPUT, Some(spirv::BUILTIN_POSITION), _) => {
                Ok(Place::Output { addr: POSITION, comps: 4 })
            }
            // The layer and viewport a primitive goes to, written by the
            // last stage before the rasterizer: RT_ARRAY_INDEX (0x64) and
            // VIEWPORT_INDEX (0x68), as NAK maps VARYING_SLOT_LAYER and
            // VARYING_SLOT_VIEWPORT; and a geometry shader's primitive id
            // (0x60). Each one integer word.
            (spirv::STORAGE_OUTPUT, Some(b @ (BUILTIN_LAYER | BUILTIN_VIEWPORT_INDEX)), _)
                if matches!(self.stage, Stage::Vertex | Stage::Geometry) =>
            {
                Ok(Place::Output { addr: system_attr(b), comps: 1 })
            }
            (spirv::STORAGE_OUTPUT, Some(BUILTIN_PRIMITIVE_ID), _) if self.stage == Stage::Geometry => {
                Ok(Place::Output { addr: PRIMITIVE_ID, comps: 1 })
            }
            // The same three read by a pixel shader: flat (constant)
            // reads of the same attributes, as NAK's load_fs_input does
            // for load_layer_id and load_primitive_id.
            (spirv::STORAGE_INPUT, Some(b @ (BUILTIN_LAYER | BUILTIN_VIEWPORT_INDEX | BUILTIN_PRIMITIVE_ID)), _)
                if self.stage == Stage::Fragment =>
            {
                Ok(Place::Input { addr: system_attr(b), comps: 1, flat: true, linear: false, at: At::Pixel })
            }
            // The vertex's index: the vertex ID attribute (NAK:
            // load_vertex_id at 0x2fc), which counts from
            // SET_VERTEX_ID_BASE - the driver sets that to the first
            // vertex or the vertex offset, so this is what Vulkan's
            // VertexIndex is.
            (spirv::STORAGE_INPUT, Some(42), _) if self.stage == Stage::Vertex => {
                Ok(Place::Input { addr: VERTEX_ID, comps: 1, flat: false, linear: false, at: At::Pixel })
            }
            // The pixel's position: x, y and z in the window, w the
            // reciprocal of clip w - all four screen-linear reads of
            // the position attributes, as NAK loads them.
            (spirv::STORAGE_INPUT, Some(15), _) if self.stage == Stage::Fragment => {
                Ok(Place::Input { addr: POSITION, comps: 4, flat: false, linear: true, at: At::Pixel })
            }
            // InstanceIndex, BaseVertex, BaseInstance, DrawIndex: NVK
            // reads the base instance and the draw index from its root
            // table (nvk_nir_lower_descriptors) and adds the base to the
            // instance id attribute (0x2f8); the driver writes them for
            // every draw of a pipeline whose vertex shader declares one.
            (spirv::STORAGE_INPUT, Some(43), _) if self.stage == Stage::Vertex => {
                Ok(Place::DrawParam { offset: 4, instance: true })
            }
            (spirv::STORAGE_INPUT, Some(b @ 4424..=4426), _) if self.stage == Stage::Vertex => {
                Ok(Place::DrawParam { offset: ((b - 4424) * 4) as u16, instance: false })
            }
            // The depth a pixel shader writes (FragDepth, 22): one word,
            // kept apart from the colour outputs (FRAG_DEPTH_KEY).
            (spirv::STORAGE_OUTPUT, Some(22), _) if self.stage == Stage::Fragment => {
                Ok(Place::Output { addr: FRAG_DEPTH, comps: 1 })
            }
            (spirv::STORAGE_INPUT, None, Some(loc)) => Ok(Place::Input {
                addr: addr(loc), comps, flat: d.flat, linear: d.no_perspective,
                at: if d.sample { At::Sample } else if d.centroid { At::Centroid } else { At::Pixel },
            }),
            // A pixel shader's colour: target `location + index`, as NAK
            // places it (nak_fs_out_addr: NAK_FS_OUT_COLOR(location +
            // dual_source_blend_index)) - so location 0's second colour,
            // Index 1, is target 1's output, which the blend unit reads
            // as SRC1. Eight targets; Index 1 at location 0 only, since
            // one attachment takes a dual-source blend
            // (maxFragmentDualSrcAttachments).
            (spirv::STORAGE_OUTPUT, None, Some(loc)) if self.stage == Stage::Fragment => {
                let index = d.index.unwrap_or(0);
                if index > 1 || (index == 1 && loc != 0) {
                    return Err(format!("a pixel shader output at location {loc} index {index} - the second \
                                        colour of a dual-source blend is location 0 index 1"));
                }
                if loc + index >= MAX_COLOR_TARGETS {
                    return Err(format!("a pixel shader output at location {loc} - {MAX_COLOR_TARGETS} colour \
                                        targets"));
                }
                Ok(Place::Output { addr: addr(loc + index), comps })
            }
            (spirv::STORAGE_OUTPUT, None, Some(loc)) => Ok(Place::Output { addr: addr(loc), comps }),
            _ => Err(format!("an interface variable (storage {storage}, builtin {:?}) not carried yet", d.builtin)),
        }
    }

    /// A geometry shader's input variable: its primitive id or
    /// invocation, or an array with one element per input vertex - of
    /// gl_PerVertex blocks, of the position, or of a located attribute.
    fn geometry_input(&self, pointee: Id, d: spirv::Decor) -> Result<Place, String> {
        match d.builtin {
            Some(BUILTIN_PRIMITIVE_ID) => {
                return Ok(Place::Input { addr: PRIMITIVE_ID, comps: 1, flat: false, linear: false, at: At::Pixel });
            }
            Some(BUILTIN_INVOCATION_ID) => return Ok(Place::Invocation),
            _ => {}
        }
        let Some(Type::Array { element, length }) = self.m.types.get(&pointee).cloned() else {
            return Err("a geometry shader input that is not an array of vertices".into());
        };
        let len = *self.m.constants.get(&length).ok_or("a geometry shader input array of no constant length")?;
        if let Some(Type::Struct { .. }) = self.m.types.get(&element) {
            return Ok(Place::VertexArray { addr: 0, comps: 0, len, block: Some(element) });
        }
        let comps = self.m.components(element)
            .filter(|_| matches!(self.m.types.get(&element), Some(Type::Vector { .. } | Type::Int { .. } | Type::Float { .. })))
            .ok_or("a geometry shader input of vertices that are not scalars or vectors (arrays, matrices)")?;
        match (d.builtin, d.location) {
            (Some(spirv::BUILTIN_POSITION), _) => Ok(Place::VertexArray { addr: POSITION, comps: 4, len, block: None }),
            (Some(b), _) => Err(format!("a geometry shader's per-vertex input built-in {b} is not read yet")),
            (None, Some(loc)) => Ok(Place::VertexArray {
                addr: GENERIC + (loc as u16) * 16 + (d.component.unwrap_or(0) as u16) * 4, comps, len, block: None,
            }),
            (None, None) => Err("a geometry shader input with no location".into()),
        }
    }

    /// A member of a gl_PerVertex block, by its BuiltIn decoration:
    /// Position at 0x70, PointSize at 0x6c. Clip and cull distances are
    /// refused by name, and so is a member with no BuiltIn - a block of
    /// the shader's own varyings (`out VS_OUT { vec4 c; }`), whose
    /// members sit at its Location, not at a built-in's attribute.
    fn per_vertex_member(&self, block: Id, member: u32) -> Result<(u16, u32), String> {
        let Some(builtin) = self.m.member_decor.get(&(block, member)).and_then(|d| d.builtin) else {
            return Err("an interface block of the shader's own varyings (members with no BuiltIn) is not carried yet".into());
        };
        match builtin {
            spirv::BUILTIN_POSITION => Ok((POSITION, 4)),
            spirv::BUILTIN_POINT_SIZE => Ok((POINT_SIZE, 1)),
            b => Err(format!("gl_PerVertex member built-in {b} (clip or cull distance) is not carried yet")),
        }
    }

    /// An access chain from one of a geometry shader's per-vertex
    /// inputs: the vertex first (any value), then a block member and a
    /// component (constants).
    fn vertex_chain(&self, base: Place, ids: &[Id]) -> Result<Place, String> {
        let mut p = base;
        for id in ids {
            let v = self.get(*id)?;
            let [v] = v[..] else { return Err("an index that is not one value".into()) };
            let constant = match v { Val::Imm(k) => Some(k), _ => None };
            p = match p {
                Place::VertexArray { addr, comps, block: None, .. } => Place::VertexIn { vertex: v, addr, comps },
                Place::VertexArray { block: Some(block), .. } => Place::VertexBlock { vertex: v, block },
                Place::VertexBlock { vertex, block } => {
                    let k = constant.ok_or("a dynamic index into gl_PerVertex")?;
                    let (addr, comps) = self.per_vertex_member(block, k)?;
                    Place::VertexIn { vertex, addr, comps }
                }
                Place::VertexIn { vertex, addr, comps } => {
                    let k = constant.ok_or("a dynamic component index into a geometry shader input")?;
                    if k >= comps {
                        return Err("a component past a geometry shader input's end".into());
                    }
                    Place::VertexIn { vertex, addr: addr + 4 * k as u16, comps: 1 }
                }
                _ => return Err("an access chain into a geometry shader input not carried yet".into()),
            };
        }
        Ok(p)
    }

    /// Input vertex `vertex`'s handle: ISBERD at where this primitive's
    /// vertices start plus the vertex (NAK's nak_nir_lower_vtg_io:
    /// INVOCATION_INFO's byte 0 times its byte 2, plus the index).
    fn vertex_handle(&mut self, vertex: Val) -> V {
        let idx = self.value();
        self.ir.push(Ir::IMad { dst: idx, a: Val::V(self.gs_vbase), b: Val::Imm(1), c: vertex });
        let h = self.value();
        self.ir.push(Ir::Isberd { dst: h, src: idx });
        h
    }

    /// The start of a geometry shader: the input-side buffer index of
    /// this primitive's vertices, and the first output vertex's handle,
    /// zero (NAK's nak_nir_lower_gs_intrinsics starts its handle at 0).
    fn geometry_prologue(&mut self) {
        let info = self.value();
        self.ir.push(Ir::S2R { dst: info, sr: crate::encode::sr::INVOCATION_INFO });
        let lo = self.value();
        self.ir.push(Ir::Lop3 { dst: lo, a: info, b: Val::Imm(0xff), c: Val::Imm(0), lut: 0xc0 });
        let shifted = self.value();
        self.ir.push(Ir::Shf { dst: shifted, x: info, by: 16, right: true, signed: false });
        let hi = self.value();
        self.ir.push(Ir::Lop3 { dst: hi, a: shifted, b: Val::Imm(0xff), c: Val::Imm(0), lut: 0xc0 });
        self.gs_vbase = self.value();
        self.ir.push(Ir::IMad { dst: self.gs_vbase, a: Val::V(lo), b: Val::V(hi), c: Val::Imm(0) });
        self.gs_handle = self.value();
        self.ir.push(Ir::Copy { moves: vec![(self.gs_handle, Val::Imm(0))] });
    }

    /// EmitVertex (or, with `cut`, EndPrimitive): every output word the
    /// shader stores stored at the current output vertex, then OUT -
    /// which gives the next vertex's handle. A word not yet written has
    /// no value to store (its value is undefined in SPIR-V, and after an
    /// emit every output is): with control flow its variable is stored,
    /// which some path may have written; without, it is left out.
    fn emit(&mut self, cut: bool) -> Result<(), String> {
        if self.stage != Stage::Geometry {
            return Err("EmitVertex or EndPrimitive outside a geometry shader".into());
        }
        if !cut {
            let mut keys: BTreeSet<u16> = BTreeSet::new();
            for k in self.emit_keys.iter().chain(self.outputs.keys()) {
                keys.insert(*k);
            }
            let mut words: Vec<(u16, Val)> = Vec::new();
            for k in keys {
                let v = if self.has_cf {
                    self.load(Place::Output { addr: k, comps: 1 })?[0]
                } else {
                    match self.outputs.get(&k) {
                        Some(v) => *v,
                        None => continue,
                    }
                };
                let v = self.plain(v);
                words.push((k, v));
            }
            let handle = self.gs_handle;
            for (addr, vals) in store_runs(&words) {
                self.ir.push(Ir::Ast { addr, vals, vtx: Some(handle) });
            }
        }
        let next = self.value();
        self.ir.push(Ir::Emit { dst: next, handle: self.gs_handle, cut });
        self.ir.push(Ir::Copy { moves: vec![(self.gs_handle, Val::V(next))] });
        Ok(())
    }

    fn load(&mut self, place: Place) -> Result<Vec<Val>, String> {
        match place {
            Place::VertexIn { vertex, addr, comps } => {
                let h = self.vertex_handle(vertex);
                let dst: Vec<V> = (0..comps).map(|_| self.value()).collect();
                for c in 0..comps as u16 {
                    self.inputs.insert(addr + 4 * c, PixelImap::Unused);
                }
                // As NAK splits them: a vector load from an aligned word.
                let mut at = 0usize;
                while at < dst.len() {
                    let a = addr + 4 * at as u16;
                    let most = if a & 0xf == 0 { 4 } else if a & 0x7 == 0 { 2 } else { 1 };
                    let n = most.min(dst.len() - at);
                    self.ir.push(Ir::Ald { dst: dst[at..at + n].to_vec(), addr: a, vtx: Some(h) });
                    at += n;
                }
                Ok(dst.into_iter().map(Val::V).collect())
            }
            // The whole array: every vertex's words in turn.
            Place::VertexArray { addr, comps, len, block: None } => {
                let mut out = Vec::new();
                for k in 0..len {
                    out.extend(self.load(Place::VertexIn { vertex: Val::Imm(k), addr, comps })?);
                }
                Ok(out)
            }
            Place::Invocation => {
                let d = self.value();
                self.ir.push(Ir::S2R { dst: d, sr: crate::encode::sr::INVOCATION_ID });
                Ok(vec![Val::V(d)])
            }
            Place::DrawParam { offset, instance } => {
                let word = self.value();
                self.ir.push(Ir::Ldc { dst: vec![word], cb: DRAW_PARAMS_CB, offset, mem: Mem::B32, index: None });
                if !instance {
                    return Ok(vec![Val::V(word)]);
                }
                self.inputs.insert(INSTANCE_ID, PixelImap::Unused);
                let id = self.value();
                self.ir.push(Ir::Ald { dst: vec![id], addr: INSTANCE_ID, vtx: None });
                let d = self.value();
                self.ir.push(Ir::IMad { dst: d, a: Val::V(id), b: Val::Imm(1), c: Val::V(word) });
                Ok(vec![Val::V(d)])
            }
            Place::Input { addr, comps, flat, linear, at } => match self.stage {
                Stage::Vertex => {
                    let dst: Vec<V> = (0..comps).map(|_| self.value()).collect();
                    for c in 0..comps as u16 {
                        self.inputs.insert(addr + 4 * c, PixelImap::Unused);
                    }
                    self.ir.push(Ir::Ald { dst: dst.clone(), addr, vtx: None });
                    Ok(dst.into_iter().map(Val::V).collect())
                }
                // A geometry shader's per-primitive input (its primitive
                // id): the attribute of no vertex, as NAK's ald with
                // vertex zero.
                Stage::Geometry => {
                    let dst: Vec<V> = (0..comps).map(|_| self.value()).collect();
                    for c in 0..comps as u16 {
                        self.inputs.insert(addr + 4 * c, PixelImap::Unused);
                    }
                    self.ir.push(Ir::Ald { dst: dst.clone(), addr, vtx: None });
                    Ok(dst.into_iter().map(Val::V).collect())
                }
                Stage::Fragment => {
                    let loc = self.input_loc(addr, at);
                    Ok(self.interpolate(addr, comps, flat, linear, loc, None))
                }
                Stage::Compute => Err("an attribute input in a compute shader".into()),
            },
            Place::Mem { .. } => self.load_mem(place),
            Place::Builtin { which, comp } => self.load_builtin(which, comp),
            Place::Local(var) if self.has_cf => {
                if let Some((v, b)) = self.local_known.get(&var) {
                    if *b == self.block {
                        return Ok(v.clone());
                    }
                }
                // A copy, so a later store cannot change what was read.
                let xs = self.local_vars.get(&var).cloned().ok_or("a local read before it was written")?;
                let mut out = Vec::new();
                for x in xs {
                    let d = self.value();
                    self.ir.push(Ir::Mov { dst: d, src: Val::V(x) });
                    out.push(Val::V(d));
                }
                Ok(out)
            }
            Place::Local(var) => self.locals.get(&var).cloned().ok_or_else(|| "a local read before it was written".into()),
            Place::LocalAt { var, at, ty } => {
                let n = self.size(ty)?;
                let at = at as usize;
                if self.has_cf {
                    if let Some((v, b)) = self.local_known.get(&var) {
                        if *b == self.block {
                            return Ok(v.get(at..at + n).ok_or("a read past a local's end")?.to_vec());
                        }
                    }
                    let xs = self.local_vars.get(&var).cloned().ok_or("a local read before it was written")?;
                    let xs = xs.get(at..at + n).ok_or("a read past a local's end")?.to_vec();
                    let mut out = Vec::new();
                    for x in xs {
                        let d = self.value();
                        self.ir.push(Ir::Mov { dst: d, src: Val::V(x) });
                        out.push(Val::V(d));
                    }
                    Ok(out)
                } else {
                    let xs = self.locals.get(&var).ok_or("a local read before it was written")?;
                    Ok(xs.get(at..at + n).ok_or("a read past a local's end")?.to_vec())
                }
            }
            Place::Uniform { cb, offset, dynoff, align, ty, mstride, row_major, vstride } => {
                self.load_uniform(cb, offset, (dynoff, align), ty, mstride, row_major, vstride)
            }
            // Each word: element 0's, replaced by element k's where the
            // index is k - a SEL per element, the comparisons shared.
            Place::LocalDyn { var, at, stride, count, idx, inner, ty } => {
                let n = self.size(ty)?;
                self.ensure_local(var)?;
                let whole = self.load(Place::Local(var))?;
                let word = |k: u32, j: usize| -> Result<Val, String> {
                    whole.get((at + k * stride + inner) as usize + j).copied().ok_or_else(|| "a read past a local's end".into())
                };
                let mut out = Vec::new();
                for j in 0..n {
                    out.push(word(0, j)?);
                }
                // Element by element, each comparison made just before the
                // selects that read it: one predicate live at a time.
                for k in 1..count {
                    let p = self.index_pick(idx, k);
                    for (j, v) in out.iter_mut().enumerate() {
                        let e = word(k, j)?;
                        *v = match p {
                            Cond::Known(true) => e,
                            Cond::Known(false) => *v,
                            Cond::Pred(p, n) => self.select(p, n, e, *v),
                        };
                    }
                }
                Ok(out)
            }
            // An output read back: what was last stored to it (DXVK
            // stores its colour, then loads it to pass it on).
            Place::Output { addr, comps } => {
                let mut out = Vec::new();
                for c in 0..comps as u16 {
                    let key = self.output_key(addr, c);
                    // A component not yet written: with control flow, its
                    // variable made now - a store later in the program (round
                    // a loop) writes the same one, and if none does it reads
                    // as zero from the entry (define_undefined). Without, it
                    // is undefined in SPIR-V: zero. (DXVK loads a whole
                    // output after storing only some of its components.)
                    if self.has_cf {
                        let x = match self.out_vars.get(&key) {
                            Some(&x) => x,
                            None => {
                                let x = self.value();
                                self.out_vars.insert(key, x);
                                x
                            }
                        };
                        let d = self.value();
                        self.ir.push(Ir::Mov { dst: d, src: Val::V(x) });
                        out.push(Val::V(d));
                    } else {
                        out.push(self.outputs.get(&key).copied().unwrap_or(Val::Imm(0)));
                    }
                }
                Ok(out)
            }
            _ => Err("a load from a place not carried yet".into()),
        }
    }

    fn store(&mut self, place: Place, vals: Vec<Val>) -> Result<(), String> {
        match place {
            Place::Output { addr, comps } => {
                for (c, v) in vals.into_iter().take(comps as usize).enumerate() {
                    let key = self.output_key(addr, c as u16);
                    self.stored.insert(addr + 4 * c as u16);
                    // With branches, which store reached the end depends
                    // on the path: the word is a variable each store
                    // writes.
                    let v = if self.has_cf {
                        let var = match self.out_vars.get(&key) {
                            Some(x) => *x,
                            None => {
                                let x = self.value();
                                self.out_vars.insert(key, x);
                                x
                            }
                        };
                        let v = self.plain(v);
                        self.ir.push(Ir::Copy { moves: vec![(var, v)] });
                        Val::V(var)
                    } else {
                        v
                    };
                    self.outputs.insert(key, v);
                }
                Ok(())
            }
            Place::Local(var) if self.has_cf => {
                if !self.local_vars.contains_key(&var) {
                    let xs: Vec<V> = (0..vals.len()).map(|_| self.value()).collect();
                    self.local_vars.insert(var, xs);
                }
                let xs = self.local_vars[&var].clone();
                if xs.len() != vals.len() {
                    return Err("a partial store to a local".into());
                }
                let mut moves = Vec::new();
                let mut known = Vec::new();
                for (x, v) in xs.iter().zip(vals) {
                    let v = self.plain(v);
                    moves.push((*x, v));
                    known.push(v);
                }
                self.ir.push(Ir::Copy { moves });
                self.local_known.insert(var, (known, self.block));
                Ok(())
            }
            Place::Local(var) => {
                self.locals.insert(var, vals);
                Ok(())
            }
            // Part of a local: with control flow, copies into those of
            // the variable's values; without, the words replaced (the
            // rest zeros if never written - there is no loop to keep
            // an earlier write).
            Place::LocalAt { var, at, ty } => {
                let n = self.size(ty)?;
                let whole = self.size(self.local_type(var)?)?;
                let at = at as usize;
                if vals.len() != n || at + n > whole {
                    return Err("a store of the wrong size into part of a local".into());
                }
                if self.has_cf {
                    // The variable's values, if this is its first write:
                    // the other parts are written elsewhere (or never -
                    // `define_undefined` gives those a value). Nothing
                    // is known about them here, round a loop least of
                    // all, so nothing is remembered as known.
                    if !self.local_vars.contains_key(&var) {
                        let xs: Vec<V> = (0..whole).map(|_| self.value()).collect();
                        self.local_vars.insert(var, xs);
                        self.local_known.remove(&var);
                    }
                    let xs = self.local_vars[&var].clone();
                    if xs.len() != whole {
                        return Err("a local stored at two sizes".into());
                    }
                    let mut moves = Vec::new();
                    let mut known = match self.local_known.get(&var) {
                        Some((v, b)) if *b == self.block => Some(v.clone()),
                        _ => None,
                    };
                    for (k, v) in vals.into_iter().enumerate() {
                        let v = self.plain(v);
                        moves.push((xs[at + k], v));
                        if let Some(kn) = known.as_mut() {
                            kn[at + k] = v;
                        }
                    }
                    self.ir.push(Ir::Copy { moves });
                    match known {
                        Some(kn) => { self.local_known.insert(var, (kn, self.block)); }
                        None => { self.local_known.remove(&var); }
                    }
                } else {
                    let mut xs = self.locals.get(&var).cloned().unwrap_or_else(|| vec![Val::Imm(0); whole]);
                    if xs.len() != whole {
                        return Err("a local stored at two sizes".into());
                    }
                    for (k, v) in vals.into_iter().enumerate() {
                        xs[at + k] = v;
                    }
                    self.locals.insert(var, xs);
                }
                Ok(())
            }
            Place::Mem { .. } => self.store_mem(place, vals),
            // Every element's words: the stored value where the index is
            // the element's, what it was elsewhere.
            Place::LocalDyn { var, at, stride, count, idx, inner, ty } => {
                let n = self.size(ty)?;
                if vals.len() != n {
                    return Err("a store of the wrong size into part of a local".into());
                }
                self.ensure_local(var)?;
                let whole_n = self.size(self.local_type(var)?)?;
                let vals: Vec<Val> = vals.into_iter().map(|v| self.plain(v)).collect();
                for k in 0..count {
                    let p = &self.index_pick(idx, k);
                    let start = at + k * stride + inner;
                    if start as usize + n > whole_n {
                        return Err("a store past a local's end".into());
                    }
                    let cur = match p {
                        Cond::Known(false) => continue,
                        Cond::Known(true) => vals.clone(),
                        Cond::Pred(..) => self.load(Place::LocalAt { var, at: start, ty })?,
                    };
                    let new: Vec<Val> = match p {
                        Cond::Pred(pp, pn) => {
                            let mut out = Vec::new();
                            for (v, c) in vals.iter().zip(cur) {
                                out.push(self.select(*pp, *pn, *v, c));
                            }
                            out
                        }
                        _ => cur,
                    };
                    self.store(Place::LocalAt { var, at: start, ty }, new)?;
                }
                Ok(())
            }
            _ => Err("a store to an input".into()),
        }
    }

    /// Where an output word is kept: by attribute address (vertex) or,
    /// for a pixel output, register 4 * location + component.
    /// Whether the shader writes the output word at `addr`.
    fn output_written(&self, addr: u16) -> bool {
        self.stored.contains(&addr)
    }

    fn output_key(&self, addr: u16, c: u16) -> u16 {
        match self.stage {
            Stage::Vertex | Stage::Geometry => addr + 4 * c,
            Stage::Fragment => (addr - GENERIC) / 4 + c,
            Stage::Compute => addr + 4 * c,
        }
    }

    /// The type a local variable holds, from its pointer type.
    fn local_type(&self, var: Id) -> Result<Id, String> {
        let ptr = match self.m.variables.get(&var) {
            Some((ptr, _)) => *ptr,
            None => *self.types.get(&var).ok_or("a local of no known type")?,
        };
        self.m.pointee(ptr).ok_or_else(|| "a local that is not a pointer".into())
    }

    fn binary(&mut self, a: &[Val], b: &[Val], add: bool, negate_b: bool) -> Result<Vec<Val>, String> {
        let mut out = Vec::new();
        for (x, y) in a.iter().zip(b.iter()) {
            let y = if negate_b { neg(*y) } else { *y };
            out.push(if add { self.add(*x, y) } else { self.mul(*x, y) });
        }
        Ok(out)
    }

    /// a + b, folded where the answer is known: both constant; adding
    /// -0.0 (an exact identity); adding +0.0 unless exact.
    fn add(&mut self, a: Val, b: Val) -> Val {
        const NEG_ZERO: u32 = 0x8000_0000;
        match (a, b) {
            (Val::Imm(p), Val::Imm(q)) => Val::Imm((f32::from_bits(p) + f32::from_bits(q)).to_bits()),
            (Val::Imm(NEG_ZERO), x) | (x, Val::Imm(NEG_ZERO)) => x,
            (Val::Imm(0), x) | (x, Val::Imm(0)) if !self.m.exact => x,
            _ => {
                let (a, b) = split(a, b).expect("one is a register");
                let d = self.value();
                self.ir.push(Ir::FAdd { dst: d, a, b, sat: false });
                Val::V(d)
            }
        }
    }

    /// a * b + c in one rounding.
    fn fma(&mut self, a: Val, b: Val, c: Val) -> Val {
        const ONE: u32 = 0x3f80_0000;
        match (a, b) {
            (Val::Imm(ONE), x) | (x, Val::Imm(ONE)) => self.add(x, c),
            (Val::Imm(p), Val::Imm(q)) => {
                let p = Val::Imm((f32::from_bits(p) * f32::from_bits(q)).to_bits());
                self.add(p, c)
            }
            _ => {
                let (a, b) = split(a, b).expect("one is a register");
                let d = self.value();
                self.ir.push(Ir::FFma { dst: d, a, b, c });
                Val::V(d)
            }
        }
    }

    /// The derivative of `v` across the quad, in x or (with `vertical`)
    /// in y. A constant's is zero.
    fn derivative(&mut self, v: Val, vertical: bool) -> Val {
        let src = match v {
            Val::Imm(_) => return Val::Imm(0),
            Val::V(r) => r,
            other => {
                let p = self.plain(other);
                self.int_reg(p)
            }
        };
        let other = self.value();
        self.ir.push(Ir::Shfl { dst: other, src, lane: if vertical { 2 } else { 1 }, c: 0x1c03, mode: 3 });
        let d = self.value();
        // Lanes in quad order 0..3, two bits each from the top: x takes
        // left, right, left, right; y takes left, left, right, right
        // (NAK's FSwzAddOp lists; SubLeft 1, SubRight 2).
        let ops = if vertical { 0b01_01_10_10 } else { 0b01_10_01_10 };
        self.ir.push(Ir::FSwzAdd { dst: d, a: other, b: src, ops });
        Val::V(d)
    }

    /// The smaller (or with `max` the larger) of two integers, signed or
    /// not: folded when both are constant, else one IMNMX.
    fn imnmx(&mut self, x: Val, y: Val, max: bool, signed: bool) -> Val {
        match (x, y) {
            (Val::Imm(p), Val::Imm(q)) => Val::Imm(match (max, signed) {
                (false, false) => p.min(q),
                (true, false) => p.max(q),
                (false, true) => (p as i32).min(q as i32) as u32,
                (true, true) => (p as i32).max(q as i32) as u32,
            }),
            (x, y) => {
                let (r, o) = split(x, y).expect("one is a register");
                let r = self.int_reg(r);
                let d = self.value();
                self.ir.push(Ir::IMnMx { dst: d, a: Val::V(r), b: o, max, signed });
                Val::V(d)
            }
        }
    }

    /// n / d for unsigned n in a register and a constant 0 < d < 2^31:
    /// a shift for a power of two, else t = mulhi(m, n) and
    /// (t + ((n - t) >> 1)) >> (l - 1) - the round-up method, right for
    /// every n (Granlund and Montgomery; `udiv_magic`).
    fn udiv_const(&mut self, n: V, d: u32) -> Val {
        if d.is_power_of_two() {
            let k = d.trailing_zeros() as u8;
            if k == 0 {
                return Val::V(n);
            }
            let q = self.value();
            self.ir.push(Ir::Shf { dst: q, x: n, by: k, right: true, signed: false });
            return Val::V(q);
        }
        let (m, l) = udiv_magic(d);
        let t = self.value();
        self.ir.push(Ir::IMulHi { dst: t, a: n, b: Val::Imm(m), signed: false });
        // n - t: t * -1 + n.
        let diff = self.value();
        self.ir.push(Ir::IMad { dst: diff, a: Val::V(t), b: Val::Imm(u32::MAX), c: Val::V(n) });
        let half = self.value();
        self.ir.push(Ir::Shf { dst: half, x: diff, by: 1, right: true, signed: false });
        let sum = self.value();
        self.ir.push(Ir::IMad { dst: sum, a: Val::V(half), b: Val::Imm(1), c: Val::V(t) });
        if l == 1 {
            return Val::V(sum);
        }
        let q = self.value();
        self.ir.push(Ir::Shf { dst: q, x: sum, by: (l - 1) as u8, right: true, signed: false });
        Val::V(q)
    }

    /// n / d for signed n in a register and a constant d (not 0 and not
    /// i32::MIN), truncating toward zero: Hacker's Delight 10-1 and 10-4.
    fn sdiv_const(&mut self, n: V, d: i32) -> Val {
        let ad = d.unsigned_abs();
        let q = if ad == 1 {
            Val::V(n)
        } else if ad.is_power_of_two() {
            // (n + (n < 0 ? 2^k - 1 : 0)) >> k, arithmetic.
            let k = ad.trailing_zeros() as u8;
            let sign = self.value();
            self.ir.push(Ir::Shf { dst: sign, x: n, by: 31, right: true, signed: true });
            let bias = self.value();
            self.ir.push(Ir::Shf { dst: bias, x: sign, by: 32 - k, right: true, signed: false });
            let t = self.value();
            self.ir.push(Ir::IMad { dst: t, a: Val::V(bias), b: Val::Imm(1), c: Val::V(n) });
            let q = self.value();
            self.ir.push(Ir::Shf { dst: q, x: t, by: k, right: true, signed: true });
            return if d < 0 { self.negate_int(q) } else { Val::V(q) };
        } else {
            let (m, s) = sdiv_magic(ad as i32);
            let mut q = self.value();
            self.ir.push(Ir::IMulHi { dst: q, a: n, b: Val::Imm(m as u32), signed: true });
            if m < 0 {
                let t = self.value();
                self.ir.push(Ir::IMad { dst: t, a: Val::V(q), b: Val::Imm(1), c: Val::V(n) });
                q = t;
            }
            if s > 0 {
                let t = self.value();
                self.ir.push(Ir::Shf { dst: t, x: q, by: s as u8, right: true, signed: true });
                q = t;
            }
            // Plus one when the quotient so far is negative.
            let sign = self.value();
            self.ir.push(Ir::Shf { dst: sign, x: q, by: 31, right: true, signed: false });
            let t = self.value();
            self.ir.push(Ir::IMad { dst: t, a: Val::V(sign), b: Val::Imm(1), c: Val::V(q) });
            Val::V(t)
        };
        if d < 0 {
            match q {
                Val::V(v) => self.negate_int(v),
                other => other,
            }
        } else {
            q
        }
    }

    /// n / d (or with `rem` n % d) for unsigned registers: NIR's
    /// emit_udiv (ported there from LLVM's AMDGPU LowerUDIVREM), the
    /// sequence NAK runs. A reciprocal estimate - MUFU.RCP of d as a
    /// float, times 2^32 - 512 (4294966784.0), truncated to an integer -
    /// is refined once by its own error (rcp += mulhi(rcp, rcp * -d)),
    /// gives a quotient by mulhi(n, rcp) that is at most two short, and
    /// two corrections (if r >= d: q += 1, r -= d) make it exact for every
    /// 32-bit n and d > 0. (By zero the answer is undefined, as SPIR-V
    /// leaves it.)
    fn udivmod(&mut self, n: V, d: V, rem: bool) -> V {
        let fd = self.value();
        self.ir.push(Ir::Cvt { dst: fd, src: d, to_float: true, signed: false, frnd: None });
        let rf = self.value();
        self.ir.push(Ir::MuFu { dst: rf, op: MuFu::Rcp, src: Val::V(fd) });
        let scaled = self.value();
        self.ir.push(Ir::FMul { dst: scaled, a: Val::V(rf), b: Val::Imm(4294966784.0f32.to_bits()), rnd: Round::NearestEven, ftz: false });
        let est = self.value();
        self.ir.push(Ir::Cvt { dst: est, src: scaled, to_float: false, signed: false, frnd: None });
        let neg_d = self.value();
        self.ir.push(Ir::IMad { dst: neg_d, a: Val::V(d), b: Val::Imm(u32::MAX), c: Val::Imm(0) });
        let err = self.value();
        self.ir.push(Ir::IMad { dst: err, a: Val::V(est), b: Val::V(neg_d), c: Val::Imm(0) });
        let fix = self.value();
        self.ir.push(Ir::IMulHi { dst: fix, a: est, b: Val::V(err), signed: false });
        let rcp = self.value();
        self.ir.push(Ir::IMad { dst: rcp, a: Val::V(fix), b: Val::Imm(1), c: Val::V(est) });
        let q0 = self.value();
        self.ir.push(Ir::IMulHi { dst: q0, a: n, b: Val::V(rcp), signed: false });
        // r = n - q * d, as q * -d + n.
        let r0 = self.value();
        self.ir.push(Ir::IMad { dst: r0, a: Val::V(q0), b: Val::V(neg_d), c: Val::V(n) });
        // First correction.
        let ge = self.value();
        self.preds.insert(ge);
        self.ir.push(Ir::SetP { dst: ge, a: Val::V(r0), b: Val::V(d), cmp: Cmp::I(ICmp::Ge, false) });
        let r_less = self.value();
        self.ir.push(Ir::IMad { dst: r_less, a: Val::V(d), b: Val::Imm(u32::MAX), c: Val::V(r0) });
        let r1 = self.value();
        self.ir.push(Ir::Sel { dst: r1, cond: (ge, false), a: Val::V(r_less), b: Val::V(r0) });
        let q1 = if rem {
            None
        } else {
            let q_more = self.value();
            self.ir.push(Ir::IMad { dst: q_more, a: Val::V(q0), b: Val::Imm(1), c: Val::Imm(1) });
            let q1 = self.value();
            self.ir.push(Ir::Sel { dst: q1, cond: (ge, false), a: Val::V(q_more), b: Val::V(q0) });
            Some(q1)
        };
        // Second correction.
        let ge2 = self.value();
        self.preds.insert(ge2);
        self.ir.push(Ir::SetP { dst: ge2, a: Val::V(r1), b: Val::V(d), cmp: Cmp::I(ICmp::Ge, false) });
        let out = self.value();
        match q1 {
            None => {
                let r_less = self.value();
                self.ir.push(Ir::IMad { dst: r_less, a: Val::V(d), b: Val::Imm(u32::MAX), c: Val::V(r1) });
                self.ir.push(Ir::Sel { dst: out, cond: (ge2, false), a: Val::V(r_less), b: Val::V(r1) });
            }
            Some(q1) => {
                let q_more = self.value();
                self.ir.push(Ir::IMad { dst: q_more, a: Val::V(q1), b: Val::Imm(1), c: Val::Imm(1) });
                self.ir.push(Ir::Sel { dst: out, cond: (ge2, false), a: Val::V(q_more), b: Val::V(q1) });
            }
        }
        out
    }

    /// |x| as an unsigned value (i32::MIN gives 2^31): the larger of x
    /// and -x, signed.
    fn iabs(&mut self, x: V) -> V {
        let neg = self.value();
        self.ir.push(Ir::IMad { dst: neg, a: Val::V(x), b: Val::Imm(u32::MAX), c: Val::Imm(0) });
        let d = self.value();
        self.ir.push(Ir::IMnMx { dst: d, a: Val::V(x), b: Val::V(neg), max: true, signed: true });
        d
    }

    /// Signed n / d (OpSDiv), n % d with the dividend's sign (OpSRem) or
    /// the divisor's (OpSMod), for registers: NIR's emit_idiv - the
    /// unsigned operation on the magnitudes, the sign put back.
    fn idivmod(&mut self, n: V, d: V, opcode: u16) -> V {
        let (an, ad) = (self.iabs(n), self.iabs(d));
        let negative = |l: &mut Self, v: V| -> V {
            let p = l.value();
            l.preds.insert(p);
            l.ir.push(Ir::SetP { dst: p, a: Val::V(v), b: Val::Imm(0), cmp: Cmp::I(ICmp::Lt, true) });
            p
        };
        let neg_of = |l: &mut Self, v: V| -> V {
            let m = l.value();
            l.ir.push(Ir::IMad { dst: m, a: Val::V(v), b: Val::Imm(u32::MAX), c: Val::Imm(0) });
            m
        };
        if opcode == op::S_DIV {
            // The quotient is negative when exactly one operand is: the
            // sign bit of n ^ d.
            let x = self.value();
            self.ir.push(Ir::Lop3 { dst: x, a: n, b: Val::V(d), c: Val::Imm(0), lut: 0x3c });
            let sign = negative(self, x);
            let q = self.udivmod(an, ad, false);
            let mq = neg_of(self, q);
            let out = self.value();
            self.ir.push(Ir::Sel { dst: out, cond: (sign, false), a: Val::V(mq), b: Val::V(q) });
            return out;
        }
        let ln = negative(self, n);
        let r = self.udivmod(an, ad, true);
        let mr = neg_of(self, r);
        let res = self.value();
        self.ir.push(Ir::Sel { dst: res, cond: (ln, false), a: Val::V(mr), b: Val::V(r) });
        if opcode == op::S_REM {
            return res;
        }
        // OpSMod: res, or res + d where res is not zero and the signs of
        // n and d differ (NIR: bcsel(res == 0 || ln == ld, res, res + d)).
        let ld = negative(self, d);
        let same = self.plop((ln, false), (ld, false), |x, y| x == y);
        let zero = self.value();
        self.preds.insert(zero);
        self.ir.push(Ir::SetP { dst: zero, a: Val::V(res), b: Val::Imm(0), cmp: Cmp::I(ICmp::Eq, false) });
        let keep = self.plop((same, false), (zero, false), |x, y| x || y);
        let plus = self.value();
        self.ir.push(Ir::IMad { dst: plus, a: Val::V(res), b: Val::Imm(1), c: Val::V(d) });
        let out = self.value();
        self.ir.push(Ir::Sel { dst: out, cond: (keep, false), a: Val::V(res), b: Val::V(plus) });
        out
    }

    /// -x on integers: x * -1 + 0.
    fn negate_int(&mut self, x: V) -> Val {
        let d = self.value();
        let zero = self.int_reg(Val::Imm(0));
        self.ir.push(Ir::IMad { dst: d, a: Val::V(x), b: Val::Imm(u32::MAX), c: Val::V(zero) });
        Val::V(d)
    }

    /// n - q * d: the remainder of a division whose quotient is `q`.
    fn remainder(&mut self, n: V, q: Val, d: u32) -> Val {
        let qr = self.int_reg(q);
        let r = self.value();
        self.ir.push(Ir::IMad { dst: r, a: Val::V(qr), b: Val::Imm(d.wrapping_neg()), c: Val::V(n) });
        Val::V(r)
    }

    /// |x|, as GLSL.std.450 FAbs does it.
    fn fabs(&mut self, x: Val) -> Val {
        match x {
            Val::Imm(bits) => Val::Imm(bits & 0x7fff_ffff),
            x => self.min_max(x, neg(x), true),
        }
    }

    /// `v` rounded to an integral float in direction `mode` (FRND's
    /// rounding field). A constant is rounded here.
    fn frnd(&mut self, v: Val, mode: u8) -> Val {
        if let Val::Imm(bits) = v {
            if let Some(r) = round_constant(f32::from_bits(bits), mode) {
                return Val::Imm(r.to_bits());
            }
        }
        let src = match v {
            Val::V(r) => r,
            other => {
                let other = self.plain(other);
                self.int_reg(other)
            }
        };
        let d = self.value();
        self.ir.push(Ir::Cvt { dst: d, src, to_float: true, signed: false, frnd: Some(mode) });
        Val::V(d)
    }

    /// A special function of a value, in a register first if constant.
    fn mufu(&mut self, op: MuFu, v: Val) -> Val {
        let src = match v {
            Val::Imm(_) => {
                let r = self.value();
                self.ir.push(Ir::Mov { dst: r, src: v });
                Val::V(r)
            }
            v => v,
        };
        let d = self.value();
        self.ir.push(Ir::MuFu { dst: d, op, src });
        Val::V(d)
    }

    fn min_max(&mut self, a: Val, b: Val, max: bool) -> Val {
        if let (Val::Imm(p), Val::Imm(q)) = (a, b) {
            let (p, q) = (f32::from_bits(p), f32::from_bits(q));
            return Val::Imm(if max { p.max(q) } else { p.min(q) }.to_bits());
        }
        let (a, b) = split(a, b).expect("one is a register");
        let d = self.value();
        self.ir.push(Ir::FMnMx { dst: d, a, b, max });
        Val::V(d)
    }

    /// A value made real: a negated one computed as -x + -0.0, which is
    /// exact for every x, zeros included.
    fn plain(&mut self, v: Val) -> Val {
        match v {
            Val::N(_) => {
                let d = self.value();
                self.ir.push(Ir::FAdd { dst: d, a: v, b: Val::Imm(0x8000_0000), sat: false });
                Val::V(d)
            }
            v => v,
        }
    }

    /// A local's values made if nothing has written it yet - undefined
    /// in SPIR-V; zeros (`define_undefined` gives values never written
    /// a zero at the start).
    fn ensure_local(&mut self, var: Id) -> Result<(), String> {
        let whole = self.size(self.local_type(var)?)?;
        if self.has_cf {
            if !self.local_vars.contains_key(&var) {
                let xs: Vec<V> = (0..whole).map(|_| self.value()).collect();
                self.local_vars.insert(var, xs);
                self.local_known.remove(&var);
            }
        } else if !self.locals.contains_key(&var) {
            self.locals.insert(var, vec![Val::Imm(0); whole]);
        }
        Ok(())
    }

    /// Whether a run-time index picks element `k`: a predicate of
    /// `idx == k` (one ISETP), or known for a constant index.
    fn index_pick(&mut self, idx: Val, k: u32) -> Cond {
        match idx {
            Val::Imm(i) => Cond::Known(i == k),
            v => {
                let p = self.value();
                self.preds.insert(p);
                self.ir.push(Ir::SetP { dst: p, a: v, b: Val::Imm(k), cmp: Cmp::I(ICmp::Eq, false) });
                Cond::Pred(p, false)
            }
        }
    }

    /// `v` in a register, plain (a negated value made real first).
    fn reg_plain(&mut self, v: Val) -> V {
        let p = self.plain(v);
        self.int_reg(p)
    }

    /// x << by or x >> by (logical, or arithmetic with `signed`) on a
    /// register, by a constant below 32.
    fn shift(&mut self, x: V, by: u32, right: bool, signed: bool) -> V {
        if by == 0 {
            return x;
        }
        let d = self.value();
        self.ir.push(Ir::Shf { dst: d, x, by: by as u8, right, signed });
        d
    }

    /// `a | b` on registers or a constant.
    fn or(&mut self, a: Val, b: Val) -> Val {
        match (a, b) {
            (Val::Imm(p), Val::Imm(q)) => Val::Imm(p | q),
            (Val::Imm(0), x) | (x, Val::Imm(0)) => x,
            (x, y) => {
                let (r, o) = split(x, y).expect("one is a register");
                let r = self.int_reg(r);
                let d = self.value();
                self.ir.push(Ir::Lop3 { dst: d, a: r, b: o, c: Val::Imm(0), lut: 0xfc });
                Val::V(d)
            }
        }
    }

    /// A float to an integer, rounding toward zero (F2I, saturating as
    /// the card's does: NaN to 0), signed or not. Constants are done here
    /// the same way.
    fn f2i(&mut self, v: Val, signed: bool) -> Val {
        if let Val::Imm(b) = v {
            let x = f32::from_bits(b);
            return Val::Imm(if signed { x as i32 as u32 } else { x as u32 });
        }
        let src = self.reg_plain(v);
        let d = self.value();
        self.ir.push(Ir::Cvt { dst: d, src, to_float: false, signed, frnd: None });
        Val::V(d)
    }

    /// An integer to a float, rounded to nearest even (I2F).
    fn i2f(&mut self, v: Val, signed: bool) -> Val {
        if let Val::Imm(b) = v {
            return Val::Imm(if signed { (b as i32 as f32).to_bits() } else { (b as f32).to_bits() });
        }
        let src = self.int_reg(v);
        let d = self.value();
        self.ir.push(Ir::Cvt { dst: d, src, to_float: true, signed, frnd: None });
        Val::V(d)
    }

    /// The pack and unpack instructions of GLSL.std.450 as NIR lowers
    /// them for NAK (nir_opt_algebraic's lower_pack_* and
    /// lower_unpack_* rules, nir_lower_alu_width for the half-precision
    /// pair): 54 PackSnorm4x8, 55 PackUnorm4x8, 56 PackSnorm2x16, 57
    /// PackUnorm2x16, 58 PackHalf2x16, 60 UnpackSnorm2x16, 61
    /// UnpackUnorm2x16, 62 UnpackHalf2x16, 63 UnpackSnorm4x8. None: not
    /// one of these.
    fn pack_inst(&mut self, inst: u32, args: &[Vec<Val>]) -> Result<Option<Vec<Val>>, String> {
        if !matches!(inst, 54..=58 | 60..=63) {
            return Ok(None);
        }
        let a = args.first().ok_or("a pack or unpack of nothing")?.clone();
        Ok(Some(match inst {
            // f2u32(fround_even(fsat(v) * scale)), components packed from
            // the low bits up: unorm.
            55 | 57 => {
                let (scale, bits) = if inst == 55 { (255.0f32, 8) } else { (65535.0f32, 16) };
                let mut acc = Val::Imm(0);
                for (k, c) in a.iter().enumerate() {
                    let t = self.saturate(*c);
                    let m = self.mul(t, Val::Imm(scale.to_bits()));
                    let r = self.frnd(m, 0);
                    let u = self.f2i(r, false);
                    let part = match u {
                        Val::Imm(x) => Val::Imm(x.wrapping_shl(bits * k as u32)),
                        x => { let r = self.int_reg(x); Val::V(self.shift(r, bits * k as u32, false, false)) }
                    };
                    acc = self.or(acc, part);
                }
                vec![acc]
            }
            // extract_u(f2i32(fround_even(fmin(1, fmax(-1, v)) * scale))):
            // snorm, each component's low bits.
            54 | 56 => {
                let (scale, bits) = if inst == 54 { (127.0f32, 8) } else { (32767.0f32, 16) };
                let mask = (1u32 << bits) - 1;
                let mut acc = Val::Imm(0);
                for (k, c) in a.iter().enumerate() {
                    let lo = self.min_max(*c, Val::Imm((-1.0f32).to_bits()), true);
                    let t = self.min_max(lo, Val::Imm(1.0f32.to_bits()), false);
                    let m = self.mul(t, Val::Imm(scale.to_bits()));
                    let r = self.frnd(m, 0);
                    let i = self.f2i(r, true);
                    let part = match i {
                        Val::Imm(x) => Val::Imm((x & mask).wrapping_shl(bits * k as u32)),
                        x => {
                            let r = self.int_reg(x);
                            // The low bits shifted up: a left shift alone
                            // drops the sign bits above them, except for
                            // the lowest component, which is masked.
                            if k as u32 * bits + bits == 32 {
                                Val::V(self.shift(r, bits * k as u32, false, false))
                            } else {
                                let d = self.value();
                                self.ir.push(Ir::Lop3 { dst: d, a: r, b: Val::Imm(mask), c: Val::Imm(0), lut: 0xc0 });
                                Val::V(self.shift(d, bits * k as u32, false, false))
                            }
                        }
                    };
                    acc = self.or(acc, part);
                }
                vec![acc]
            }
            // pack_half_2x16_split(x, y): F2FP.PACK_AB with y high, x low
            // (NAK on SM86), rounded to nearest even.
            58 => {
                let (x, y) = (*a.first().ok_or("a half pack of nothing")?, *a.get(1).ok_or("a half pack of one")?);
                let (x, y) = (self.plain(x), self.plain(y));
                match (x, y) {
                    (Val::Imm(p), Val::Imm(q)) => vec![Val::Imm(f32_to_f16(p) as u32 | (f32_to_f16(q) as u32) << 16)],
                    _ => {
                        let hi = self.int_reg(y);
                        let d = self.value();
                        self.ir.push(Ir::F2FP { dst: d, a: hi, b: x });
                        vec![Val::V(d)]
                    }
                }
            }
            // f2f32 of each half (F2F.F32.F16, H0 then H1).
            62 => {
                let x = *a.first().ok_or("a half unpack of nothing")?;
                if let Val::Imm(w) = x {
                    vec![Val::Imm(f16_to_f32(w as u16)), Val::Imm(f16_to_f32((w >> 16) as u16))]
                } else {
                    let r = self.int_reg(x);
                    let mut out = Vec::new();
                    for high in [false, true] {
                        let d = self.value();
                        self.ir.push(Ir::F2F16 { dst: d, src: r, high });
                        out.push(Val::V(d));
                    }
                    out
                }
            }
            // u2f32(extract_u16(v, k)) * (1 / 65535).
            61 => {
                let x = *a.first().ok_or("an unpack of nothing")?;
                let mut out = Vec::new();
                for k in 0..2u32 {
                    let e = match x {
                        Val::Imm(w) => Val::Imm((w >> (16 * k)) & 0xffff),
                        x => {
                            let r = self.int_reg(x);
                            Val::V(if k == 0 {
                                let d = self.value();
                                self.ir.push(Ir::Lop3 { dst: d, a: r, b: Val::Imm(0xffff), c: Val::Imm(0), lut: 0xc0 });
                                d
                            } else {
                                self.shift(r, 16, true, false)
                            })
                        }
                    };
                    let f = self.i2f(e, false);
                    out.push(self.mul(f, Val::Imm((1.0f32 / 65535.0).to_bits())));
                }
                out
            }
            // fmin(1, fmax(-1, i2f(extract_i(v, k)) * (1 / scale))).
            60 | 63 => {
                let x = *a.first().ok_or("an unpack of nothing")?;
                let (n, bits, scale) = if inst == 60 { (2u32, 16u32, 32767.0f32) } else { (4, 8, 127.0) };
                let mut out = Vec::new();
                for k in 0..n {
                    let e = match x {
                        Val::Imm(w) => Val::Imm((((w << (32 - bits * (k + 1))) as i32) >> (32 - bits)) as u32),
                        x => {
                            let r = self.int_reg(x);
                            let up = self.shift(r, 32 - bits * (k + 1), false, false);
                            Val::V(self.shift(up, 32 - bits, true, true))
                        }
                    };
                    let f = self.i2f(e, true);
                    let m = self.mul(f, Val::Imm((1.0f32 / scale).to_bits()));
                    let lo = self.min_max(m, Val::Imm((-1.0f32).to_bits()), true);
                    out.push(self.min_max(lo, Val::Imm(1.0f32.to_bits()), false));
                }
                out
            }
            _ => unreachable!(),
        }))
    }

    /// fsat: clamped to [0, 1], NaN to 0 - FADD.SAT of -0.0, as the
    /// clamp's own lowering does; a constant here.
    fn saturate(&mut self, v: Val) -> Val {
        if let Val::Imm(b) = v {
            let x = f32::from_bits(b);
            return Val::Imm(if x > 0.0 { if x < 1.0 { b } else { 0x3f80_0000 } } else { 0 });
        }
        let d = self.value();
        self.ir.push(Ir::FAdd { dst: d, a: v, b: Val::Imm(0x8000_0000), sat: true });
        Val::V(d)
    }

    /// GLSL.std.450, the instructions DXVK and glslang emit, applied
    /// component by component.
    fn ext_inst(&mut self, inst: u32, args: &[Vec<Val>]) -> Result<Vec<Val>, String> {
        const FABS: u32 = 4;
        const SABS: u32 = 5;
        const FIND_ILSB: u32 = 73;
        const FIND_SMSB: u32 = 74;
        const FIND_UMSB: u32 = 75;
        const RADIANS: u32 = 11;
        const DEGREES: u32 = 12;
        const SIN: u32 = 13;
        const COS: u32 = 14;
        const TAN: u32 = 15;
        const EXP: u32 = 27;
        const LOG: u32 = 28;
        const EXP2: u32 = 29;
        const LOG2: u32 = 30;
        const SQRT: u32 = 31;
        const INVERSE_SQRT: u32 = 32;
        const FMIN: u32 = 37;
        const FMAX: u32 = 40;
        const FCLAMP: u32 = 43;
        const FMA: u32 = 50;
        const NMIN: u32 = 79;
        const NMAX: u32 = 80;
        const NCLAMP: u32 = 81;
        const ROUND: u32 = 1;
        const ROUND_EVEN: u32 = 2;
        const TRUNC: u32 = 3;
        const FLOOR: u32 = 8;
        const CEIL: u32 = 9;
        const FRACT: u32 = 10;
        const POW: u32 = 26;
        const MATRIX_INVERSE: u32 = 34;
        const UMIN: u32 = 38;
        const SMIN: u32 = 39;
        const UMAX: u32 = 41;
        const SMAX: u32 = 42;
        const UCLAMP: u32 = 44;
        const SCLAMP: u32 = 45;
        const FMIX: u32 = 46;
        // A matrix inverse is of the whole matrix, not component by
        // component. Only a constant one is compiled: it is worked out
        // here, in double precision, and becomes constants.
        if inst == MATRIX_INVERSE {
            let m = args.first().ok_or("a matrix inverse of nothing")?;
            let k: Option<Vec<f64>> = m.iter().map(|v| match v {
                Val::Imm(b) => Some(f32::from_bits(*b) as f64),
                _ => None,
            }).collect();
            let Some(k) = k else {
                return Err("a matrix inverse of a matrix that is not constant is not compiled yet".into());
            };
            let inv = invert(&k).ok_or("a matrix inverse of a matrix that has none")?;
            return Ok(inv.into_iter().map(|x| Val::Imm((x as f32).to_bits())).collect());
        }
        if let Some(r) = self.pack_inst(inst, args)? {
            return Ok(r);
        }
        // UnpackUnorm4x8 (64): byte k of the word over 255, as a vec4.
        // Each byte isolated (a shift then a mask - LOP3 with 0xff),
        // converted unsigned and multiplied by 1/255, the precision the
        // spec allows for it; constants are worked out here.
        if inst == 64 {
            let x = args.first().and_then(|a| a.first().copied()).ok_or("an unpack of nothing")?;
            let mut out = Vec::new();
            for k in 0..4u32 {
                out.push(match x {
                    Val::Imm(w) => Val::Imm((((w >> (8 * k)) & 0xff) as f32 / 255.0).to_bits()),
                    x => {
                        let r = self.int_reg(x);
                        let shifted = if k == 0 {
                            r
                        } else {
                            let d = self.value();
                            self.ir.push(Ir::Shf { dst: d, x: r, by: (8 * k) as u8, right: true, signed: false });
                            d
                        };
                        let byte = self.value();
                        self.ir.push(Ir::Lop3 { dst: byte, a: shifted, b: Val::Imm(0xff), c: Val::Imm(0), lut: 0xc0 });
                        let f = self.value();
                        self.ir.push(Ir::Cvt { dst: f, src: byte, to_float: true, signed: false, frnd: None });
                        self.mul(Val::V(f), Val::Imm((1.0f32 / 255.0).to_bits()))
                    }
                });
            }
            return Ok(out);
        }
        let n = args.first().map(|a| a.len()).unwrap_or(0);
        let arg = |k: usize, i: usize| -> Result<Val, String> {
            let a = args.get(k).ok_or("an extended instruction with too few operands")?;
            Ok(if a.len() == 1 { a[0] } else { a[i] })
        };
        let mut out = Vec::new();
        for i in 0..n {
            let x = arg(0, i)?;
            out.push(match inst {
                FMA => {
                    let (b, c) = (arg(1, i)?, arg(2, i)?);
                    self.fma(x, b, c)
                }
                INVERSE_SQRT => self.mufu(MuFu::Rsq, x),
                SQRT => self.mufu(MuFu::Sqrt, x),
                EXP2 => self.mufu(MuFu::Exp2, x),
                LOG2 => self.mufu(MuFu::Log2, x),
                // MUFU.SIN and MUFU.COS take the angle in turns, not
                // radians: since Volta they compute sin(2 pi x), and the
                // range reduction older parts did with RRO is the
                // multiply by 1/(2 pi) here (NIR's fsin_normalized_2_pi,
                // which NAK lowers sin and cos to on SM70 and later).
                SIN | COS => {
                    let turns = self.mul(x, Val::Imm((0.5 * core::f32::consts::FRAC_1_PI).to_bits()));
                    self.mufu(if inst == SIN { MuFu::Sin } else { MuFu::Cos }, turns)
                }
                // sin over cos, as GLSL defines it.
                TAN => {
                    let turns = self.mul(x, Val::Imm((0.5 * core::f32::consts::FRAC_1_PI).to_bits()));
                    let s = self.mufu(MuFu::Sin, turns);
                    let c = self.mufu(MuFu::Cos, turns);
                    let r = self.mufu(MuFu::Rcp, c);
                    self.mul(s, r)
                }
                // e^x as 2^(x log2 e), and ln x as log2(x) ln 2.
                EXP => {
                    let t = self.mul(x, Val::Imm(core::f32::consts::LOG2_E.to_bits()));
                    self.mufu(MuFu::Exp2, t)
                }
                LOG => {
                    let l = self.mufu(MuFu::Log2, x);
                    self.mul(l, Val::Imm(core::f32::consts::LN_2.to_bits()))
                }
                RADIANS => self.mul(x, Val::Imm((core::f32::consts::PI / 180.0).to_bits())),
                DEGREES => self.mul(x, Val::Imm((180.0 / core::f32::consts::PI).to_bits())),
                // |x|, two's complement: IABS (NAK's iabs); the most
                // negative number stays itself, as GLSL leaves it.
                SABS => match x {
                    Val::Imm(k) => Val::Imm((k as i32).wrapping_abs() as u32),
                    x => {
                        let s = self.int_reg(x);
                        let d = self.value();
                        self.ir.push(Ir::IAbs { dst: d, src: s });
                        Val::V(d)
                    }
                },
                // The lowest set bit: the bits reversed, then FLO with
                // .SH - 31 minus the reversed value's leading one, which
                // is the original's lowest (NAK's find_lsb). -1 for 0.
                FIND_ILSB => match x {
                    Val::Imm(k) => Val::Imm(if k == 0 { u32::MAX } else { k.trailing_zeros() }),
                    x => {
                        let s = self.int_reg(x);
                        let rev = self.value();
                        self.ir.push(Ir::BRev { dst: rev, src: s });
                        let d = self.value();
                        self.ir.push(Ir::Flo { dst: d, src: rev, signed: false, shift: true });
                        Val::V(d)
                    }
                },
                // The highest set bit, or (signed) the highest bit unlike
                // the sign: FLO.U32 / FLO.S32 (NAK's ufind_msb/ifind_msb).
                FIND_UMSB | FIND_SMSB => match x {
                    Val::Imm(k) => {
                        let k = if inst == FIND_SMSB && (k as i32) < 0 { !k } else { k };
                        Val::Imm(if k == 0 { u32::MAX } else { 31 - k.leading_zeros() })
                    }
                    x => {
                        let s = self.int_reg(x);
                        let d = self.value();
                        self.ir.push(Ir::Flo { dst: d, src: s, signed: inst == FIND_SMSB, shift: false });
                        Val::V(d)
                    }
                },
                FABS => match x {
                    Val::Imm(bits) => Val::Imm(bits & 0x7fff_ffff),
                    x => self.min_max(x, neg(x), true),
                },
                FMIN | NMIN => {
                    let b = arg(1, i)?;
                    self.min_max(x, b, false)
                }
                FMAX | NMAX => {
                    let b = arg(1, i)?;
                    self.min_max(x, b, true)
                }
                // x^y as 2^(y log2 x), as NAK does: undefined for x < 0,
                // as SPIR-V leaves it.
                POW => {
                    let y = arg(1, i)?;
                    // Not folded when constant: there is no exact pow
                    // here without std, and the card's answer is the one
                    // a run would give.
                    let l = self.mufu(MuFu::Log2, x);
                    let t = self.mul(l, y);
                    self.mufu(MuFu::Exp2, t)
                }
                // Rounding to an integral float: FRND, its mode the
                // direction (NAK's FRndMode: 0 nearest even, 1 toward
                // -inf, 2 toward +inf, 3 toward zero). Round's halfway
                // direction is the implementation's to choose; nearest
                // even, as NAK gives it.
                ROUND | ROUND_EVEN => self.frnd(x, 0),
                FLOOR => self.frnd(x, 1),
                CEIL => self.frnd(x, 2),
                TRUNC => self.frnd(x, 3),
                // x - floor(x).
                FRACT => {
                    let f = self.frnd(x, 1);
                    self.add(x, neg(f))
                }
                // x + (y - x) a.
                FMIX => {
                    let (y, t) = (arg(1, i)?, arg(2, i)?);
                    let diff = self.add(y, neg(x));
                    self.fma(diff, t, x)
                }
                // Integer minimum and maximum: folded when constant,
                // else IMNMX (NAK's imnmx), the register first.
                UMIN | SMIN | UMAX | SMAX => {
                    let y = arg(1, i)?;
                    let max = matches!(inst, UMAX | SMAX);
                    let signed = matches!(inst, SMIN | SMAX);
                    self.imnmx(x, y, max, signed)
                }
                // min(max(x, lo), hi), as GLSL defines it.
                UCLAMP | SCLAMP => {
                    let (lo, hi) = (arg(1, i)?, arg(2, i)?);
                    let signed = inst == SCLAMP;
                    let m = self.imnmx(x, lo, true, signed);
                    self.imnmx(m, hi, false, signed)
                }
                FCLAMP | NCLAMP => {
                    let (lo, hi) = (arg(1, i)?, arg(2, i)?);
                    match (x, lo, hi) {
                        // Saturation: one add with the clamp built in.
                        (Val::V(_) | Val::N(_), Val::Imm(0), Val::Imm(0x3f80_0000)) => {
                            let d = self.value();
                            self.ir.push(Ir::FAdd { dst: d, a: x, b: Val::Imm(0x8000_0000), sat: true });
                            Val::V(d)
                        }
                        _ => {
                            let m = self.min_max(x, lo, true);
                            self.min_max(m, hi, false)
                        }
                    }
                }
                other => return Err(format!("GLSL.std.450 instruction {other} is not compiled yet")),
            });
        }
        Ok(out)
    }

    /// One instruction of a block's body.
    fn inst(&mut self, inst: &Inst) -> Result<(), String> {
        {
            let w = &inst.words;
            // Every instruction with a result says its type first. The
            // ones with none are kept out by name: an OpImageWrite's
            // words 1 and 2 are its image and coordinate, and recording
            // the image's type against the coordinate (a shared constant,
            // often) broke every later extract or fold of it - found by
            // review before it ran (2026-12-24). OpLine 8, OpStore 62,
            // OpCopyMemory 63, OpImageWrite 99, the barriers 224 and 225,
            // OpAtomicStore 228, the merges 246 and 247, OpBranch 249,
            // OpBranchConditional 250, OpSwitch 251, OpReturnValue 254.
            const NO_RESULT: [u16; 12] = [8, 62, 63, 99, 224, 225, 228, 246, 247, 249, 250, 251];
            if w.len() >= 3 && !matches!(inst.opcode, op::STORE | op::LABEL | op::RETURN | 254)
                && !NO_RESULT.contains(&inst.opcode)
            {
                self.types.insert(w[2], w[1]);
            }
            // What specialization (or the shader) made constant is
            // computed here, not on the card: integer arithmetic,
            // comparisons, logic, select, conversions. Extracts and
            // shuffles of constants already come out constant below.
            if matches!(inst.opcode,
                op::S_NEGATE | op::I_ADD | op::I_SUB | op::I_MUL | op::U_DIV | op::S_DIV | op::U_MOD
                | op::S_REM | op::S_MOD | op::SHIFT_RIGHT_LOGICAL..=op::NOT
                | op::LOGICAL_EQUAL..=op::F_UNORD_GREATER_THAN_EQUAL
                | op::U_CONVERT | op::S_CONVERT | op::COMPOSITE_INSERT)
            {
                if let Some(v) = self.fold(inst) {
                    self.set_values(w[2], v);
                    return Ok(());
                }
            }
            match inst.opcode {
                op::LABEL | op::RETURN => {}
                // Booleans: negation flips a predicate's sense; and, or,
                // equality of a known boolean with a predicate decide or
                // pass the predicate on; of two predicates, a PLOP3.
                // Component by component for vectors.
                op::LOGICAL_NOT => {
                    let c = self.conds(w[3])?.into_iter().map(|c| match c {
                        Cond::Known(k) => Cond::Known(!k),
                        Cond::Pred(p, n) => Cond::Pred(p, !n),
                    }).collect();
                    self.set_conds(w[2], c);
                }
                op::LOGICAL_EQUAL..=op::LOGICAL_AND => {
                    let (a, b) = (self.conds(w[3])?, self.conds(w[4])?);
                    if a.len() != b.len() {
                        return Err("a logical operation on booleans of different sizes".into());
                    }
                    let f: fn(bool, bool) -> bool = match inst.opcode {
                        op::LOGICAL_EQUAL => |x, y| x == y,
                        op::LOGICAL_NOT_EQUAL => |x, y| x != y,
                        op::LOGICAL_OR => |x, y| x || y,
                        _ => |x, y| x && y,
                    };
                    let mut out = Vec::new();
                    for (x, y) in a.into_iter().zip(b) {
                        out.push(self.combine(x, y, f));
                    }
                    self.set_conds(w[2], out);
                }
                // All and any of a vector of booleans: an and (or) of
                // its components.
                op::ALL | op::ANY => {
                    let c = self.conds(w[3])?;
                    if c.is_empty() {
                        return Err("all or any of nothing".into());
                    }
                    let f: fn(bool, bool) -> bool = if inst.opcode == op::ALL { |x, y| x && y } else { |x, y| x || y };
                    let mut acc = c[0];
                    for x in &c[1..] {
                        acc = self.combine(acc, *x, f);
                    }
                    self.set_conds(w[2], vec![acc]);
                }
                // Select: on a condition the compiler knows, the operand
                // it picks; on a predicate, SEL - component by component
                // for a vector of conditions, or one condition for all.
                op::SELECT => {
                    let c = self.conds(w[3])?;
                    if c.len() == 1 {
                        if let Cond::Known(k) = c[0] {
                            self.alias(w[2], if k { w[4] } else { w[5] })?;
                            return Ok(());
                        }
                    }
                    if self.is_bool_type(w[1]) {
                        // Booleans picked component by component on
                        // known conditions; on a predicate it would take
                        // a predicate select.
                        let (a, b) = (self.conds(w[4])?, self.conds(w[5])?);
                        let mut out = Vec::new();
                        for k in 0..a.len().min(b.len()) {
                            match if c.len() == 1 { c[0] } else { c.get(k).copied().ok_or("a select whose condition and operands differ in size")? } {
                                Cond::Known(t) => out.push(if t { a[k] } else { b[k] }),
                                Cond::Pred(..) => return Err("a select between booleans on a condition that is not a constant is not compiled yet".into()),
                            }
                        }
                        self.set_conds(w[2], out);
                        return Ok(());
                    }
                    let (a, b) = (self.get(w[4])?, self.get(w[5])?);
                    if a.len() != b.len() || (c.len() != 1 && c.len() != a.len()) {
                        return Err("a select whose condition and operands differ in size".into());
                    }
                    let mut out = Vec::new();
                    for k in 0..a.len() {
                        out.push(match if c.len() == 1 { c[0] } else { c[k] } {
                            Cond::Known(t) => if t { a[k] } else { b[k] },
                            Cond::Pred(p, n) => self.select(p, n, a[k], b[k]),
                        });
                    }
                    self.set_values(w[2], out);
                }
                op::VARIABLE => {
                    self.places.insert(w[2], Place::Local(w[2]));
                }
                op::ACCESS_CHAIN | op::IN_BOUNDS_ACCESS_CHAIN => {
                    let base = self.place(w[3])?;
                    let index = |i: usize| self.m.constants.get(&w[i]).copied();
                    if let Place::Uniform { .. } = base {
                        let p = self.uniform_chain(base, &w[4..])?;
                        self.places.insert(w[2], p);
                        return Ok(());
                    }
                    if let Place::Mem { .. } | Place::BufferArray { .. } | Place::Builtin { .. } = base {
                        let p = self.mem_chain(base, &w[4..])?;
                        self.places.insert(w[2], p);
                        return Ok(());
                    }
                    if let Place::VertexArray { .. } | Place::VertexBlock { .. } | Place::VertexIn { .. } = base {
                        let p = self.vertex_chain(base, &w[4..])?;
                        self.places.insert(w[2], p);
                        return Ok(());
                    }
                    if let Place::PartArray { set, binding, dim } = base {
                        if w.len() != 5 {
                            return Err("an access chain into an array of arrays of descriptors".into());
                        }
                        let index = self.get(w[4])?[0];
                        self.places.insert(w[2], Place::Part { set, binding, dim, index: Some(index) });
                        return Ok(());
                    }
                    // Into a local: constant indices only, walked through
                    // the variable's type to the words they pick.
                    if let Place::Local(_) | Place::LocalAt { .. } | Place::LocalDyn { .. } = base {
                        // The words picked so far: from `at` (of the whole
                        // variable, or within the element of a run-time
                        // index already met).
                        let (var, mut at, mut ty, mut dynamic) = match base {
                            Place::LocalAt { var, at, ty } => (var, at, ty, None),
                            Place::Local(var) => (var, 0, self.local_type(var)?, None),
                            Place::LocalDyn { var, at, stride, count, idx, inner, ty } => (var, inner, ty, Some((at, stride, count, idx))),
                            _ => unreachable!(),
                        };
                        for id in &w[4..] {
                            let i = match self.get(*id).ok().filter(|v| v.len() == 1).map(|v| v[0]) {
                                Some(Val::Imm(i)) => i,
                                // A run-time index into an array, a matrix or
                                // a vector: one per access chain.
                                Some(v @ Val::V(_)) if dynamic.is_none() => {
                                    let (element, size, count) = match self.m.types.get(&ty) {
                                        Some(Type::Vector { component, count }) => (*component, 1, *count),
                                        Some(Type::Matrix { column, count }) => (*column, self.size(*column)?, *count),
                                        Some(Type::Array { element, length }) => (*element, self.size(*element)?,
                                            *self.m.constants.get(length).ok_or("a local array of no constant length")?),
                                        _ => return Err("a run-time index into a local of a type not carried yet".into()),
                                    };
                                    if count > 64 {
                                        return Err("a run-time index into a local array of more than 64 elements is not compiled yet".into());
                                    }
                                    dynamic = Some((at, size as u32, count, v));
                                    at = 0;
                                    ty = element;
                                    continue;
                                }
                                _ => return Err("a second run-time index into a local is not compiled yet".into()),
                            };
                            // A struct member: the words of the members
                            // before it.
                            if let Some(Type::Struct { members }) = self.m.types.get(&ty).cloned() {
                                let k = i as usize;
                                let member = *members.get(k).ok_or("a struct member past the last")?;
                                for m in &members[..k] {
                                    at += self.size(*m)? as u32;
                                }
                                ty = member;
                                continue;
                            }
                            let (element, size) = match self.m.types.get(&ty) {
                                Some(Type::Vector { component, .. }) => (*component, 1),
                                Some(Type::Matrix { column, .. }) => (*column, self.size(*column)?),
                                Some(Type::Array { element, .. }) => (*element, self.size(*element)?),
                                _ => return Err("an access chain into a local of a type not carried yet".into()),
                            };
                            at += i * size as u32;
                            ty = element;
                        }
                        self.places.insert(w[2], match dynamic {
                            None => Place::LocalAt { var, at, ty },
                            Some((base_at, stride, count, idx)) => Place::LocalDyn { var, at: base_at, stride, count, idx, inner: at, ty },
                        });
                        return Ok(());
                    }
                    let p = match base {
                        // The output block: its member by BuiltIn decoration.
                        Place::PerVertex => {
                            let (Some(k), Stage::Vertex | Stage::Geometry) = (index(4), self.stage) else {
                                return Err("a gl_PerVertex output indexed dynamically, or outside a vertex or geometry shader".into());
                            };
                            let ptr = self.m.variables.get(&w[3]).map(|v| v.0)
                                .ok_or("a gl_PerVertex that is not a variable")?;
                            let block = self.m.pointee(ptr).ok_or("a gl_PerVertex that is not a pointer")?;
                            if self.per_vertex_member(block, k)?.0 != POSITION {
                                return Err("a gl_PerVertex output member other than Position (point size, clip or cull distance)".into());
                            }
                            // The position whole, or one component of it
                            // (gl_Position.y = ...: a second index).
                            match (w.len(), w.get(5).and_then(|id| self.m.constants.get(id).copied())) {
                                (5, _) => Place::Output { addr: POSITION, comps: 4 },
                                (6, Some(c)) if c < 4 => Place::Output { addr: POSITION + 4 * c as u16, comps: 1 },
                                _ => return Err("an access chain into gl_Position past one constant component".into()),
                            }
                        }
                        Place::Output { addr, .. } if w.len() == 5 => match index(4) {
                            Some(i) => Place::Output { addr: addr + 4 * i as u16, comps: 1 },
                            None => return Err("a dynamic index".into()),
                        },
                        Place::Input { addr, flat, linear, at, .. } if w.len() == 5 => match index(4) {
                            Some(i) => Place::Input { addr: addr + 4 * i as u16, comps: 1, flat, linear, at },
                            None => return Err("a dynamic index".into()),
                        },
                        _ => return Err("an access chain not carried yet".into()),
                    };
                    self.places.insert(w[2], p);
                }
                op::LOAD => {
                    let p = self.place(w[3])?;
                    if let Place::Texture { set, binding, dim, ms } = p {
                        let (cb, offset) = (self.bind)(set, binding, Kind::Texture).ok_or_else(|| {
                            format!("descriptor set {set} binding {binding} is not in the pipeline layout")
                        })?;
                        self.textures.insert(w[2], (TexSrc::Bound(cb, offset), dim));
                        if ms {
                            self.ms_textures.insert(w[2]);
                        }
                        return Ok(());
                    }
                    if let Place::Part { set, binding, dim, index } = p {
                        let (cb, offset) = (self.bind)(set, binding, Kind::Texture).ok_or_else(|| {
                            format!("descriptor set {set} binding {binding} is not in the pipeline layout")
                        })?;
                        self.parts.insert(w[2], (Word { cb, offset, index }, dim));
                        return Ok(());
                    }
                    // A boolean local: in the block that stored it, what was
                    // stored; elsewhere its registers (1 or 0, written by
                    // every store) read back into predicates of this block.
                    if let Place::Local(var) = p {
                        if let Some((c, b)) = self.bool_locals.get(&var).cloned() {
                            self.types.insert(w[2], w[1]);
                            if b == self.block {
                                self.set_conds(w[2], c);
                                return Ok(());
                            }
                            let xs = self.local_vars.get(&var).cloned()
                                .ok_or("a boolean variable read outside the block that wrote it, not carried")?;
                            let mut out = Vec::new();
                            for x in xs {
                                let d = self.value();
                                self.ir.push(Ir::Mov { dst: d, src: Val::V(x) });
                                out.push(Cond::Pred(self.reload_pred(d), false));
                            }
                            self.set_conds(w[2], out);
                            return Ok(());
                        }
                    }
                    let v = self.load(p)?;
                    self.set_values(w[2], v);
                    self.types.insert(w[2], w[1]);
                }
                // Samples, gathers and the level-of-detail query: TEX,
                // TLD4, TXD and TMML (`sample`).
                op::IMAGE_SAMPLE_IMPLICIT_LOD | 88 | 89 | 90 | 96 | 97 | 105 => self.sample(inst.opcode, w)?,
                // texelFetch: TLD at integer coordinates (`fetch`).
                op::IMAGE_FETCH => self.fetch(w)?,
                // OpImage: the image of a sampled image, for a query or a
                // fetch - its own word, or a combined image-sampler's
                // handle, whose low 20 bits are the image's header.
                100 => {
                    let (src, dim) = *self.textures.get(&w[3]).ok_or("OpImage of an image that is not loaded")?;
                    let word = match src {
                        TexSrc::Bound(cb, offset) => Word { cb, offset, index: None },
                        TexSrc::Pair(image, _) => image,
                    };
                    let kind = if self.ms_textures.contains(&w[3]) { ImageKind::Multisampled(dim) }
                               else { ImageKind::Sampled(dim) };
                    self.parts.insert(w[2], (word, Some(kind)));
                }
                // textureSize (with a level, or of a level-less image),
                // textureQueryLevels and textureSamples: TXQ (`query`).
                103 | 104 | 106 | 107 => self.query(inst.opcode, w)?,
                // Storage images and storage texel buffers: SULD, SUST,
                // and the texel an atomic names (compile/image.rs).
                98 => self.storage_read(w)?,
                99 => self.storage_write(w)?,
                60 => self.texel_pointer(w)?,
                op::STORE => {
                    let p = self.place(w[1])?;
                    // A boolean into a local: its predicates remembered,
                    // for a load in this block.
                    if self.is_bool(w[2]) {
                        let Place::Local(var) = p else {
                            return Err("a boolean stored other than to a whole local is not compiled yet".into());
                        };
                        let c = self.conds(w[2])?;
                        // With control flow, also as registers holding 1 or
                        // 0, for a load in another block; the copies go if
                        // nothing loads them there.
                        if self.has_cf {
                            if !self.local_vars.contains_key(&var) {
                                let xs: Vec<V> = (0..c.len()).map(|_| self.value()).collect();
                                self.local_vars.insert(var, xs);
                            }
                            let xs = self.local_vars[&var].clone();
                            if xs.len() != c.len() {
                                return Err("a boolean local stored at two sizes".into());
                            }
                            let mut moves = Vec::new();
                            for (x, k) in xs.iter().zip(c.iter()) {
                                let v = match *k {
                                    Cond::Known(t) => Val::Imm(t as u32),
                                    Cond::Pred(p, n) => self.select(p, n, Val::Imm(1), Val::Imm(0)),
                                };
                                moves.push((*x, v));
                            }
                            self.ir.push(Ir::Copy { moves });
                        }
                        self.bool_locals.insert(var, (c, self.block));
                        return Ok(());
                    }
                    let v = self.get(w[2])?;
                    self.store(p, v)?;
                }
                // Vectors of booleans are put together, taken apart and
                // shuffled component by component as their conditions.
                op::COMPOSITE_CONSTRUCT | op::COMPOSITE_EXTRACT | op::VECTOR_SHUFFLE if self.is_bool_type(w[1]) => {
                    let out = match inst.opcode {
                        op::COMPOSITE_CONSTRUCT => {
                            let mut out = Vec::new();
                            for part in &w[3..] {
                                out.extend(self.conds(*part)?);
                            }
                            out
                        }
                        op::COMPOSITE_EXTRACT => {
                            let c = self.conds(w[3])?;
                            if w.len() != 5 {
                                return Err("an extract from a boolean composite other than a vector's component".into());
                            }
                            vec![*c.get(w[4] as usize).ok_or("an extract past a boolean vector's end")?]
                        }
                        _ => {
                            let (a, b) = (self.conds(w[3])?, self.conds(w[4])?);
                            let mut out = Vec::new();
                            for sel in &w[5..] {
                                let k = *sel as usize;
                                out.push(if k < a.len() { a[k] } else { *b.get(k - a.len()).ok_or("a shuffle past the end")? });
                            }
                            out
                        }
                    };
                    self.set_conds(w[2], out);
                }
                op::COMPOSITE_CONSTRUCT => {
                    let mut out = Vec::new();
                    for part in &w[3..] {
                        out.extend(self.get(*part)?);
                    }
                    self.set_values(w[2], out);
                }
                op::COMPOSITE_EXTRACT => {
                    let v = self.get(w[3])?;
                    let mut ty = self.type_of(w[3])?;
                    let mut at = 0usize;
                    for index in &w[4..] {
                        let (element, size) = match self.m.types.get(&ty) {
                            Some(Type::Vector { component, .. }) => (*component, 1),
                            Some(Type::Matrix { column, .. }) => (*column, self.size(*column)?),
                            Some(Type::Array { element, .. }) => (*element, self.size(*element)?),
                            // A struct value (IAddCarry's, ISubBorrow's):
                            // its members' words one after another.
                            Some(Type::Struct { members }) => {
                                let members = members.clone();
                                let i = *index as usize;
                                let m = *members.get(i).ok_or("an extract past a struct's end")?;
                                for x in &members[..i] {
                                    at += self.size(*x)?;
                                }
                                (m, 0)
                            }
                            _ => return Err("an extract from a composite not carried yet".into()),
                        };
                        at += *index as usize * size;
                        ty = element;
                    }
                    let n = self.size(ty)?;
                    let out = v.get(at..at + n).ok_or("an extract past the end")?.to_vec();
                    self.set_values(w[2], out);
                }
                op::VECTOR_SHUFFLE => {
                    let (a, b) = (self.get(w[3])?, self.get(w[4])?);
                    let mut out = Vec::new();
                    for sel in &w[5..] {
                        let s = *sel as usize;
                        out.push(if s < a.len() { a[s] } else { *b.get(s - a.len()).ok_or("a shuffle past the end")? });
                    }
                    self.set_values(w[2], out);
                }
                op::FUNCTION_CALL => self.call(inst)?,
                // OpCopyLogical (400): the same words under a type laid out
                // the same way - a copy of the value, like OpCopyObject.
                op::COPY_OBJECT | 400 => self.alias(w[2], w[3])?,
                // OpEmitVertex, OpEndPrimitive, and their stream forms -
                // stream 0 alone: other streams feed transform feedback,
                // which this driver does not have (geometryStreams is not
                // reported).
                218 | 219 => self.emit(inst.opcode == 219)?,
                220 | 221 => {
                    if self.m.constants.get(&w[1]).copied() != Some(0) {
                        return Err("a geometry shader vertex stream other than 0 (transform feedback is not done)".into());
                    }
                    self.emit(inst.opcode == 221)?
                }
                op::DEMOTE => {
                    if self.stage != Stage::Fragment {
                        return Err("demote outside a pixel shader".into());
                    }
                    self.kills = true;
                    self.ir.push(Ir::Kill { cond: None });
                }
                // Bitwise and/or/xor: one LOP3 per component, the
                // register first (they commute).
                op::BITWISE_OR | op::BITWISE_XOR | op::BITWISE_AND => {
                    let (a, b) = (self.get(w[3])?, self.get(w[4])?);
                    let (lut, f): (u8, fn(u32, u32) -> u32) = match inst.opcode {
                        op::BITWISE_OR => (0xfc, |p, q| p | q),
                        op::BITWISE_XOR => (0x3c, |p, q| p ^ q),
                        _ => (0xc0, |p, q| p & q),
                    };
                    let mut out = Vec::new();
                    for (x, y) in a.into_iter().zip(b) {
                        out.push(match (x, y) {
                            (Val::Imm(p), Val::Imm(q)) => Val::Imm(f(p, q)),
                            (x, y) => {
                                let (r, o) = split(x, y).expect("one is a register");
                                let r = self.int_reg(r);
                                let d = self.value();
                                self.ir.push(Ir::Lop3 { dst: d, a: r, b: o, c: Val::Imm(0), lut });
                                Val::V(d)
                            }
                        });
                    }
                    self.set_values(w[2], out);
                }
                op::NOT => {
                    let a = self.get(w[3])?;
                    let mut out = Vec::new();
                    for x in a {
                        out.push(match x {
                            Val::Imm(p) => Val::Imm(!p),
                            x => {
                                let r = self.int_reg(x);
                                let d = self.value();
                                self.ir.push(Ir::Lop3 { dst: d, a: r, b: Val::Imm(0), c: Val::Imm(0), lut: 0x0f });
                                Val::V(d)
                            }
                        });
                    }
                    self.set_values(w[2], out);
                }
                op::I_MUL => {
                    let (a, b) = (self.get(w[3])?, self.get(w[4])?);
                    let mut out = Vec::new();
                    for (x, y) in a.into_iter().zip(b) {
                        out.push(match (x, y) {
                            (Val::Imm(p), Val::Imm(q)) => Val::Imm(p.wrapping_mul(q)),
                            (x, y) => {
                                let (r, o) = split(x, y).expect("one is a register");
                                let d = self.value();
                                self.ir.push(Ir::IMad { dst: d, a: r, b: o, c: Val::Imm(0) });
                                Val::V(d)
                            }
                        });
                    }
                    self.set_values(w[2], out);
                }
                // Shifts: by a constant (taken mod 32, as SPIR-V leaves
                // larger ones undefined), or by a value.
                // Unsigned division and remainder: folded when both are
                // constant; by a constant power of two, a shift or a mask.
                // Anything else (NAK's reciprocal sequence with IMAD.HI)
                // is not compiled yet.
                op::U_DIV | op::U_MOD => {
                    let (a, b) = (self.get(w[3])?, self.get(w[4])?);
                    let div = inst.opcode == op::U_DIV;
                    let mut out = Vec::new();
                    for (i, x) in a.into_iter().enumerate() {
                        let y = if b.len() == 1 { b[0] } else { b[i] };
                        out.push(match (x, y) {
                            // Division by zero is undefined; the folding
                            // in spirv.rs gives the same answers.
                            (Val::Imm(p), Val::Imm(q)) => Val::Imm(match (div, q) {
                                (true, 0) => u32::MAX,
                                (false, 0) => p,
                                (true, q) => p / q,
                                (false, q) => p % q,
                            }),
                            (x, Val::Imm(q)) if q.is_power_of_two() => {
                                let k = q.trailing_zeros();
                                if div && k == 0 {
                                    x
                                } else if div {
                                    let r = self.int_reg(x);
                                    let d = self.value();
                                    self.ir.push(Ir::Shf { dst: d, x: r, by: k as u8, right: true, signed: false });
                                    Val::V(d)
                                } else {
                                    let r = self.int_reg(x);
                                    let d = self.value();
                                    self.ir.push(Ir::Lop3 { dst: d, a: r, b: Val::Imm(q - 1), c: Val::Imm(0), lut: 0xc0 });
                                    Val::V(d)
                                }
                            }
                            // Any other constant below 2^31: a multiply-high
                            // by its magic number.
                            (x, Val::Imm(q)) if q != 0 && q < 0x8000_0000 => {
                                let r = self.int_reg(x);
                                let quot = self.udiv_const(r, q);
                                if div { quot } else { self.remainder(r, quot, q) }
                            }
                            // Anything else: NIR's emit_udiv, which NAK
                            // runs (nir_lower_idiv with default options).
                            (x, y) => {
                                let (n, d) = (self.int_reg(x), self.int_reg(y));
                                Val::V(self.udivmod(n, d, !div))
                            }
                        });
                    }
                    self.set_values(w[2], out);
                }
                // Signed division and remainder (the remainder's sign
                // that of the dividend - OpSRem - or the divisor's -
                // OpSMod): folded, or by a constant, Hacker's Delight's
                // magic multiply; by a value, NIR's emit_idiv.
                op::S_DIV | op::S_REM | op::S_MOD => {
                    let (a, b) = (self.get(w[3])?, self.get(w[4])?);
                    let div = inst.opcode == op::S_DIV;
                    let smod = inst.opcode == op::S_MOD;
                    let mut out = Vec::new();
                    for (i, x) in a.into_iter().enumerate() {
                        let y = if b.len() == 1 { b[0] } else { b[i] };
                        out.push(match (x, y) {
                            (Val::Imm(p), Val::Imm(q)) if !smod => {
                                let (p, q) = (p as i32, q as i32);
                                Val::Imm(match (div, q) {
                                    (_, 0) => if div { u32::MAX } else { p as u32 },
                                    (true, q) => p.wrapping_div(q) as u32,
                                    (false, q) => p.wrapping_rem(q) as u32,
                                })
                            }
                            (Val::Imm(p), Val::Imm(q)) if smod => {
                                let (p, q) = (p as i32, q as i32);
                                Val::Imm(if q == 0 { p as u32 } else {
                                    let r = p.wrapping_rem(q);
                                    if r != 0 && (r < 0) != (q < 0) { r.wrapping_add(q) as u32 } else { r as u32 }
                                })
                            }
                            (x, Val::Imm(q)) if q != 0 && q as i32 != i32::MIN && !smod => {
                                let r = self.int_reg(x);
                                let quot = self.sdiv_const(r, q as i32);
                                if div { quot } else { self.remainder(r, quot, q) }
                            }
                            (x, y) => {
                                let (n, d) = (self.int_reg(x), self.int_reg(y));
                                Val::V(self.idivmod(n, d, inst.opcode))
                            }
                        });
                    }
                    self.set_values(w[2], out);
                }
                op::SHIFT_RIGHT_LOGICAL | 195 | 196 => {
                    let (a, b) = (self.get(w[3])?, self.get(w[4])?);
                    let right = inst.opcode != 196;
                    let signed = inst.opcode == 195;
                    let mut out = Vec::new();
                    for (i, x) in a.into_iter().enumerate() {
                        let y = if b.len() == 1 { b[0] } else { b[i] };
                        out.push(match (x, y) {
                            (Val::Imm(p), Val::Imm(q)) => Val::Imm(match (right, signed) {
                                (false, _) => p.wrapping_shl(q),
                                (true, false) => p.wrapping_shr(q),
                                (true, true) => (p as i32).wrapping_shr(q) as u32,
                            }),
                            (x, Val::Imm(q)) => {
                                if q & 31 == 0 {
                                    x
                                } else {
                                    let r = self.int_reg(x);
                                    let d = self.value();
                                    self.ir.push(Ir::Shf { dst: d, x: r, by: (q & 31) as u8, right, signed });
                                    Val::V(d)
                                }
                            }
                            (x, y) => {
                                let (r, by) = (self.int_reg(x), self.int_reg(y));
                                let d = self.value();
                                self.ir.push(Ir::ShfR { dst: d, x: r, by, right, signed });
                                Val::V(d)
                            }
                        });
                    }
                    self.set_values(w[2], out);
                }
                // Float <-> integer, 32-bit: 109 FToU, 110 FToS, 111 SToF,
                // 112 UToF.
                109..=112 => {
                    let a = self.get(w[3])?;
                    let to_float = inst.opcode >= 111;
                    let signed = matches!(inst.opcode, 110 | 111);
                    let mut out = Vec::new();
                    for x in a {
                        out.push(match x {
                            Val::Imm(p) => Val::Imm(match (to_float, signed) {
                                (true, true) => (p as i32 as f32).to_bits(),
                                (true, false) => (p as f32).to_bits(),
                                (false, true) => f32::from_bits(p) as i32 as u32,
                                (false, false) => f32::from_bits(p) as u32,
                            }),
                            Val::N(_) if to_float => return Err("a negated integer".into()),
                            x => {
                                let r = match x {
                                    Val::V(r) => r,
                                    other => {
                                        // A negated float: make it plain first.
                                        let d = self.value();
                                        self.ir.push(Ir::FAdd { dst: d, a: other, b: Val::Imm(0x8000_0000), sat: false });
                                        d
                                    }
                                };
                                let d = self.value();
                                self.ir.push(Ir::Cvt { dst: d, src: r, to_float, signed, frnd: None });
                                Val::V(d)
                            }
                        });
                    }
                    self.set_values(w[2], out);
                }
                // Bitfield extract: shift the field to the top, then back
                // down (arithmetically for the signed form). A count of
                // zero gives zero either way, because the shifts clamp.
                202 | 203 => {
                    let (a, off, count) = (self.get(w[3])?, self.get(w[4])?, self.get(w[5])?);
                    let signed = inst.opcode == 202;
                    let (off, count) = (off[0], count[0]);
                    let mut out = Vec::new();
                    for x in a {
                        out.push(match (x, off, count) {
                            (_, _, Val::Imm(0)) => Val::Imm(0),
                            (Val::Imm(p), Val::Imm(o), Val::Imm(c)) => {
                                let up = p.wrapping_shl(32u32.saturating_sub(o + c));
                                Val::Imm(if signed {
                                    ((up as i32) >> (32 - c).min(31)) as u32
                                } else {
                                    up.checked_shr(32 - c).unwrap_or(0)
                                })
                            }
                            (x, Val::Imm(o), Val::Imm(c)) => {
                                let r = self.int_reg(x);
                                let (o, c) = (o & 31, c.min(32 - (o & 31)));
                                let up = if 32 - o - c == 0 {
                                    r
                                } else {
                                    let d = self.value();
                                    self.ir.push(Ir::Shf { dst: d, x: r, by: (32 - o - c) as u8, right: false, signed: false });
                                    d
                                };
                                if c == 32 {
                                    Val::V(up)
                                } else {
                                    let d = self.value();
                                    self.ir.push(Ir::Shf { dst: d, x: up, by: (32 - c) as u8, right: true, signed });
                                    Val::V(d)
                                }
                            }
                            (x, o, c) => {
                                // Down by the offset, then up and down by
                                // 32 - count.
                                let r = self.int_reg(x);
                                let o = self.int_reg(o);
                                let low = self.value();
                                self.ir.push(Ir::ShfR { dst: low, x: r, by: o, right: true, signed: false });
                                let k = self.value();
                                let c = self.int_reg(c);
                                self.ir.push(Ir::IMad { dst: k, a: Val::V(c), b: Val::Imm(u32::MAX), c: Val::Imm(32) });
                                let up = self.value();
                                self.ir.push(Ir::ShfR { dst: up, x: low, by: k, right: false, signed: false });
                                let d = self.value();
                                self.ir.push(Ir::ShfR { dst: d, x: up, by: k, right: true, signed });
                                Val::V(d)
                            }
                        });
                    }
                    self.set_values(w[2], out);
                }
                // Bitfield insert with a constant offset and count: the
                // base outside the mask, the shifted insert inside it.
                201 => {
                    let (base, ins) = (self.get(w[3])?, self.get(w[4])?);
                    let (off, count) = (self.get(w[5])?, self.get(w[6])?);
                    let (Val::Imm(o), Val::Imm(c)) = (off[0], count[0]) else {
                        // A varying offset or count, as NIR lowers it for
                        // NAK: the mask from BMSK.W(offset, count), the
                        // insert shifted up by the offset, the base kept
                        // outside the mask - and a count of 32 (offset 0,
                        // GLSL's only legal way to have it) is the insert
                        // itself, since BMSK.W takes the count mod 32.
                        let (o, c) = (self.int_reg(off[0]), self.int_reg(count[0]));
                        let mask = self.value();
                        self.ir.push(Ir::BMsk { dst: mask, pos: o, width: c });
                        let whole = self.value();
                        self.preds.insert(whole);
                        self.ir.push(Ir::SetP { dst: whole, a: Val::V(c), b: Val::Imm(32), cmp: Cmp::I(ICmp::Eq, false) });
                        let mut out = Vec::new();
                        for (x, y) in base.into_iter().zip(ins) {
                            let r = self.int_reg(x);
                            let y = self.int_reg(y);
                            let shifted = self.value();
                            self.ir.push(Ir::ShfR { dst: shifted, x: y, by: o, right: false, signed: false });
                            let merged = self.value();
                            // (a & ~c) | (b & c)
                            self.ir.push(Ir::Lop3 { dst: merged, a: r, b: Val::V(shifted), c: Val::V(mask), lut: 0xd8 });
                            let d = self.value();
                            self.ir.push(Ir::Sel { dst: d, cond: (whole, false), a: Val::V(y), b: Val::V(merged) });
                            out.push(Val::V(d));
                        }
                        self.set_values(w[2], out);
                        return Ok(());
                    };
                    let (o, c) = (o & 31, c.min(32 - (o & 31)));
                    let mask = if c == 32 { u32::MAX } else { ((1u32 << c) - 1) << o };
                    let mut out = Vec::new();
                    for (x, y) in base.into_iter().zip(ins) {
                        out.push(match (x, y) {
                            _ if c == 0 => x,
                            (Val::Imm(p), Val::Imm(q)) => Val::Imm((p & !mask) | ((q << o) & mask)),
                            (x, y) => {
                                let r = self.int_reg(x);
                                let y = self.int_reg(y);
                                let shifted = if o == 0 {
                                    y
                                } else {
                                    let d = self.value();
                                    self.ir.push(Ir::Shf { dst: d, x: y, by: o as u8, right: false, signed: false });
                                    d
                                };
                                let d = self.value();
                                // (a & ~c) | (b & c)
                                self.ir.push(Ir::Lop3 { dst: d, a: r, b: Val::V(shifted), c: Val::Imm(mask), lut: 0xd8 });
                                Val::V(d)
                            }
                        });
                    }
                    self.set_values(w[2], out);
                }
                // Derivatives: what NAK emits for ddx/ddy on SM50 and
                // later - the neighbour across the quad by SHFL.BFLY
                // (lane 1 for x, 2 for y; clamp 0x3, segment mask 0x1c),
                // then FSWZADD taking the right-minus-left (or bottom-
                // minus-top) difference in every lane of the quad. Coarse
                // and fine are the same here; the fine answer is always a
                // valid coarse one. fwidth is |ddx| + |ddy|.
                207..=215 => {
                    if self.stage != Stage::Fragment {
                        return Err("a derivative outside a fragment shader".into());
                    }
                    let v = self.get(w[3])?;
                    let (x, y) = match inst.opcode {
                        207 | 210 | 213 => (true, false),
                        208 | 211 | 214 => (false, true),
                        _ => (true, true),
                    };
                    let mut out = Vec::new();
                    for c in v {
                        let mut parts = Vec::new();
                        if x { parts.push(self.derivative(c, false)); }
                        if y { parts.push(self.derivative(c, true)); }
                        out.push(if parts.len() == 1 {
                            parts[0]
                        } else {
                            let ax = self.fabs(parts[0]);
                            let ay = self.fabs(parts[1]);
                            self.add(ax, ay)
                        });
                    }
                    self.set_values(w[2], out);
                }
                op::I_ADD | op::I_SUB => {
                    let (a, b) = (self.get(w[3])?, self.get(w[4])?);
                    let mut out = Vec::new();
                    for (x, y) in a.into_iter().zip(b) {
                        let y = match (y, inst.opcode == op::I_SUB) {
                            (Val::Imm(k), true) => Val::Imm(k.wrapping_neg()),
                            (y, false) => y,
                            // x - y as y * -1 + x: one IMAD, its
                            // immediate the -1, so x in a register.
                            (y, true) => {
                                let yr = self.int_reg(y);
                                let xr = self.int_reg(x);
                                let d = self.value();
                                self.ir.push(Ir::IMad { dst: d, a: Val::V(yr), b: Val::Imm(u32::MAX), c: Val::V(xr) });
                                out.push(Val::V(d));
                                continue;
                            }
                        };
                        out.push(match (x, y) {
                            (Val::Imm(p), Val::Imm(q)) => Val::Imm(p.wrapping_add(q)),
                            (x, y) => {
                                let (r, o) = split(x, y).expect("one is a register");
                                let d = self.value();
                                self.ir.push(Ir::IMad { dst: d, a: r, b: Val::Imm(1), c: o });
                                Val::V(d)
                            }
                        });
                    }
                    self.set_values(w[2], out);
                }
                180..=191 | 170..=179 => {
                    let cmp = match inst.opcode {
                        180 => Cmp::F(FCmp::OrdEq), 181 => Cmp::F(FCmp::UnordEq),
                        182 => Cmp::F(FCmp::OrdNe), 183 => Cmp::F(FCmp::UnordNe),
                        184 => Cmp::F(FCmp::OrdLt), 185 => Cmp::F(FCmp::UnordLt),
                        186 => Cmp::F(FCmp::OrdGt), 187 => Cmp::F(FCmp::UnordGt),
                        188 => Cmp::F(FCmp::OrdLe), 189 => Cmp::F(FCmp::UnordLe),
                        190 => Cmp::F(FCmp::OrdGe), 191 => Cmp::F(FCmp::UnordGe),
                        170 => Cmp::I(ICmp::Eq, false), 171 => Cmp::I(ICmp::Ne, false),
                        172 => Cmp::I(ICmp::Gt, false), 173 => Cmp::I(ICmp::Gt, true),
                        174 => Cmp::I(ICmp::Ge, false), 175 => Cmp::I(ICmp::Ge, true),
                        176 => Cmp::I(ICmp::Lt, false), 177 => Cmp::I(ICmp::Lt, true),
                        178 => Cmp::I(ICmp::Le, false), _ => Cmp::I(ICmp::Le, true),
                    };
                    let (a, b) = (self.get(w[3])?, self.get(w[4])?);
                    if a.len() != b.len() {
                        return Err("a comparison of vectors of different sizes".into());
                    }
                    // One FSETP or ISETP a component.
                    let mut out = Vec::new();
                    for (a, b) in a.into_iter().zip(b) {
                        let (mut a, mut b, mut cmp) = (a, b, cmp);
                        // The first source must be a register (NAK's
                        // legalize swaps and flips the comparison).
                        if let Val::Imm(_) = a {
                            if let Val::Imm(_) = b {
                                return Err("a comparison of two constants".into());
                            }
                            core::mem::swap(&mut a, &mut b);
                            cmp = match cmp {
                                Cmp::F(c) => Cmp::F(c.flip()),
                                Cmp::FAbs(_) => return Err("an absolute-value comparison with its operands swapped".into()),
                                Cmp::I(c, s) => Cmp::I(c.flip(), s),
                            };
                        }
                        let p = self.value();
                        self.preds.insert(p);
                        self.ir.push(Ir::SetP { dst: p, a, b, cmp });
                        out.push(Cond::Pred(p, false));
                    }
                    self.set_conds(w[2], out);
                }
                op::SAMPLED_IMAGE => {
                    let (image, dim) = *self.parts.get(&w[3]).ok_or("an image that was not loaded")?;
                    let (sampler, _) = *self.parts.get(&w[4]).ok_or("a sampler that was not loaded")?;
                    let dim = match dim {
                        Some(ImageKind::Sampled(dim)) => dim,
                        Some(ImageKind::Multisampled(dim)) => {
                            self.ms_textures.insert(w[2]);
                            dim
                        }
                        _ => return Err("a sampled image made from something not a sampled image".into()),
                    };
                    self.textures.insert(w[2], (TexSrc::Pair(image, sampler), dim));
                }
                // Integers live in 32-bit registers, a 16-bit one
                // zero-extended: widening without sign changes nothing;
                // sign-extending and narrowing are two shifts.
                op::U_CONVERT | op::S_CONVERT | op::BITCAST => {
                    let v = self.get(w[3])?;
                    let width = |l: &Self, t: Id| -> Option<u32> {
                        let t = match l.m.types.get(&t)? {
                            Type::Vector { component, .. } => *component,
                            _ => t,
                        };
                        match l.m.types.get(&t)? {
                            Type::Int { width, .. } | Type::Float { width } => Some(*width),
                            _ => None,
                        }
                    };
                    let from = width(self, self.type_of(w[3])?).ok_or("a conversion from an unknown type")?;
                    let to = width(self, w[1]).ok_or("a conversion to an unknown type")?;
                    // Same width: the same bits - a float negated by a
                    // modifier made real, since what reads it may be an
                    // integer op, where the modifier means something else.
                    let out = if from == to {
                        v.into_iter().map(|x| self.plain(x)).collect()
                    } else if inst.opcode == op::BITCAST || from > 32 || to > 32 {
                        return Err(format!("a conversion from {from} to {to} bits is not compiled yet"));
                    } else if to > from && inst.opcode == op::U_CONVERT {
                        v
                    } else {
                        // Sign-extend (SConvert widening) or zero-extend
                        // the low `to` bits (narrowing).
                        let keep = if to > from { from } else { to };
                        let signed = to > from;
                        let mut out = Vec::new();
                        for x in v {
                            let Val::V(x) = x else { return Err("a conversion of a constant".into()) };
                            let up = self.value();
                            self.ir.push(Ir::Shf { dst: up, x, by: (32 - keep) as u8, right: false, signed: false });
                            let down = self.value();
                            self.ir.push(Ir::Shf { dst: down, x: up, by: (32 - keep) as u8, right: true, signed });
                            out.push(Val::V(down));
                        }
                        out
                    };
                    self.set_values(w[2], out);
                }
                op::F_NEGATE => {
                    let v = self.get(w[3])?;
                    self.set_values(w[2], v.into_iter().map(neg).collect());
                }
                // OpSNegate: 0 - x, as x * -1 + 0 (one IMAD; NAK's ineg
                // is an IADD3 of the negated source - the same bits).
                op::S_NEGATE => {
                    let v = self.get(w[3])?;
                    let mut out = Vec::new();
                    for x in v {
                        out.push(match x {
                            Val::Imm(k) => Val::Imm(k.wrapping_neg()),
                            x => {
                                let r = self.int_reg(x);
                                let d = self.value();
                                self.ir.push(Ir::IMad { dst: d, a: Val::V(r), b: Val::Imm(u32::MAX), c: Val::Imm(0) });
                                Val::V(d)
                            }
                        });
                    }
                    self.set_values(w[2], out);
                }
                // OpIsNan: x != x, unordered - FSETP.NEU x, x (NIR's fneu,
                // which vtn makes of it); OpIsInf: |x| == +inf, ordered -
                // FSETP.EQ with the absolute-value modifier (vtn's feq of
                // fabs). A component by component, a constant known here.
                156 | 157 => {
                    let v = self.get(w[3])?;
                    let mut out = Vec::new();
                    for x in v {
                        out.push(match x {
                            Val::Imm(b) => {
                                let f = f32::from_bits(b);
                                Cond::Known(if inst.opcode == 156 { f.is_nan() } else { f.is_infinite() })
                            }
                            x => {
                                let p = self.value();
                                self.preds.insert(p);
                                if inst.opcode == 156 {
                                    self.ir.push(Ir::SetP { dst: p, a: x, b: x, cmp: Cmp::F(FCmp::UnordNe) });
                                } else {
                                    // |-x| is |x|: the register itself.
                                    let r = match x { Val::N(r) => Val::V(r), x => x };
                                    self.ir.push(Ir::SetP { dst: p, a: r, b: Val::Imm(0x7f80_0000), cmp: Cmp::FAbs(FCmp::OrdEq) });
                                }
                                Cond::Pred(p, false)
                            }
                        });
                    }
                    self.set_conds(w[2], out);
                }
                // interpolateAtCentroid, AtSample and AtOffset take the
                // input itself, not its value (`interpolate_at`).
                op::EXT_INST if matches!(w[4], 76 | 77 | 78) => self.interpolate_at(w)?,
                op::EXT_INST => {
                    let mut args = Vec::new();
                    for id in &w[5..] {
                        args.push(self.get(*id)?);
                    }
                    let r = self.ext_inst(w[4], &args)?;
                    self.set_values(w[2], r);
                }
                // a / b as a * (1 / b): MUFU.RCP then a multiply, which
                // is what NAK emits for a float divide without the
                // exact-rounding requirement SPIR-V does not make.
                136 => {
                    let (a, b) = (self.get(w[3])?, self.get(w[4])?);
                    let mut inv = Vec::new();
                    for y in b {
                        inv.push(match y {
                            Val::Imm(q) => Val::Imm((1.0f32 / f32::from_bits(q)).to_bits()),
                            y => {
                                let d = self.value();
                                self.ir.push(Ir::MuFu { dst: d, op: MuFu::Rcp, src: y });
                                Val::V(d)
                            }
                        });
                    }
                    let r = self.binary(&a, &inv, false, false)?;
                    self.set_values(w[2], r);
                }
                op::F_MUL => {
                    let (a, b) = (self.get(w[3])?, self.get(w[4])?);
                    let r = self.binary(&a, &b, false, false)?;
                    self.set_values(w[2], r);
                }
                op::F_ADD => {
                    let (a, b) = (self.get(w[3])?, self.get(w[4])?);
                    let r = self.binary(&a, &b, true, false)?;
                    self.set_values(w[2], r);
                }
                op::F_SUB => {
                    let (a, b) = (self.get(w[3])?, self.get(w[4])?);
                    let r = self.binary(&a, &b, true, true)?;
                    self.set_values(w[2], r);
                }
                op::VECTOR_TIMES_SCALAR | op::MATRIX_TIMES_SCALAR => {
                    let (a, s) = (self.get(w[3])?, self.get(w[4])?);
                    let b = vec![s[0]; a.len()];
                    let r = self.binary(&a, &b, false, false)?;
                    self.set_values(w[2], r);
                }
                op::MATRIX_TIMES_VECTOR => {
                    // r[j] = sum over columns i of M[i][j] * v[i].
                    let (m, v) = (self.get(w[3])?, self.get(w[4])?);
                    let rows = self.size(w[1])?;
                    let r = (0..rows).map(|j| {
                        let terms: Vec<(Val, Val)> = (0..v.len()).map(|i| (m[i * rows + j], v[i])).collect();
                        self.sum_of_products(&terms)
                    }).collect::<Result<Vec<_>, _>>()?;
                    self.set_values(w[2], r);
                }
                op::VECTOR_TIMES_MATRIX => {
                    // r[c] = sum over rows j of v[j] * M[c][j].
                    let (v, m) = (self.get(w[3])?, self.get(w[4])?);
                    let rows = v.len();
                    let cols = self.size(w[1])?;
                    let r = (0..cols).map(|c| {
                        let terms: Vec<(Val, Val)> = (0..rows).map(|j| (v[j], m[c * rows + j])).collect();
                        self.sum_of_products(&terms)
                    }).collect::<Result<Vec<_>, _>>()?;
                    self.set_values(w[2], r);
                }
                op::MATRIX_TIMES_MATRIX => {
                    // Each column of the result: A times B's column.
                    let (a, b) = (self.get(w[3])?, self.get(w[4])?);
                    let Some(Type::Matrix { column, count }) = self.m.types.get(&w[1]).cloned() else {
                        return Err("a matrix product that is not a matrix".into());
                    };
                    let rows = self.size(column)?;
                    let inner = a.len() / rows;
                    let mut r = Vec::new();
                    for c in 0..count as usize {
                        for j in 0..rows {
                            let terms: Vec<(Val, Val)> =
                                (0..inner).map(|k| (a[k * rows + j], b[c * inner + k])).collect();
                            r.push(self.sum_of_products(&terms)?);
                        }
                    }
                    self.set_values(w[2], r);
                }
                op::DOT => {
                    let (a, b) = (self.get(w[3])?, self.get(w[4])?);
                    let terms: Vec<(Val, Val)> = a.iter().copied().zip(b.iter().copied()).collect();
                    let r = self.sum_of_products(&terms)?;
                    self.set_values(w[2], vec![r]);
                }
                // Each component's bits in the other order: BREV.
                204 => {
                    let a = self.get(w[3])?;
                    let mut out = Vec::new();
                    for x in a {
                        out.push(match x {
                            Val::Imm(k) => Val::Imm(k.reverse_bits()),
                            x => {
                                let src = self.int_reg(x);
                                let d = self.value();
                                self.ir.push(Ir::BRev { dst: d, src });
                                Val::V(d)
                            }
                        });
                    }
                    self.set_values(w[2], out);
                }
                // The set bits of each component: POPC.
                205 => {
                    let a = self.get(w[3])?;
                    let mut out = Vec::new();
                    for x in a {
                        out.push(match x {
                            Val::Imm(k) => Val::Imm(k.count_ones()),
                            x => {
                                let src = self.int_reg(x);
                                let d = self.value();
                                self.ir.push(Ir::PopC { dst: d, src });
                                Val::V(d)
                            }
                        });
                    }
                    self.set_values(w[2], out);
                }
                // IAddCarry and ISubBorrow, 32-bit scalars: the result
                // and whether it carried (borrowed), 1 or 0 - a struct
                // of two words.
                149 | 150 => {
                    let (a, b) = (self.get(w[3])?, self.get(w[4])?);
                    let (&[x], &[y]) = (a.as_slice(), b.as_slice()) else {
                        return Err("a carry or borrow of vectors is not compiled yet".into());
                    };
                    let add = inst.opcode == 149;
                    let xr = self.int_reg(x);
                    let yr = self.int_reg(y);
                    let r = self.value();
                    let (b_, c_) = if add { (Val::Imm(1), Val::V(yr)) } else { (Val::Imm(u32::MAX), Val::V(xr)) };
                    let a_ = if add { Val::V(xr) } else { Val::V(yr) };
                    self.ir.push(Ir::IMad { dst: r, a: a_, b: b_, c: c_ });
                    // Carried: the sum below an operand; borrowed: x < y.
                    let p = self.value();
                    self.preds.insert(p);
                    let (pa, pb) = if add { (Val::V(r), Val::V(xr)) } else { (Val::V(xr), Val::V(yr)) };
                    self.ir.push(Ir::SetP { dst: p, a: pa, b: pb, cmp: Cmp::I(ICmp::Lt, false) });
                    let flag = self.select(p, false, Val::Imm(1), Val::Imm(0));
                    self.set_values(w[2], vec![Val::V(r), flag]);
                }
                // Array lengths, barriers, atomics: compile/memory.rs.
                68 | 224 | 225 | 227..=242 | 6035 => self.memory_inst(inst)?,
                other => return Err(format!("opcode {other} is not compiled yet")),
            }
        }
        Ok(())
    }

    /// The entry point: one block straight through when nothing it runs
    /// has control flow; otherwise as structured control flow
    /// (CONTROL_FLOW.md), with callees that have control flow of their
    /// own inlined block by block.
    fn run(&mut self) -> Result<(), String> {
        let body = self.m.body.clone();
        self.has_cf = self.any_control_flow(&body, 0)?;
        if self.stage == Stage::Geometry {
            self.geometry_prologue();
        }
        if !self.has_cf {
            for i in body.iter().filter(|x| x.opcode != op::LABEL) {
                self.inst(i)?;
            }
            return Ok(());
        }
        let after = self.label();
        // The entry point's early returns meet only at its outputs and
        // EXIT: nothing after them needs the threads together.
        if self.function(&body, None, after, false)?.0 {
            self.ir.push(Ir::Label(after));
        }
        Ok(())
    }

    /// Whether a function, or anything it calls, has more than one block.
    fn any_control_flow(&self, body: &[Inst], depth: u32) -> Result<bool, String> {
        if depth > 64 {
            return Err("calls nested too deep (recursion?)".into());
        }
        if body.iter().filter(|x| x.opcode == op::LABEL).count() > 1 {
            return Ok(true);
        }
        for x in body.iter().filter(|x| x.opcode == op::FUNCTION_CALL) {
            let callee = self.m.functions.get(&x.words[3]).ok_or("a call to no function")?;
            if self.any_control_flow(callee, depth + 1)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// A function's blocks as structured control flow. `callee`: an
    /// inlined call, whose blocks take labels of their own (the same
    /// function can be inlined twice) and whose returns copy `ret`, the
    /// call's value, and go on to `after`. The entry point's blocks keep
    /// their SPIR-V labels and a return before its end goes to `after`
    /// too. Returned: whether anything branched to `after` (then the
    /// caller puts it down once the function's code is done), and
    /// whether any branch was on a predicate - with both, threads can
    /// arrive at `after` from different returns at different times.
    fn function(&mut self, body: &[Inst], ret: Option<&[V]>, after: u32, callee: bool) -> Result<(bool, bool), String> {
        let mut blocks: Vec<(Id, Vec<Inst>)> = Vec::new();
        for inst in body {
            if inst.opcode == op::LABEL {
                blocks.push((inst.words[1], Vec::new()));
            } else if let Some(b) = blocks.last_mut() {
                b.1.push(inst.clone());
            } else if inst.opcode != op::FUNCTION_PARAMETER {
                return Err("an instruction before the first label".into());
            }
        }
        let n = blocks.len();
        if n == 0 || blocks.iter().any(|b| b.1.is_empty()) {
            return Err("a function with an empty block".into());
        }
        // The barriers the constructs around this function hold: its own
        // are numbered after them.
        let base = self.depth;
        // (Maps are built by insertion throughout: collecting into one
        // sorts, which needs __chkstk the driver DLL does not link.)
        let mut pos: BTreeMap<Id, usize> = BTreeMap::new();
        let mut lab: BTreeMap<Id, u32> = BTreeMap::new();
        for (i, (l, _)) in blocks.iter().enumerate() {
            pos.insert(*l, i);
            let mine = if callee { self.label() } else { *l };
            lab.insert(*l, mine);
        }
        let term = |i: usize| -> &Inst { blocks[i].1.last().expect("an empty block") };
        let succ = |i: usize| -> Vec<Id> {
            let w = &term(i).words;
            match term(i).opcode {
                op::BRANCH => vec![w[1]],
                op::BRANCH_CONDITIONAL => vec![w[2], w[3]],
                // The default, then (literal, label) pairs - one-word
                // literals, a 32-bit selector (checked where it is
                // lowered).
                op::SWITCH => {
                    let mut v = vec![w[2]];
                    v.extend(w[3..].chunks(2).filter(|c| c.len() == 2).map(|c| c[1]));
                    v
                }
                _ => vec![],
            }
        };
        let merge_of = |i: usize, opc: u16| -> Option<Id> {
            blocks[i].1.iter().find(|x| x.opcode == opc).map(|x| x.words[1])
        };
        for i in 0..n {
            match term(i).opcode {
                op::BRANCH | op::BRANCH_CONDITIONAL | op::SWITCH | op::RETURN | op::RETURN_VALUE | op::UNREACHABLE => {}
                other => return Err(format!("a block ending in opcode {other} is not compiled yet")),
            }
            for s in succ(i) {
                if !pos.contains_key(&s) {
                    return Err("a branch to no block".into());
                }
            }
        }
        // Edges into each block.
        let mut into: BTreeMap<Id, usize> = BTreeMap::new();
        for i in 0..n {
            for s in succ(i) {
                *into.entry(s).or_insert(0) += 1;
            }
        }
        // Ids made in one block and named in another: a boolean among
        // them is carried across as a register (`carry_bool`). Every word
        // of the other blocks is looked at, operands or not - a literal
        // that happens to equal an id costs a SEL nothing reads, which
        // goes with the dead code.
        let mut made_in: BTreeMap<Id, usize> = BTreeMap::new();
        for (i, (_, insts)) in blocks.iter().enumerate() {
            for x in insts {
                if let Some(id) = result_id(x) {
                    made_in.insert(id, i);
                }
            }
        }
        let mut escaping: BTreeSet<Id> = BTreeSet::new();
        for (j, (_, insts)) in blocks.iter().enumerate() {
            for x in insts {
                for w in x.words.iter().skip(1) {
                    if made_in.get(w).is_some_and(|i| *i != j) {
                        escaping.insert(*w);
                    }
                }
            }
        }
        // Every phi's value made before anything is lowered: a block can
        // write a phi of a block lowered after it. A boolean phi is a
        // register holding 1 or 0.
        for (_, insts) in &blocks {
            for x in insts.iter().filter(|x| x.opcode == op::PHI) {
                match self.m.types.get(&x.words[1]) {
                    Some(Type::Bool) => {
                        let v = self.value();
                        self.bool_phis.insert(x.words[2], v);
                        continue;
                    }
                    Some(Type::Vector { component, .. }) if matches!(self.m.types.get(component), Some(Type::Bool)) => {
                        return Err("a phi of a vector of booleans is not compiled yet".into());
                    }
                    _ => {}
                }
                let k = self.size(x.words[1])?;
                let vals: Vec<Val> = (0..k).map(|_| Val::V(self.value())).collect();
                self.set_values(x.words[2], vals);
                self.types.insert(x.words[2], x.words[1]);
            }
        }
        // Loop headers get a label of their own before the barrier is
        // armed: entries from outside jump there, the back edge to the
        // header itself.
        let mut entry: BTreeMap<Id, u32> = BTreeMap::new();
        for i in 0..n {
            if let Some(m) = merge_of(i, op::LOOP_MERGE) {
                if pos[&m] <= i {
                    return Err("a loop merge before its header".into());
                }
                let l = self.label();
                entry.insert(blocks[i].0, l);
            }
        }
        let target = |from: usize, to: Id| -> u32 {
            match entry.get(&to) {
                Some(l) if pos[&to] > from => *l,
                _ => lab[&to],
            }
        };
        // A conditional discard - a selection whose taken side only
        // demotes - becomes a predicated KILL (NAK's demote_if).
        let mut skip: BTreeSet<usize> = BTreeSet::new();
        let mut kill_at: BTreeMap<usize, (Id, bool)> = BTreeMap::new();
        for i in 0..n {
            let Some(m) = merge_of(i, op::SELECTION_MERGE) else { continue };
            if term(i).opcode != op::BRANCH_CONDITIONAL {
                continue;
            }
            let w = &term(i).words;
            for (side, other, negate) in [(w[2], w[3], false), (w[3], w[2], true)] {
                let k = pos[&side];
                let only_demote = blocks[k].1.len() == 2 && blocks[k].1[0].opcode == op::DEMOTE
                    && blocks[k].1[1].opcode == op::BRANCH && blocks[k].1[1].words[1] == m;
                let merge_has_phis = blocks[pos[&m]].1.iter().any(|x| x.opcode == op::PHI);
                if other == m && only_demote && into.get(&side) == Some(&1) && !merge_has_phis {
                    skip.insert(k);
                    kill_at.insert(i, (w[1], negate));
                }
            }
        }
        // A block is lowered when control can reach it. A branch on a
        // boolean the compiler knows (a specialization constant, say)
        // reaches only the side it takes, and what only the other side
        // reaches is not compiled. Blocks are in structured order, every
        // edge into a block from before it but a loop's back edge, so by
        // the time a block's turn comes every edge that could reach it
        // has been decided - and so is which block is lowered next.
        let mut reachable = vec![false; n];
        reachable[0] = true;
        let next_label = |i: usize, skip: &BTreeSet<usize>, reachable: &[bool]| -> Option<u32> {
            let j = (i + 1..n).find(|j| !skip.contains(j) && reachable[*j])?;
            Some(entry.get(&blocks[j].0).copied().unwrap_or(lab[&blocks[j].0]))
        };
        // Whether a construct's blocks only ever leave by its merge. A
        // return leaves it too: a thread that returns never reaches the
        // merge to wait at a barrier there.
        let contained = |h: usize, m: Id| -> bool {
            let end = pos[&m];
            (h..end).all(|j| {
                !matches!(term(j).opcode, op::RETURN | op::RETURN_VALUE)
                    && succ(j).iter().all(|s| *s == m || (pos[s] > h && pos[s] < end) || (pos[s] == h && j > h))
            })
        };

        let mut used_after = false;
        let mut diverged = false;
        let mut stack: Vec<(Id, u8, u32)> = Vec::new();
        for i in 0..n {
            if skip.contains(&i) {
                continue;
            }
            let label = blocks[i].0;
            if !reachable[i] {
                if stack.iter().any(|x| x.0 == label) {
                    return Err("a construct whose merge cannot be reached is not compiled yet".into());
                }
                continue;
            }
            self.blocks_lowered += 1;
            self.block = self.blocks_lowered;
            if let Some(m) = merge_of(i, op::LOOP_MERGE) {
                // Every loop gets a barrier. A thread that returns from
                // inside one never reaches its BSYNC, so it leaves the
                // barrier first (BREAK, at the return below).
                let bar = base as usize + stack.len();
                if bar >= 16 {
                    return Err("control flow nested deeper than sixteen".into());
                }
                let bar = bar as u8;
                let after_loop = self.label();
                self.ir.push(Ir::Label(entry[&label]));
                self.ir.push(Ir::BClear { bar });
                self.ir.push(Ir::BSsy { bar, to: after_loop });
                stack.push((m, bar, after_loop));
            }
            self.ir.push(Ir::Label(lab[&label]));
            if stack.last().map(|x| x.0) == Some(label) {
                let (_, bar, after_sync) = stack.pop().unwrap();
                self.ir.push(Ir::BSync { bar });
                self.ir.push(Ir::Label(after_sync));
                self.ir.push(Ir::Nop);
            }
            // A callee inlined in this block numbers its barriers after
            // the ones held here.
            self.depth = base + stack.len() as u8;
            let insts = blocks[i].1.clone();
            // Boolean phis back into predicates, this block's own.
            for x in insts.iter().filter(|x| x.opcode == op::PHI) {
                if let Some(r) = self.bool_phis.get(&x.words[2]).copied() {
                    let p = self.value();
                    self.preds.insert(p);
                    self.ir.push(Ir::SetP { dst: p, a: Val::V(r), b: Val::Imm(0), cmp: Cmp::I(ICmp::Ne, false) });
                    self.set_bool(x.words[2], (p, false, self.block));
                }
            }
            for x in &insts[..insts.len() - 1] {
                if !matches!(x.opcode, op::PHI | op::LOOP_MERGE | op::SELECTION_MERGE) {
                    self.inst(x)?;
                    if let Some(id) = result_id(x).filter(|id| escaping.contains(id)) {
                        self.carry_bool(id);
                    }
                }
            }
            let t = insts.last().unwrap();
            // Where this block goes: one block, decided (a branch, or a
            // branch on a boolean the compiler knows, which is lowered as
            // exactly a branch to the side it takes), or two on a
            // predicate.
            let mut to = None;
            let mut on = None;
            let mut on_value: Option<V> = None;
            match t.opcode {
                op::RETURN | op::RETURN_VALUE | op::UNREACHABLE => {}
                op::BRANCH => to = Some(t.words[1]),
                // A switch on a value the compiler knows (DXVK's colour
                // spaces are specialization constants): a branch to the
                // case it picks.
                op::SWITCH => {
                    let w = &t.words;
                    let width = self.type_of(w[1]).ok().and_then(|ty| match self.m.types.get(&ty) {
                        Some(Type::Int { width, .. }) => Some(*width),
                        _ => None,
                    });
                    if width != Some(32) {
                        return Err("a switch on a selector that is not a 32-bit integer is not compiled yet".into());
                    }
                    match self.get(w[1])?.as_slice() {
                        [Val::Imm(k)] => {
                            let case = w[3..].chunks(2).find(|c| c.len() == 2 && c[0] == *k).map(|c| c[1]);
                            to = Some(case.unwrap_or(w[2]));
                        }
                        // On a value known only at run time: every target
                        // reachable, lowered below.
                        [v] => {
                            let v = *v;
                            on_value = Some(self.int_reg(v));
                            for s in succ(i) {
                                reachable[pos[&s]] = true;
                            }
                        }
                        _ => return Err("a switch on a selector of more than one word".into()),
                    }
                }
                _ => {
                    let (tt, ff) = (t.words[2], t.words[3]);
                    match self.cond(t.words[1])? {
                        Cond::Known(k) => {
                            if let Some((_, negate)) = kill_at.get(&i) {
                                // A conditional demote decided: demote
                                // if the demoting side is the one taken,
                                // and on to the merge either way.
                                if k != *negate {
                                    self.kills = true;
                                    self.ir.push(Ir::Kill { cond: None });
                                }
                                to = Some(if *negate { tt } else { ff });
                            } else {
                                to = Some(if k { tt } else { ff });
                            }
                        }
                        Cond::Pred(p, n) => {
                            on = Some((p, n));
                            for s in [tt, ff] {
                                reachable[pos[&s]] = true;
                            }
                        }
                    }
                }
            }
            if let Some(to) = to {
                reachable[pos[&to]] = true;
            }
            let next = next_label(i, &skip, &reachable);
            if matches!(t.opcode, op::RETURN | op::RETURN_VALUE) {
                // A return from inside loops: the thread leaves each
                // loop's barrier, innermost first, so the threads still
                // looping do not wait at the loop's BSYNC for one that
                // will never come (NAK's OpBreak; NIR gets the same from
                // nir_lower_returns, a flag and a break). Only loops are
                // open here: a selection gets a barrier only when no
                // path in it returns (`contained`).
                for &(_, bar, _) in stack.iter().rev() {
                    self.ir.push(Ir::Break { bar });
                }
                // The call's value copied out, then on to what follows
                // the call - by falling into it when this is the last
                // block lowered.
                if t.opcode == op::RETURN_VALUE {
                    let dst = ret.ok_or("a value returned where none is wanted")?;
                    let src = self.get(t.words[1])?;
                    if src.len() != dst.len() {
                        return Err("a returned value of the wrong size".into());
                    }
                    let mut moves = Vec::new();
                    for (d, s) in dst.iter().zip(src) {
                        let s = self.plain(s);
                        moves.push((*d, s));
                    }
                    self.ir.push(Ir::Copy { moves });
                }
                if next.is_some() {
                    self.ir.push(Ir::Bra { to: after, cond: None });
                    used_after = true;
                }
            }
            if let Some(to) = to {
                self.copies(label, to, &blocks[pos[&to]].1)?;
                let l = target(i, to);
                if next != Some(l) {
                    self.ir.push(Ir::Bra { to: l, cond: None });
                }
            }
            // A switch on a run-time value: lowered to a compare and a
            // conditional branch per case, then the default - NIR turns a
            // switch into an if-ladder for NAK; one ladder is the same
            // control flow. The threads go their several ways and meet at
            // the merge, which gets a barrier by the same rule as an if's
            // (NAK's block_is_merge). An edge into a target with phis
            // takes its copies on a path of its own.
            if let Some(sel) = on_value {
                diverged = true;
                let w = t.words.clone();
                if let Some(m) = merge_of(i, op::SELECTION_MERGE) {
                    if into.get(&m).copied().unwrap_or(0) > 1 && contained(i, m) {
                        let bar = base as usize + stack.len();
                        if bar >= 16 {
                            return Err("control flow nested deeper than sixteen".into());
                        }
                        let bar = bar as u8;
                        let after_sync = self.label();
                        self.ir.push(Ir::BClear { bar });
                        self.ir.push(Ir::BSsy { bar, to: after_sync });
                        stack.push((m, bar, after_sync));
                    }
                }
                // Each distinct target once: its label, or a path of its own
                // that makes its edge's copies first.
                let mut targets: Vec<(Id, u32, Vec<(V, Val)>)> = Vec::new();
                for tgt in core::iter::once(w[2]).chain(w[3..].chunks(2).filter(|c| c.len() == 2).map(|c| c[1])) {
                    if targets.iter().any(|t| t.0 == tgt) {
                        continue;
                    }
                    let moves = self.edge(label, tgt, &blocks[pos[&tgt]].1)?;
                    let l = if moves.is_empty() { target(i, tgt) } else { self.label() };
                    targets.push((tgt, l, moves));
                }
                let label_of = |t: Id| targets.iter().find(|x| x.0 == t).map(|x| x.1).expect("a switch target");
                for c in w[3..].chunks(2).filter(|c| c.len() == 2) {
                    let p = self.value();
                    self.preds.insert(p);
                    self.ir.push(Ir::SetP { dst: p, a: Val::V(sel), b: Val::Imm(c[0]), cmp: Cmp::I(ICmp::Eq, false) });
                    self.ir.push(Ir::Bra { to: label_of(c[1]), cond: Some((p, false)) });
                }
                // The default, then the copying paths.
                let splits = targets.iter().any(|t| !t.2.is_empty());
                let d = label_of(w[2]);
                if splits || next != Some(d) {
                    self.ir.push(Ir::Bra { to: d, cond: None });
                }
                for (tgt, l, moves) in targets {
                    if moves.is_empty() {
                        continue;
                    }
                    self.ir.push(Ir::Label(l));
                    self.ir.push(Ir::Copy { moves });
                    self.ir.push(Ir::Bra { to: target(i, tgt), cond: None });
                }
            }
            if let Some((p, pn)) = on {
                let (tt, ff) = (t.words[2], t.words[3]);
                if let Some((_, negate)) = kill_at.get(&i) {
                    // @p KILL (or @!p), then on to the merge.
                    self.kills = true;
                    self.ir.push(Ir::Kill { cond: Some((p, *negate != pn)) });
                    let m = if *negate { tt } else { ff };
                    self.copies(label, m, &blocks[pos[&m]].1)?;
                    let l = target(i, m);
                    if next != Some(l) {
                        self.ir.push(Ir::Bra { to: l, cond: None });
                    }
                    continue;
                }
                diverged = true;
                if let Some(m) = merge_of(i, op::SELECTION_MERGE) {
                    // A barrier only where threads meet again from
                    // several paths, none leaving the construct
                    // another way (NAK's block_is_merge rule).
                    if into.get(&m).copied().unwrap_or(0) > 1 && contained(i, m) {
                        let bar = base as usize + stack.len();
                        if bar >= 16 {
                            return Err("control flow nested deeper than sixteen".into());
                        }
                        let bar = bar as u8;
                        let after_sync = self.label();
                        self.ir.push(Ir::BClear { bar });
                        self.ir.push(Ir::BSsy { bar, to: after_sync });
                        stack.push((m, bar, after_sync));
                    }
                }
                let (lt, lf) = (target(i, tt), target(i, ff));
                let ct = self.edge(label, tt, &blocks[pos[&tt]].1)?;
                let cf = self.edge(label, ff, &blocks[pos[&ff]].1)?;
                // Taken on true: @p (@!p if the boolean is p's
                // negation); on false the other way.
                let (yes, no) = (Some((p, pn)), Some((p, !pn)));
                if ct.is_empty() && cf.is_empty() {
                    if next == Some(lt) {
                        self.ir.push(Ir::Bra { to: lf, cond: no });
                    } else if next == Some(lf) {
                        self.ir.push(Ir::Bra { to: lt, cond: yes });
                    } else {
                        self.ir.push(Ir::Bra { to: lt, cond: yes });
                        self.ir.push(Ir::Bra { to: lf, cond: None });
                    }
                } else {
                    // Each edge's phi copies on its own path.
                    let split = self.label();
                    self.ir.push(Ir::Bra { to: split, cond: yes });
                    if !cf.is_empty() {
                        self.ir.push(Ir::Copy { moves: cf });
                    }
                    self.ir.push(Ir::Bra { to: lf, cond: None });
                    self.ir.push(Ir::Label(split));
                    if !ct.is_empty() {
                        self.ir.push(Ir::Copy { moves: ct });
                    }
                    if next != Some(lt) {
                        self.ir.push(Ir::Bra { to: lt, cond: None });
                    }
                }
            }
        }
        if !stack.is_empty() {
            return Err("a construct whose merge was never reached".into());
        }
        self.depth = base;
        Ok((used_after, diverged))
    }

    fn label(&mut self) -> u32 {
        self.next_label += 1;
        self.next_label
    }

    /// The predicate holding a SPIR-V boolean, and whether the boolean
    /// is its negation: the predicate that made it, in its own block;
    /// elsewhere, one made here from the register that carries it across
    /// blocks (`bool_regs`, or a boolean phi's), kept for the rest of
    /// this block.
    fn pred(&mut self, id: Id) -> Result<(V, bool), String> {
        let (p, n, b) = *self.bools.get(&id).ok_or("a condition that is not a comparison")?;
        if b == self.block {
            return Ok((p, n));
        }
        let r = match self.bool_regs.get(&id).map(|v| v.as_slice()) {
            Some([Val::V(r)]) => *r,
            _ => match self.bool_phis.get(&id) {
                Some(r) => *r,
                None => return Err("a boolean used outside the block that made it, not carried".into()),
            },
        };
        let q = self.reload_pred(r);
        self.set_bool(id, (q, false, self.block));
        Ok((q, false))
    }

    /// A predicate of this block from a register holding 1 or 0.
    fn reload_pred(&mut self, r: V) -> V {
        let q = self.value();
        self.preds.insert(q);
        self.ir.push(Ir::SetP { dst: q, a: Val::V(r), b: Val::Imm(0), cmp: Cmp::I(ICmp::Ne, false) });
        q
    }

    /// A boolean (or vector of them) carried into later blocks: each
    /// component SEL'd to 1 or 0 here, in the block that made it, where
    /// its predicate is good.
    fn carry_bool(&mut self, id: Id) {
        let conds = if let Some((p, n, b)) = self.bools.get(&id).copied() {
            if b != self.block {
                return;
            }
            vec![Cond::Pred(p, n)]
        } else if let Some((c, b)) = self.bvecs.get(&id).cloned() {
            if b != self.block {
                return;
            }
            c
        } else {
            return;
        };
        let mut regs = Vec::new();
        for c in conds {
            regs.push(match c {
                Cond::Known(k) => Val::Imm(k as u32),
                Cond::Pred(p, n) => self.select(p, n, Val::Imm(1), Val::Imm(0)),
            });
        }
        self.bool_regs.insert(id, regs);
    }

    /// A SPIR-V boolean as a condition: a predicate, or a value the
    /// compiler knows. Anything else - a boolean loaded from a variable,
    /// say - is refused.
    fn cond(&mut self, id: Id) -> Result<Cond, String> {
        if self.bools.contains_key(&id) {
            let (p, n) = self.pred(id)?;
            return Ok(Cond::Pred(p, n));
        }
        match self.get(id).ok().as_deref() {
            Some([Val::Imm(b)]) => Ok(Cond::Known(*b != 0)),
            _ => Err("a condition that is neither a comparison nor a constant".into()),
        }
    }

    /// What an id was lowered to lives in exactly one of `values`,
    /// `bools` and `bvecs`: setting it in one clears it from the others,
    /// or a lookup that tries them in turn could find an older meaning
    /// (a function inlined twice defines the same ids twice).
    fn set_values(&mut self, id: Id, v: Vec<Val>) {
        self.bools.remove(&id);
        self.bvecs.remove(&id);
        self.values.insert(id, v);
    }

    fn set_bool(&mut self, id: Id, b: (V, bool, usize)) {
        self.values.remove(&id);
        self.bvecs.remove(&id);
        self.bools.insert(id, b);
    }

    fn set_bvec(&mut self, id: Id, b: (Vec<Cond>, usize)) {
        self.values.remove(&id);
        self.bools.remove(&id);
        self.bvecs.insert(id, b);
    }

    /// Everything an id was lowered to, forgotten: before a function is
    /// inlined again, for every id it defines.
    fn forget(&mut self, id: Id) {
        self.values.remove(&id);
        self.bools.remove(&id);
        self.bvecs.remove(&id);
        self.types.remove(&id);
        self.places.remove(&id);
        self.textures.remove(&id);
        self.parts.remove(&id);
        self.bool_phis.remove(&id);
        self.bool_regs.remove(&id);
    }

    /// A SPIR-V boolean or vector of them, component by component - in
    /// another block than the one that made it, remade from its carried
    /// registers.
    fn conds(&mut self, id: Id) -> Result<Vec<Cond>, String> {
        if let Some((c, b)) = self.bvecs.get(&id).cloned() {
            if b == self.block {
                return Ok(c);
            }
            let regs = self.bool_regs.get(&id).cloned()
                .ok_or("a boolean vector used outside the block that made it, not carried")?;
            let mut out = Vec::new();
            for r in regs {
                out.push(match r {
                    Val::V(r) => Cond::Pred(self.reload_pred(r), false),
                    Val::Imm(k) => Cond::Known(k != 0),
                    Val::N(_) | Val::C { .. } => unreachable!(),
                });
            }
            self.set_bvec(id, (out.clone(), self.block));
            return Ok(out);
        }
        if self.bools.contains_key(&id) {
            return Ok(vec![self.cond(id)?]);
        }
        let v = self.get(id).map_err(|_| String::from("a condition that is neither a comparison nor a constant"))?;
        v.iter().map(|x| match x {
            Val::Imm(b) => Ok(Cond::Known(*b != 0)),
            _ => Err(String::from("a condition that is neither a comparison nor a constant")),
        }).collect()
    }

    /// Whether a value is a boolean or a vector of them, by its type.
    fn is_bool(&self, id: Id) -> bool {
        if self.bools.contains_key(&id) || self.bvecs.contains_key(&id) {
            return true;
        }
        let Ok(ty) = self.type_of(id) else { return false };
        match self.m.types.get(&ty) {
            Some(Type::Bool) => true,
            Some(Type::Vector { component, .. }) => matches!(self.m.types.get(component), Some(Type::Bool)),
            _ => false,
        }
    }

    /// Booleans made the value of `id`: one a constant or a predicate,
    /// several a vector of them.
    fn set_conds(&mut self, id: Id, c: Vec<Cond>) {
        if c.len() == 1 {
            match c[0] {
                Cond::Known(k) => { self.set_values(id, vec![Val::Imm(k as u32)]); }
                Cond::Pred(p, n) => { self.set_bool(id, (p, n, self.block)); }
            }
        } else {
            self.set_bvec(id, (c, self.block));
        }
    }

    /// Two predicates (each negated or not) combined by `f` into a new
    /// one: PLOP3, the negations folded into its table as NAK's lop2
    /// folds them, the third source true.
    fn plop(&mut self, a: (V, bool), b: (V, bool), f: fn(bool, bool) -> bool) -> V {
        let mut lut = 0u8;
        for i in 0..8 {
            let x = (0xf0u8 >> i) & 1 != 0;
            let y = (0xccu8 >> i) & 1 != 0;
            if f(x != a.1, y != b.1) {
                lut |= 1 << i;
            }
        }
        let d = self.value();
        self.preds.insert(d);
        self.ir.push(Ir::PLop3 { dst: d, a: a.0, b: b.0, lut });
        d
    }

    /// Two conditions combined by `f`, folded where either is known and
    /// that decides it or passes the other on.
    fn combine(&mut self, a: Cond, b: Cond, f: fn(bool, bool) -> bool) -> Cond {
        match (a, b) {
            (Cond::Known(x), Cond::Known(y)) => Cond::Known(f(x, y)),
            (Cond::Known(k), Cond::Pred(p, n)) | (Cond::Pred(p, n), Cond::Known(k)) => {
                // f(k, x) as a function of x alone: constant, x, or !x.
                match (f(k, false), f(k, true)) {
                    (r, s) if r == s => Cond::Known(r),
                    (false, true) => Cond::Pred(p, n),
                    _ => Cond::Pred(p, !n),
                }
            }
            (Cond::Pred(p, n), Cond::Pred(q, m)) => Cond::Pred(self.plop((p, n), (q, m), f), false),
        }
    }

    /// `cond ? a : b` on one word: SEL, its operands made plain (SEL
    /// takes no negation).
    fn select(&mut self, p: V, n: bool, a: Val, b: Val) -> Val {
        if a == b {
            return a;
        }
        let (a, b) = (self.plain(a), self.plain(b));
        let d = self.value();
        self.ir.push(Ir::Sel { dst: d, cond: (p, n), a, b });
        Val::V(d)
    }

    /// `dst` is `src`: the same values, or the same predicate.
    fn alias(&mut self, dst: Id, src: Id) -> Result<(), String> {
        if let Some(b) = self.bools.get(&src).copied() {
            self.set_bool(dst, b);
        } else if let Some(b) = self.bvecs.get(&src).cloned() {
            self.set_bvec(dst, b);
        } else {
            let v = self.get(src)?;
            self.set_values(dst, v);
        }
        Ok(())
    }

    /// An operation whose operands all came out constant, folded into
    /// its constant result (spirv::Module::fold), if it is one folded.
    fn fold(&self, inst: &Inst) -> Option<Vec<Val>> {
        let w = &inst.words;
        let look = |id: Id| -> Option<(Id, Vec<u32>)> {
            let v = self.get(id).ok()?;
            let bits = v.iter().map(|x| match x {
                Val::Imm(b) => Some(*b),
                _ => None,
            }).collect::<Option<Vec<u32>>>()?;
            Some((self.type_of(id).ok()?, bits))
        };
        match self.m.fold(inst.opcode, *w.get(1)?, w.get(3..)?, &look) {
            spirv::Fold::Done(bits) => Some(bits.into_iter().map(Val::Imm).collect()),
            _ => None,
        }
    }

    /// The copies an edge `from` -> `to` makes into `to`'s phis.
    fn edge(&mut self, from: Id, _to: Id, target: &[Inst]) -> Result<Vec<(V, Val)>, String> {
        let mut moves = Vec::new();
        for x in target.iter().filter(|x| x.opcode == op::PHI) {
            let w = &x.words;
            let pairs: Vec<(Id, Id)> = w[3..].chunks(2).map(|c| (c[0], c[1])).collect();
            let Some((v, _)) = pairs.iter().find(|(_, parent)| *parent == from) else {
                return Err("a phi with no value for an edge into it".into());
            };
            // A boolean phi's register: 1 or 0, by SEL from the
            // predicate on this edge.
            if let Some(r) = self.bool_phis.get(&w[2]).copied() {
                let s = match self.cond(*v)? {
                    Cond::Known(k) => Val::Imm(k as u32),
                    Cond::Pred(p, n) => self.select(p, n, Val::Imm(1), Val::Imm(0)),
                };
                moves.push((r, s));
                continue;
            }
            let dst = self.values[&w[2]].clone();
            let src = self.get(*v)?;
            for (d, s) in dst.iter().zip(src) {
                let Val::V(d) = d else { unreachable!() };
                let s = self.plain(s);
                moves.push((*d, s));
            }
        }
        Ok(moves)
    }

    fn copies(&mut self, from: Id, to: Id, target: &[Inst]) -> Result<(), String> {
        let moves = self.edge(from, to, target)?;
        if !moves.is_empty() {
            self.ir.push(Ir::Copy { moves });
        }
        Ok(())
    }

    /// A call, inlined: the callee's parameters bound to the arguments,
    /// its body lowered here - straight through for one block, as
    /// structured control flow for several (`function`), its returns
    /// then copying the call's value into values of the call's own.
    fn call(&mut self, inst: &Inst) -> Result<(), String> {
        let w = &inst.words;
        self.calls += 1;
        if self.calls > 1000 {
            return Err("calls nested too deep (recursion?)".into());
        }
        let body = self.m.functions.get(&w[3]).cloned().ok_or("a call to no function")?;
        // The callee may have been inlined before: what its ids meant
        // then is not what they mean now.
        for x in &body {
            if let Some(id) = result_id(x) {
                self.forget(id);
            }
        }
        let mut args = w[4..].iter();
        let cf = body.iter().filter(|x| x.opcode == op::LABEL).count() > 1;
        for x in &body {
            match x.opcode {
                op::FUNCTION_PARAMETER => {
                    let a = *args.next().ok_or("a call with too few arguments")?;
                    if self.places.contains_key(&a) || self.m.variables.contains_key(&a) {
                        let p = self.place(a)?;
                        self.places.insert(x.words[2], p);
                    } else {
                        self.alias(x.words[2], a)?;
                        self.types.insert(x.words[2], x.words[1]);
                        // A boolean into a callee with blocks of its own:
                        // carried as registers, as across any blocks.
                        if cf {
                            match self.bool_regs.get(&a).cloned() {
                                Some(r) => { self.bool_regs.insert(x.words[2], r); }
                                None => self.carry_bool(x.words[2]),
                            }
                        }
                    }
                }
                // Each call's variables start unwritten: what an earlier
                // call of the same function left in them is not theirs.
                op::VARIABLE => {
                    let v = x.words[2];
                    self.local_vars.remove(&v);
                    self.locals.remove(&v);
                    self.bool_locals.remove(&v);
                    self.local_known.remove(&v);
                }
                _ => {}
            }
        }
        if body.iter().filter(|x| x.opcode == op::LABEL).count() == 1 {
            let mut ret = None;
            for x in &body {
                match x.opcode {
                    op::LABEL | op::FUNCTION_PARAMETER | op::RETURN => {}
                    op::RETURN_VALUE => ret = Some(x.words[1]),
                    _ => self.inst(x)?,
                }
            }
            if let Some(r) = ret {
                self.alias(w[2], r)?;
            }
            return Ok(());
        }
        // Control flow: the value comes back in values every return
        // copies into. A boolean would need a predicate copied - not yet.
        let void = matches!(self.m.types.get(&w[1]), Some(Type::Void));
        if self.is_bool_type(w[1]) {
            return Err("a call to a function with control flow returning a boolean is not compiled yet".into());
        }
        let ret: Option<Vec<V>> = if void {
            None
        } else {
            let k = self.size(w[1])?;
            Some((0..k).map(|_| self.value()).collect())
        };
        let after = self.label();
        let (block, depth) = (self.block, self.depth);
        // Returns from inside the callee's constructs, on predicates,
        // leave threads arriving after the call by different paths, and
        // the caller's code after it may need them together again (an
        // implicit-LOD sample's derivatives, a barrier of its own). So
        // such a call is wrapped in a barrier of its own, B[depth], the
        // callee's numbered from depth + 1: armed before the callee's
        // code, waited on where its returns meet. Every thread gets
        // there - a return from inside a loop is refused. It is what
        // NIR's lowering of returns gives NAK: one merge at the end of
        // the inlined body. Where every branch was decided there is
        // nothing to wait for, and no barrier.
        let start = self.ir.len();
        self.depth = depth + 1;
        let (used, diverged) = self.function(&body, ret.as_deref(), after, true)?;
        if used && diverged {
            if depth >= 16 {
                return Err("control flow nested deeper than sixteen".into());
            }
            let bar = depth;
            let after_sync = self.label();
            self.ir.splice(start..start, [Ir::BClear { bar }, Ir::BSsy { bar, to: after_sync }]);
            self.ir.push(Ir::Label(after));
            self.ir.push(Ir::BSync { bar });
            self.ir.push(Ir::Label(after_sync));
            self.ir.push(Ir::Nop);
        } else if used {
            self.ir.push(Ir::Label(after));
        }
        // Back in the caller's block: what it made before the call is
        // still its own.
        self.block = block;
        self.depth = depth;
        if let Some(r) = ret {
            self.set_values(w[2], r.into_iter().map(Val::V).collect());
        }
        Ok(())
    }

    fn is_bool_type(&self, ty: Id) -> bool {
        match self.m.types.get(&ty) {
            Some(Type::Bool) => true,
            Some(Type::Vector { component, .. }) => matches!(self.m.types.get(component), Some(Type::Bool)),
            _ => false,
        }
    }

    /// An image type's shape: 1D, 2D, 3D or cube, arrayed or not, with
    /// or without a depth comparison (the opcode says which) - and
    /// whether it is multisampled, which a 2D image or a 2D array may be
    /// (GLSL's sampler2DMS and sampler2DMSArray; NAK takes them as the 2D
    /// shapes too, with the fetch's multisample bit). Not rectangle,
    /// buffer or subpass images.
    fn image_shape(&self, image: Id) -> Result<(TexDim, bool), String> {
        let Some(Type::Image { dim, arrayed, ms, .. }) = self.m.types.get(&image) else {
            return Err("an image of a type that is not an image".into());
        };
        if *ms && *dim != 1 {
            return Err(format!("a multisampled image of dimension {dim} (only 2D ones are)"));
        }
        let ms = *ms;
        Ok((match (dim, arrayed) {
            (0, false) => TexDim::D1,
            (0, true) => TexDim::Array1,
            (1, false) => TexDim::D2,
            (1, true) => TexDim::Array2,
            (2, false) => TexDim::D3,
            (3, false) => TexDim::Cube,
            (3, true) => TexDim::ArrayCube,
            _ => return Err(format!("an image of dimension {dim}{} is not compiled", if *arrayed { " arrayed" } else { "" })),
        }, ms))
    }

    /// The image operands from word `at` of an instruction: the mask,
    /// then its operands in bit order (SPIR-V's Image Operands).
    fn image_operands(&mut self, w: &[u32], at: usize) -> Result<ImageOperands, String> {
        let mut o = ImageOperands::default();
        if w.len() <= at {
            return Ok(o);
        }
        let mask = w[at];
        let mut i = at + 1;
        let mut next = |l: &mut Self| -> Result<Vec<Val>, String> {
            let v = l.get(*w.get(i).ok_or("an image operand missing")?)?;
            i += 1;
            Ok(v)
        };
        if mask & 0x1 != 0 {
            o.bias = Some(next(self)?[0]);
        }
        if mask & 0x2 != 0 {
            o.lod = Some(next(self)?[0]);
        }
        if mask & 0x4 != 0 {
            let dx = next(self)?;
            let dy = next(self)?;
            o.grad = Some((dx, dy));
        }
        for bit in [0x8, 0x10] {
            if mask & bit != 0 {
                let v = next(self)?;
                let known: Option<Vec<u32>> = v.iter().map(|c| match c { Val::Imm(x) => Some(*x), _ => None }).collect();
                o.offset = Some(known.ok_or("a texel offset not known when the shader is compiled is not compiled yet")?);
            }
        }
        if mask & 0x20 != 0 {
            return Err("four gather offsets (ConstOffsets) are not compiled yet".into());
        }
        if mask & 0x40 != 0 {
            o.sample = Some(next(self)?[0]);
        }
        if mask & 0x80 != 0 {
            return Err("MinLod is not compiled yet".into());
        }
        // MakeTexelAvailable and MakeTexelVisible carry a scope each; the
        // other memory-model and extension bits carry nothing and change
        // nothing a sample does here.
        if mask & 0x10000 != 0 {
            return Err("Offsets (a gather's four offsets) are not compiled yet".into());
        }
        Ok(o)
    }

    /// An array layer for a sample: the float coordinate rounded to the
    /// nearest layer and clamped to 0..65535 (NAK's lowering: +0.5, a
    /// conversion that saturates at zero, a minimum), or an integer
    /// one only clamped.
    fn array_layer(&mut self, a: Val, float: bool) -> Val {
        if let Val::Imm(bits) = a {
            let layer = if float {
                let f = f32::from_bits(bits) + 0.5;
                if f > 0.0 { f as u32 } else { 0 }
            } else {
                bits
            };
            return Val::Imm(layer.min(0xffff));
        }
        let a = if float {
            let p = self.plain(a);
            let h = self.value();
            self.ir.push(Ir::FAdd { dst: h, a: p, b: Val::Imm(0.5f32.to_bits()), sat: false });
            let i = self.value();
            self.ir.push(Ir::Cvt { dst: i, src: h, to_float: false, signed: false, frnd: None });
            Val::V(i)
        } else {
            a
        };
        let m = self.value();
        self.ir.push(Ir::IMnMx { dst: m, a, b: Val::Imm(0xffff), max: false, signed: false });
        Val::V(m)
    }

    /// A texture instruction into fresh values, one per component `mask`
    /// names.
    #[allow(clippy::too_many_arguments)]
    fn tex(&mut self, op: TexOp, src0: Vec<Val>, src1: Vec<Val>, cb: Option<(u8, u16)>, dim: TexDim, lod_mode: u8,
           dc: bool, aoffi: bool, mask: u8) -> Result<Vec<V>, String> {
        if src0.len() > 4 || src1.len() > 4 {
            return Err("a texture instruction needing more than four registers a source".into());
        }
        let dst: Vec<V> = (0..mask.count_ones()).map(|_| self.value()).collect();
        self.ir.push(Ir::Tex { op, dst: dst.clone(), src0, src1, cb, dim, lod_mode, dc, aoffi, mask, nodep: true });
        Ok(dst)
    }

    /// The handle of what is sampled: a combined image-sampler's word,
    /// read by the instruction from its constant buffer, or an image's
    /// and a sampler's words put together - the sampler's index above bit
    /// 20, the image's below, one multiply-add (NAK: iand/ior of the two).
    fn handle_of(&mut self, src: TexSrc) -> Result<(Option<(u8, u16)>, Option<Val>), String> {
        Ok(match src {
            TexSrc::Bound(cb, offset) => (Some((cb, offset)), None),
            TexSrc::Pair(image, sampler) => {
                let t = self.word(image)?;
                let s = self.word(sampler)?;
                let h = self.value();
                self.ir.push(Ir::IMad { dst: h, a: s, b: Val::Imm(1 << 20), c: t });
                (None, Some(Val::V(h)))
            }
        })
    }

    /// OpImageSample{Implicit,Explicit}Lod and their Dref forms (TEX, or
    /// TXD with gradients), OpImageGather and OpImageDrefGather (TLD4),
    /// OpImageQueryLod (TMML). Sources as NAK lays them (`Ir::Tex`).
    fn sample(&mut self, opcode: u16, w: &[u32]) -> Result<(), String> {
        let (src, dim) = *self.textures.get(&w[3]).ok_or("a sample of an image that is not a loaded texture")?;
        if self.ms_textures.contains(&w[3]) {
            return Err("a sample of a multisampled image (a fetch names its sample; nothing filters one)".into());
        }
        let gather = opcode == 96 || opcode == 97;
        let query_lod = opcode == 105;
        let explicit = opcode == 88 || opcode == 90;
        let (dref, comp, at) = match opcode {
            89 | 90 | 97 => (Some(self.get(w[5])?.first().copied().ok_or("a comparison with no reference")?), 0, 6),
            96 => match self.get(w[5])?.as_slice() {
                [Val::Imm(c)] if *c < 4 => (None, *c as u8, 6),
                _ => return Err("a gather of a component not known when the shader is compiled".into()),
            },
            _ => (None, 0, 5),
        };
        let o = if query_lod { ImageOperands::default() } else { self.image_operands(w, at)? };
        if o.sample.is_some() {
            return Err("a sample index on something that is not a fetch".into());
        }
        let implicit = !explicit && !gather && o.grad.is_none();
        if implicit && self.stage != Stage::Fragment {
            return Err("an implicit-LOD sample outside a pixel shader".into());
        }
        if gather && (o.lod.is_some() || o.bias.is_some() || o.grad.is_some()) {
            return Err("a gather with a level, bias or gradients".into());
        }
        // OpImageQueryLod's coordinate has no array layer (SPIR-V); the
        // hardware still wants one, and takes zero (NAK: "The HW wants an
        // array index").
        let n = coordinates(dim) - (query_lod && is_array(dim)) as usize;
        let all = self.get(w[4])?;
        if all.len() < n {
            return Err("a texture coordinate with too few components".into());
        }
        let mut coords: Vec<Val> = all[..n].iter().map(|c| self.plain(*c)).collect();
        // The array layer is pulled off and made an integer.
        let layer = if !is_array(dim) {
            None
        } else if query_lod {
            Some(Val::Imm(0))
        } else {
            let a = coords.pop().unwrap();
            Some(self.array_layer(a, true))
        };
        if matches!(dim, TexDim::Cube | TexDim::ArrayCube) {
            if o.grad.is_some() {
                // NAK lowers these (lower_txd_cube_map); TXD has no cube form.
                return Err("explicit gradients on a cube are not compiled yet".into());
            }
            // A cube direction divided by its largest magnitude, as NAK
            // does before every cube sample (nir_normalize_cubemap_coords)
            // and nouveau's GL compiler likewise.
            let abs: Vec<Val> = coords.iter().map(|c| self.min_max(*c, neg(*c), true)).collect();
            let m = self.min_max(abs[0], abs[1], true);
            let m = self.min_max(m, abs[2], true);
            let r = self.mufu(MuFu::Rcp, m);
            for c in coords.iter_mut() {
                let d = self.value();
                self.ir.push(Ir::FMul { dst: d, a: *c, b: r, rnd: Round::NearestEven, ftz: false });
                *c = Val::V(d);
            }
        }
        let (cb, handle) = self.handle_of(src)?;
        let offset = o.offset.as_ref().map(|v| pack_offsets(v, if gather { 8 } else { 4 }));
        let dref = match dref {
            Some(d) => Some(self.plain(d)),
            None => None,
        };
        if let Some((dx, dy)) = o.grad {
            // TXD: [handle] coordinates [layer, offsets above it];
            // the gradients interleaved x, y per component.
            if dref.is_some() {
                return Err("a depth comparison with explicit gradients is not compiled yet".into());
            }
            if dx.len() < coords.len() || dy.len() < coords.len() {
                return Err("gradients with too few components".into());
            }
            let mut src0: Vec<Val> = handle.into_iter().collect();
            src0.extend(coords.iter().copied());
            match (offset, layer) {
                (Some(off), l) => {
                    let off = off << 16;
                    match l.unwrap_or(Val::Imm(0)) {
                        Val::Imm(x) => src0.push(Val::Imm(x | off)),
                        Val::V(x) => {
                            let d = self.value();
                            self.ir.push(Ir::Lop3 { dst: d, a: x, b: Val::Imm(off), c: Val::Imm(0), lut: 0xfc });
                            src0.push(Val::V(d));
                        }
                        n @ Val::N(_) => src0.push(n),
                        Val::C { .. } => unreachable!("constants are folded after lowering"),
                    }
                }
                (None, Some(l)) => src0.push(l),
                (None, None) => {}
            }
            let mut src1 = Vec::new();
            for i in 0..coords.len() {
                let (x, y) = (self.plain(dx[i]), self.plain(dy[i]));
                src1.push(x);
                src1.push(y);
            }
            let dst = self.tex(TexOp::Txd, src0, src1, cb, dim, 0, false, offset.is_some(), 0xf)?;
            self.set_values(w[2], dst.iter().map(|v| Val::V(*v)).collect());
            return Ok(());
        }
        // The level: zero needs no source (LOD mode 1), any other a
        // float after the handle (3); a bias likewise (2).
        let (lod_mode, level) = match (o.lod, o.bias) {
            (Some(Val::Imm(0)), _) | (Some(Val::Imm(0x8000_0000)), _) => (1, None),
            (Some(l), _) => (3, Some(self.plain(l))),
            (None, Some(b)) => (2, Some(self.plain(b))),
            (None, None) => (0, None),
        };
        let mut src0: Vec<Val> = layer.into_iter().collect();
        src0.extend(coords.iter().copied());
        let mut src1: Vec<Val> = handle.into_iter().collect();
        src1.extend(level);
        src1.extend(offset.map(Val::Imm));
        src1.extend(dref);
        let (op, mask) = if query_lod {
            (TexOp::Tmml, 0x3)
        } else if gather {
            (TexOp::Tld4(comp), 0xf)
        } else if dref.is_some() {
            // A comparison's one result.
            (TexOp::Tex, 0x1)
        } else {
            (TexOp::Tex, 0xf)
        };
        let dst = self.tex(op, src0, src1, cb, dim, lod_mode, dref.is_some(), offset.is_some(), mask)?;
        if query_lod {
            // TMML's two results, flipped from what SPIR-V wants and in
            // fixed point (NAK's lowering): the level the sample would
            // take is the second, unsigned 8.8 in its low half; the
            // computed level the first, signed 8.8 in its low half.
            let low = self.value();
            self.ir.push(Ir::Lop3 { dst: low, a: dst[1], b: Val::Imm(0xffff), c: Val::Imm(0), lut: 0xc0 });
            let abs = self.value();
            self.ir.push(Ir::Cvt { dst: abs, src: low, to_float: true, signed: false, frnd: None });
            let up = self.value();
            self.ir.push(Ir::Shf { dst: up, x: dst[0], by: 16, right: false, signed: false });
            let ext = self.value();
            self.ir.push(Ir::Shf { dst: ext, x: up, by: 16, right: true, signed: true });
            let rel = self.value();
            self.ir.push(Ir::Cvt { dst: rel, src: ext, to_float: true, signed: true, frnd: None });
            let scale = Val::Imm((1.0f32 / 256.0).to_bits());
            let (a, r) = (self.value(), self.value());
            self.ir.push(Ir::FMul { dst: a, a: Val::V(abs), b: scale, rnd: Round::NearestEven, ftz: false });
            self.ir.push(Ir::FMul { dst: r, a: Val::V(rel), b: scale, rnd: Round::NearestEven, ftz: false });
            self.set_values(w[2], vec![Val::V(a), Val::V(r)]);
        } else {
            self.set_values(w[2], dst.iter().map(|v| Val::V(*v)).collect());
        }
        Ok(())
    }

    /// OpImageFetch: TLD at integer coordinates, the image's descriptor
    /// word (its TIC index) the handle - level zero needs no source,
    /// any other level an integer after it; offsets packed after that.
    ///
    /// From a multisampled image the Sample operand says which sample:
    /// the last source, after the handle and any offsets, with the
    /// instruction's multisample bit - a multisampled image has one
    /// level, so the level is zero and takes no source (NAK's lowering of
    /// nir_texop_txf_ms: `lod_mode = ZERO`, `PUSH(src1, ms_idx)` last,
    /// `OpTld { is_ms }`). The texture unit finds the sample from the
    /// header's MULTI_SAMPLE_COUNT; the coordinates stay pixels.
    fn fetch(&mut self, w: &[u32]) -> Result<(), String> {
        let (image, kind) = *self.parts.get(&w[3]).ok_or("a fetch from an image that was not loaded")?;
        let (dim, ms) = match kind {
            Some(ImageKind::Sampled(dim)) => (dim, false),
            Some(ImageKind::Multisampled(dim)) => (dim, true),
            Some(ImageKind::TexelBuffer) => return self.buffer_fetch(w, image),
            Some(ImageKind::Storage { .. }) => return Err("a fetch from a storage image (OpImageRead reads one)".into()),
            None => return Err("a fetch from a sampler".into()),
        };
        if matches!(dim, TexDim::Cube | TexDim::ArrayCube) {
            return Err("a texel fetch from a cube".into());
        }
        let o = self.image_operands(w, 5)?;
        if o.bias.is_some() || o.grad.is_some() {
            return Err("a texel fetch with a bias or gradients".into());
        }
        let sample = match (ms, o.sample) {
            (true, Some(s)) => Some(s),
            (true, None) => return Err("a fetch from a multisampled image that names no sample".into()),
            (false, Some(_)) => return Err("a sample index on a fetch from an image of one sample".into()),
            (false, None) => None,
        };
        if ms && !matches!(o.lod, None | Some(Val::Imm(0))) {
            return Err("a fetch from a level of a multisampled image (it has one)".into());
        }
        let n = coordinates(dim);
        let all = self.get(w[4])?;
        if all.len() < n {
            return Err("a texel coordinate with too few components".into());
        }
        let mut coords: Vec<Val> = all[..n].to_vec();
        let layer = if is_array(dim) {
            let a = coords.pop().unwrap();
            Some(self.array_layer(a, false))
        } else {
            None
        };
        let t = self.word(image)?;
        let h = self.int_reg(t);
        let (lod_mode, level) = match o.lod {
            None | Some(Val::Imm(0)) => (1, None),
            Some(l) => (3, Some(l)),
        };
        let mut src0: Vec<Val> = layer.into_iter().collect();
        src0.extend(coords);
        let mut src1 = vec![Val::V(h)];
        src1.extend(level);
        let offset = o.offset.as_ref().map(|v| pack_offsets(v, 4));
        src1.extend(offset.map(Val::Imm));
        src1.extend(sample);
        // `dc` on a fetch is its multisample bit (`Op::Tex`).
        let dst = self.tex(TexOp::Tld, src0, src1, None, dim, lod_mode, ms, offset.is_some(), 0xf)?;
        self.set_values(w[2], dst.iter().map(|v| Val::V(*v)).collect());
        Ok(())
    }

    /// OpImageQuerySizeLod, OpImageQuerySize and OpImageQueryLevels: TXQ's
    /// dimension query at a level, the image's descriptor word (its TIC
    /// index) the handle, handle and level together in one register pair
    /// (NAK's build_txq). Width, height, depth, levels come back; the
    /// size is the first components, as many as the shape has. A
    /// multisampled image's size is its pixels (the header's).
    ///
    /// OpImageQuerySamples: TXQ's texture type query, the handle alone,
    /// whose third result is the sample count (NAK's
    /// build_txq_samples_raw: `nir_texop_tex_type_nv`, channel 2) - the
    /// count the header's MULTI_SAMPLE_COUNT stands for.
    fn query(&mut self, opcode: u16, w: &[u32]) -> Result<(), String> {
        let (image, kind) = *self.parts.get(&w[3]).ok_or("a query of an image that was not loaded")?;
        let dim = match kind {
            Some(ImageKind::Sampled(dim)) | Some(ImageKind::Multisampled(dim)) => dim,
            Some(k) if opcode == 104 => return self.surface_query(w, image, k),
            Some(_) => return Err("a level query of a texel buffer or storage image".into()),
            None => return Err("a query of a sampler".into()),
        };
        let t = self.word(image)?;
        let h = self.int_reg(t);
        if opcode == 107 {
            let dst = self.tex(TexOp::Txq(1), vec![Val::V(h)], Vec::new(), None, TexDim::D2, 0, false, false, 0x4)?;
            self.set_values(w[2], vec![Val::V(dst[0])]);
            return Ok(());
        }
        let lod = if opcode == 103 { self.get(w[4])?[0] } else { Val::Imm(0) };
        let dst = self.tex(TexOp::Txq(0), vec![Val::V(h), lod], Vec::new(), None, TexDim::D2, 0, false, false, 0xf)?;
        let pick: &[usize] = match (opcode, dim) {
            (106, _) => &[3],
            (_, TexDim::D1) => &[0],
            // A 1D array's layers come back second (NAK takes the first
            // components as they are: nir_trim_vector in build_txq_size).
            (_, TexDim::Array1) => &[0, 1],
            (_, TexDim::D2 | TexDim::Cube) => &[0, 1],
            _ => &[0, 1, 2],
        };
        let wanted = self.m.components(w[1]).unwrap_or(1) as usize;
        self.set_values(w[2], pick.iter().take(wanted).map(|k| Val::V(dst[*k])).collect());
        Ok(())
    }

    /// A descriptor word into a value: a constant buffer load, at an
    /// offset four bytes an element further for an array element - a
    /// register offset when the element is chosen at run time.
    fn word(&mut self, w: Word) -> Result<Val, String> {
        let d = self.value();
        let (offset, index) = match w.index {
            None => (w.offset as u32, None),
            Some(Val::Imm(k)) => (w.offset as u32 + 4 * k, None),
            Some(i) => {
                let x = self.value();
                self.ir.push(Ir::IMad { dst: x, a: i, b: Val::Imm(4), c: Val::Imm(0) });
                (w.offset as u32, Some(Val::V(x)))
            }
        };
        if offset >= 65536 {
            return Err("a descriptor past 64 KiB".into());
        }
        self.ir.push(Ir::Ldc { dst: vec![d], cb: w.cb, offset: offset as u16, mem: Mem::B32, index });
        Ok(Val::V(d))
    }

    /// A value's SPIR-V type: recorded when it was made, or a constant's.
    fn type_of(&self, id: Id) -> Result<Id, String> {
        self.types.get(&id).or_else(|| self.m.constant_type.get(&id)).copied()
            .ok_or_else(|| format!("the type of %{id} is not known"))
    }

    /// How many words a value of a type is (a struct's, its members').
    fn size(&self, ty: Id) -> Result<usize, String> {
        if let Some(Type::Struct { members }) = self.m.types.get(&ty) {
            let mut n = 0;
            for m in members {
                n += self.size(*m)?;
            }
            return Ok(n);
        }
        self.m.components(ty).map(|n| n as usize).ok_or_else(|| "a type of no known size".into())
    }

    /// a * b, folded where the answer is known: both constant; one of
    /// them 1.0; one of them 0.0 unless the shader asked for exact
    /// zeros, infinities and NaNs (Vulkan leaves them to the
    /// implementation otherwise).
    fn mul(&mut self, a: Val, b: Val) -> Val {
        const ONE: u32 = 0x3f80_0000;
        match (a, b) {
            (Val::Imm(p), Val::Imm(q)) => Val::Imm((f32::from_bits(p) * f32::from_bits(q)).to_bits()),
            (Val::Imm(ONE), x) | (x, Val::Imm(ONE)) => x,
            (Val::Imm(z), _) | (_, Val::Imm(z)) if z & 0x7fff_ffff == 0 && !self.m.exact => Val::Imm(0),
            (x, y) => {
                let (a, b) = split(x, y).expect("one is a register");
                let d = self.value();
                self.ir.push(Ir::FMul { dst: d, a, b, rnd: Round::NearestEven, ftz: false });
                Val::V(d)
            }
        }
    }

    /// The sum of a * b over the terms: a multiply, then fused
    /// multiply-adds, with the known-zero terms left out.
    fn sum_of_products(&mut self, terms: &[(Val, Val)]) -> Result<Val, String> {
        let mut acc: Option<Val> = None;
        for &(a, b) in terms {
            let zero = |v: Val| matches!(v, Val::Imm(z) if z & 0x7fff_ffff == 0);
            if !self.m.exact && (zero(a) || zero(b)) {
                continue;
            }
            const ONE: u32 = 0x3f80_0000;
            acc = Some(match acc {
                None => self.mul(a, b),
                // A term times one is an addition.
                Some(c) if a == Val::Imm(ONE) || b == Val::Imm(ONE) => {
                    let p = if a == Val::Imm(ONE) { b } else { a };
                    self.binary(&[c], &[p], true, false)?[0]
                }
                Some(c) => self.fma(a, b, c),
            });
        }
        Ok(acc.unwrap_or(Val::Imm(0)))
    }

    /// An access chain's indices walked through a uniform block's
    /// layout: a constant index into the constant offset, one known only
    /// at run time into the register part LDC adds (NAK's ldc with a
    /// register offset). Out of the buffer's bounds a constant buffer
    /// read gives zeros, which is what robust buffer access asks; NVK's
    /// uniform buffers in constant buffers lean on the same.
    fn uniform_chain(&mut self, base: Place, indices: &[Id]) -> Result<Place, String> {
        let Place::Uniform { cb, mut offset, mut dynoff, mut align, mut ty, mut mstride, mut row_major, mut vstride } = base else {
            unreachable!()
        };
        for id in indices {
            let idx = match self.get(*id)?.as_slice() {
                [v @ (Val::Imm(_) | Val::V(_))] => *v,
                _ => return Err("a uniform access chain index that is not one integer".into()),
            };
            match self.m.types.get(&ty).cloned() {
                Some(Type::Struct { members }) => {
                    let Val::Imm(i) = idx else { return Err("a struct member chosen at run time".into()) };
                    let d = self.m.member_decor.get(&(ty, i)).copied().unwrap_or_default();
                    offset += d.offset.ok_or("a uniform member without an offset")?;
                    if let Some(s) = d.matrix_stride {
                        mstride = s;
                        row_major = d.row_major;
                    }
                    ty = *members.get(i as usize).ok_or("a member past the end")?;
                }
                Some(Type::Matrix { column, .. }) => {
                    if row_major {
                        self.step(idx, 4, &mut offset, &mut dynoff, &mut align);
                        vstride = mstride;
                    } else {
                        self.step(idx, mstride, &mut offset, &mut dynoff, &mut align);
                    }
                    ty = column;
                }
                Some(Type::Vector { component, .. }) => {
                    self.step(idx, vstride, &mut offset, &mut dynoff, &mut align);
                    ty = component;
                }
                Some(Type::Array { element, .. }) | Some(Type::RuntimeArray { element }) => {
                    let stride = self.m.decor.get(&ty).and_then(|d| d.array_stride)
                        .ok_or("a uniform array without a stride")?;
                    self.step(idx, stride, &mut offset, &mut dynoff, &mut align);
                    ty = element;
                }
                _ => return Err("an access chain into a uniform type not carried yet".into()),
            }
        }
        Ok(Place::Uniform { cb, offset, dynoff, align, ty, mstride, row_major, vstride })
    }

    /// Words of a constant buffer into values: two words a load where
    /// they are 8-aligned - the constant offset, and the run-time part
    /// if any (`dynoff`: its register and the alignment it keeps) - a
    /// matrix column by column, an array element by element, a struct
    /// member by member.
    #[allow(clippy::too_many_arguments)]
    fn load_uniform(&mut self, cb: u8, offset: u32, dynoff: (Option<V>, u32), ty: Id, mstride: u32, row_major: bool,
                    vstride: u32) -> Result<Vec<Val>, String> {
        let (index, align) = (dynoff.0.map(Val::V), if dynoff.0.is_some() { dynoff.1 } else { 16 });
        let words = |l: &mut Self, at: u32, n: usize| -> Result<Vec<Val>, String> {
            if at + 4 * n as u32 > 65536 {
                return Err("a uniform past 64 KiB".into());
            }
            // With a register offset, an immediate of 32 KiB or more is
            // added into the register instead: NAK never puts an
            // immediate beside a register in LDC, and whether the
            // hardware reads that field as signed is not established.
            let (at, index) = match index {
                Some(i) if at >= 0x8000 => {
                    let d = l.value();
                    l.ir.push(Ir::IMad { dst: d, a: i, b: Val::Imm(1), c: Val::Imm(at) });
                    (0, Some(Val::V(d)))
                }
                _ => (at, index),
            };
            let dst: Vec<V> = (0..n).map(|_| l.value()).collect();
            let mem = if n == 2 { Mem::B64 } else { Mem::B32 };
            l.ir.push(Ir::Ldc { dst: dst.clone(), cb, offset: at as u16, mem, index });
            Ok(dst.into_iter().map(Val::V).collect())
        };
        match self.m.types.get(&ty).cloned() {
            Some(Type::Float { width: 32 }) | Some(Type::Int { width: 32, .. }) => words(self, offset, 1),
            Some(Type::Int { width: 16, .. }) => {
                // Held zero-extended whatever the signedness (SConvert
                // sign-extends). LDC.U16 only at 4-aligned offsets - NAK:
                // "CBufs require 4B alignment unless ... ldc.u8" - so the
                // upper half of a word is its word shifted right.
                if offset % 2 != 0 || offset >= 65536 {
                    return Err("a 16-bit uniform out of alignment or range".into());
                }
                if index.is_some() {
                    return Err("a 16-bit uniform at a run-time offset is not compiled yet".into());
                }
                let d = self.value();
                if offset % 4 == 0 {
                    self.ir.push(Ir::Ldc { dst: vec![d], cb, offset: offset as u16, mem: Mem::U16, index: None });
                    return Ok(vec![Val::V(d)]);
                }
                self.ir.push(Ir::Ldc { dst: vec![d], cb, offset: (offset - 2) as u16, mem: Mem::B32, index: None });
                let h = self.value();
                self.ir.push(Ir::Shf { dst: h, x: d, by: 16, right: true, signed: false });
                Ok(vec![Val::V(h)])
            }
            Some(Type::Vector { count, .. }) => {
                let n = count as usize;
                if vstride != 4 {
                    let mut out = Vec::new();
                    for k in 0..n as u32 {
                        out.extend(words(self, offset + k * vstride, 1)?);
                    }
                    return Ok(out);
                }
                let mut out = Vec::new();
                let mut k = 0u32;
                while (k as usize) < n {
                    let left = n - k as usize;
                    let at = offset + 4 * k;
                    // LDC loads at most 64 bits: a 128-bit LDC is an
                    // illegal encoding (NAK's nak_mem_vectorize_cb caps
                    // ldc at 8 bytes; the card said so, 2026-12-22). A
                    // 64-bit one needs the whole address 8-aligned, the
                    // run-time part included.
                    let take = if left >= 2 && at % 8 == 0 && align % 8 == 0 { 2 } else { 1 };
                    out.extend(words(self, at, take)?);
                    k += take as u32;
                }
                Ok(out)
            }
            Some(Type::Matrix { column, count }) => {
                let mut out = Vec::new();
                for c in 0..count {
                    let (at, vs) = if row_major { (offset + 4 * c, mstride) } else { (offset + mstride * c, 4) };
                    out.extend(self.load_uniform(cb, at, dynoff, column, mstride, row_major, vs)?);
                }
                Ok(out)
            }
            Some(Type::Array { element, length }) => {
                let n = *self.m.constants.get(&length).ok_or("a uniform array of no constant length")?;
                let stride = self.m.decor.get(&ty).and_then(|d| d.array_stride).ok_or("a uniform array without a stride")?;
                let mut out = Vec::new();
                for k in 0..n {
                    out.extend(self.load_uniform(cb, offset + k * stride, dynoff, element, mstride, row_major, 4)?);
                }
                Ok(out)
            }
            Some(Type::Struct { members }) => {
                let mut out = Vec::new();
                for (i, m) in members.iter().enumerate() {
                    let d = self.m.member_decor.get(&(ty, i as u32)).copied().unwrap_or_default();
                    let at = offset + d.offset.ok_or("a uniform member without an offset")?;
                    let (ms, rm) = (d.matrix_stride.unwrap_or(0), d.row_major);
                    out.extend(self.load_uniform(cb, at, dynoff, *m, ms, rm, 4)?);
                }
                Ok(out)
            }
            _ => Err("a load of a uniform type not carried yet".into()),
        }
    }

    fn place(&self, id: Id) -> Result<Place, String> {
        if let Some(p) = self.places.get(&id) {
            return Ok(*p);
        }
        if self.m.variables.contains_key(&id) {
            return self.place_of_variable(id);
        }
        Err(format!("pointer %{id} is not known"))
    }

    /// The collected outputs, stored: vertex outputs one store per run
    /// of consecutive words within a vector, pixel outputs at the exit.
    fn finish(&mut self) {
        // A store takes no modifier: negated outputs are made real.
        let keys: Vec<u16> = self.outputs.keys().copied().collect();
        for k in keys {
            let v = self.plain(self.outputs[&k]);
            self.outputs.insert(k, v);
        }
        match self.stage {
            Stage::Vertex => {
                let words: Vec<(u16, Val)> = self.outputs.iter().map(|(a, v)| (*a, *v)).collect();
                for (addr, vals) in store_runs(&words) {
                    self.ir.push(Ir::Ast { addr, vals, vtx: None });
                }
            }
            // Every vertex was stored as it was emitted; what is left is
            // the last OUT.
            Stage::Geometry => {
                let handle = self.gs_handle;
                self.ir.push(Ir::OutFinal { handle });
            }
            // The registers the hardware takes a pixel shader's outputs
            // from (NAK's copy_fs_outputs_nv): four for each colour target
            // written, in order of target and with no gaps for targets not
            // written - RT1 alone is R0..R3 - then, when either is written,
            // the sample mask's slot and after it the depth's ("these
            // always come together", NAK: a mask not written leaves its
            // slot undefined before the depth).
            Stage::Fragment => {
                let (regs, mask, depth) = pixel_output_registers(self.outputs.keys().copied());
                let mut vals = Vec::new();
                for (k, v) in &self.outputs {
                    let r = match *k {
                        FRAG_DEPTH_KEY => depth.expect("a depth register"),
                        FRAG_SAMPLE_MASK_KEY => mask.expect("a sample mask register"),
                        k => regs[(k / 4) as usize] + (k % 4) as u8,
                    };
                    vals.push((r, *v));
                }
                self.ir.push(Ir::Out { vals });
            }
            Stage::Compute => {}
        }
    }
}

/// The highest register a thread may use: R252. Above it are the
/// two the hardware keeps and RZ.
pub const HIGHEST_REGISTER: u8 = 252;

/// The registers a thread needs, for SET_PIPELINE_REGISTER_COUNT or a
/// QMD, when R0 to `highest` are used: those, plus the two Volta and
/// later keep for each thread's program counter - NAK's
/// hw_reserved_gprs, for every stage. A count without them lets the
/// top two registers fall outside the thread's allocation, and the SM
/// stops the warp there with "register out of range" - which is how
/// M&M's first shader to reach R23 under a count of 24 ended. At least
/// 24, as before.
pub fn register_count(highest: u8) -> u32 {
    debug_assert!(highest <= HIGHEST_REGISTER);
    (highest as u32 + 3).max(24)
}

/// Where a pixel shader's outputs go, from the keys it writes (4 *
/// location + component, FRAG_DEPTH_KEY): each written target's first
/// register, packed in target order (index by location), the sample
/// mask's register if it writes one - after the targets' - and the
/// depth's if it writes one, after the sample mask's whether or not
/// that is written.
fn pixel_output_registers(keys: impl Iterator<Item = u16>) -> ([u8; 8], Option<u8>, Option<u8>) {
    let mut written = [false; 8];
    let (mut depth, mut mask) = (false, false);
    for k in keys {
        if k == FRAG_DEPTH_KEY {
            depth = true;
        } else if k == FRAG_SAMPLE_MASK_KEY {
            mask = true;
        } else if k < 32 {
            written[(k / 4) as usize] = true;
        }
    }
    let mut regs = [0u8; 8];
    let mut next = 0u8;
    for (t, w) in written.iter().enumerate() {
        if *w {
            regs[t] = next;
            next += 4;
        }
    }
    (regs, mask.then_some(next), depth.then_some(next + 1))
}

/// Output words (by attribute address, in order) as the attribute stores
/// that write them: consecutive words in one store, as wide as the first
/// one's alignment allows - four (or three) from a 16-byte boundary, two
/// from an 8-byte one, else one - and never across a 16-byte boundary.
/// NAK's nak_nir_lower_vtg_io splits them the same way; a wider store
/// from an unaligned address (a layer at 0x64 beside the viewport index
/// and point size) is not one the hardware takes.
fn store_runs(words: &[(u16, Val)]) -> Vec<(u16, Vec<Val>)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < words.len() {
        let start = words[i].0;
        let most = if start & 0xf == 0 { 4 } else if start & 0x7 == 0 { 2 } else { 1 };
        let mut vals = vec![words[i].1];
        let mut j = i + 1;
        while j < words.len() && words[j].0 == start + 4 * vals.len() as u16 && vals.len() < most {
            vals.push(words[j].1);
            j += 1;
        }
        out.push((start, vals));
        i = j;
    }
    out
}

/// The id an instruction in a function body defines, if any: its
/// second word after the result type, for every instruction but those
/// SPIR-V gives no result (stores, branches, merges and the like).
fn result_id(inst: &Inst) -> Option<Id> {
    const NO_RESULT: [u16; 16] = [
        0, 8, 62, 63, 99, 224, 225, 246, 247, 249, 250, 251, 252, 253, 254, 255,
    ];
    if inst.words.len() < 3 || NO_RESULT.contains(&inst.opcode)
        || matches!(inst.opcode, op::LABEL | op::DEMOTE | 317 | 4416)
    {
        return None;
    }
    Some(inst.words[2])
}

/// A value negated: a constant's sign flipped, a register's modifier
/// toggled.
fn neg(v: Val) -> Val {
    match v {
        Val::Imm(bits) => Val::Imm(bits ^ 0x8000_0000),
        Val::V(x) => Val::N(x),
        Val::N(x) => Val::V(x),
        Val::C { cb, offset, neg } => Val::C { cb, offset, neg: !neg },
    }
}

/// Two operands with one in a register, that one first - the order an
/// ALU op takes them in. None when both are constants.
fn split(a: Val, b: Val) -> Option<(Val, Val)> {
    match (a, b) {
        (Val::Imm(_), Val::Imm(_)) => None,
        (Val::Imm(_), r) => Some((r, a)),
        (r, o) => Some((r, o)),
    }
}

// ---- register allocation and instruction selection -----------------------

struct Alloc {
    /// Each value's register: set only through `assign` (and `preg`
    /// through `assign_pred`), which `sweep` depends on.
    reg: BTreeMap<V, u8>,
    used: [bool; 255],
    last_use: BTreeMap<V, usize>,
    out: Vec<Op>,
    highest: u8,
    /// Values whose registers have been given back.
    freed: BTreeSet<V>,
    /// Values defined by copies (several definitions), by the position
    /// their life begins: they take their register there.
    early: BTreeMap<usize, Vec<V>>,
    /// Predicate values' registers, P0..P6.
    preg: BTreeMap<V, u8>,
    pused: [bool; 7],
    /// Whether global loads take the read-only path: the shader writes
    /// no buffer memory (no STG, no global atomic), so nothing it loads
    /// can change under it during the grid or draw - NIR's
    /// ACCESS_CAN_REORDER, which NAK compiles as MemOrder::Constant.
    /// Strong loads went to L2 every time: HDRP's lighting grid, 214
    /// loads a light, took 57 ms of a 73 ms frame (2026-12-27).
    constant_loads: bool,
    /// Every value given a register or predicate, by the position of its
    /// last use, soonest first: what `sweep` gives back. It scanned every
    /// value ever placed before each instruction, which on a game's
    /// twelve-thousand-instruction shader was seven seconds of a
    /// pipeline's start (2026-12-27).
    expiry: BinaryHeap<Reverse<(usize, V)>>,
    /// The values asleep in each register: in a hole of their lives,
    /// the register theirs again when they wake. A register whose
    /// values are all asleep is free (`used` false) to a temporary, and
    /// to a value that is alive nowhere any of them is (`take`) - which
    /// may sleep there in its turn. On the heap: as arrays these made
    /// the compiling function's frame bigger than a page, and the stack
    /// probe that calls for is not in the driver's DLL (__chkstk,
    /// unresolved at link).
    asleep: Vec<Vec<V>>,
    /// The sleeping values by when they wake, soonest first.
    waking: BinaryHeap<Reverse<(usize, V)>>,
    /// Each hole's beginning: the values going dead there, and where
    /// each is needed again (`holes_of`). Empty: nothing sleeps.
    holes: BTreeMap<usize, Vec<(V, usize)>>,
    /// Each value's runs (`lives`): where it is alive.
    runs: BTreeMap<V, Vec<(usize, usize)>>,
    /// Where what is being given registers now is alive, in order: a
    /// register with a sleeper that is alive anywhere in these is not
    /// free to it.
    need: Vec<(usize, usize)>,
    /// When the operation being allocated defines one value, and that
    /// value's life ends in a copy into another: the copy's position
    /// and the other (`feeds`, looked up once for the operation).
    hands: Option<(usize, V)>,
    /// Each value whose life ends in a copy into another: the copy's
    /// position and that other (the first, if it is copied into
    /// several). And the same the other way: what a copy's destination
    /// is fed by there.
    feeds: BTreeMap<V, (usize, V)>,
    fed_by: BTreeMap<(usize, V), V>,
    /// Every register taken, with the position it was taken at: what
    /// compile/check.rs holds against the lives.
    taken: Vec<(usize, u8)>,
    /// The position being allocated, and the one at which the highest
    /// register was first taken.
    now: usize,
    highest_at: usize,
    /// Why the holes were not used, when they were not (`allocate`).
    without_holes: Option<String>,
}

fn uses(ir: &Ir) -> Vec<V> {
    let vals = |vs: &[Val]| vs.iter().filter_map(|v| match v {
        Val::V(x) | Val::N(x) => Some(*x),
        Val::Imm(_) | Val::C { .. } => None,
    }).collect::<Vec<_>>();
    match ir {
        Ir::Ald { vtx, .. } => vtx.iter().copied().collect(),
        Ir::Ipa { offset, .. } => offset.iter().copied().collect(),
        Ir::PixLd { .. } => vec![],
        Ir::Emit { handle, .. } | Ir::OutFinal { handle } => vec![*handle],
        Ir::Isberd { src, .. } => vec![*src],
        Ir::MuFu { src, .. } | Ir::Mov { src, .. } => vals(&[*src]),
        Ir::FMul { a, b, .. } | Ir::FAdd { a, b, .. } | Ir::FMnMx { a, b, .. } => vals(&[*a, *b]),
        Ir::FFma { a, b, c, .. } => vals(&[*a, *b, *c]),
        Ir::Ldc { index, .. } => index.iter().flat_map(|i| vals(&[*i])).collect(),
        Ir::IMad { a, b, c, .. } => vals(&[*a, *b, *c]),
        Ir::Shf { x, .. } => vec![*x],
        Ir::ShfR { x, by, .. } => vec![*x, *by],
        Ir::Lop3 { a, b, c, .. } => {
            let mut v = vec![*a];
            v.extend(vals(&[*b, *c]));
            v
        }
        Ir::Cvt { src, .. } | Ir::F2F16 { src, .. } => vec![*src],
        Ir::F2FP { a, b, .. } => {
            let mut v = vec![*a];
            v.extend(vals(&[*b]));
            v
        }
        Ir::Shfl { src, .. } => vec![*src],
        Ir::FSwzAdd { a, b, .. } => vec![*a, *b],
        Ir::IMulHi { a, b, .. } => {
            let mut v = vec![*a];
            v.extend(vals(&[*b]));
            v
        }
        Ir::Ast { vals: vs, vtx, .. } => {
            let mut v = vals(vs);
            v.extend(vtx.iter().copied());
            v
        }
        Ir::Out { vals: vs } => vals(&vs.iter().map(|x| x.1).collect::<Vec<_>>()),
        Ir::Tex { src0, src1, .. } => {
            let mut v = vals(src0);
            v.extend(vals(src1));
            v
        }
        Ir::Bra { cond, .. } | Ir::Kill { cond } => cond.iter().map(|c| c.0).collect(),
        Ir::SetP { a, b, .. } => vals(&[*a, *b]),
        Ir::Sel { cond, a, b, .. } => {
            let mut v = vec![cond.0];
            v.extend(vals(&[*a, *b]));
            v
        }
        Ir::IMnMx { a, b, .. } => vals(&[*a, *b]),
        Ir::PLop3 { a, b, .. } => vec![*a, *b],
        Ir::Copy { moves } => vals(&moves.iter().map(|m| m.1).collect::<Vec<_>>()),
        Ir::Label(_) | Ir::BSsy { .. } | Ir::BSync { .. } | Ir::Break { .. } | Ir::BClear { .. } | Ir::Nop => vec![],
        Ir::Ldg { addr, pred, .. } => {
            let mut v = addr.to_vec();
            v.extend(pred.iter().map(|p| p.0));
            v
        }
        Ir::Stg { addr, vals: vs, pred, .. } => {
            let mut v = addr.to_vec();
            v.extend(vals(vs));
            v.extend(pred.iter().map(|p| p.0));
            v
        }
        Ir::AtomG { addr, data, cmp, pred, .. } => {
            let mut v = addr.to_vec();
            v.extend(vals(&[*data]));
            v.extend(cmp.iter().flat_map(|c| vals(&[*c])));
            v.extend(pred.iter().map(|p| p.0));
            v
        }
        Ir::Lds { addr, .. } => addr.iter().copied().collect(),
        Ir::Sts { addr, vals: vs, .. } => {
            let mut v: Vec<V> = addr.iter().copied().collect();
            v.extend(vals(vs));
            v
        }
        Ir::AtomS { addr, data, cmp, .. } => {
            let mut v: Vec<V> = addr.iter().copied().collect();
            v.extend(vals(&[*data]));
            v.extend(cmp.iter().flat_map(|c| vals(&[*c])));
            v
        }
        Ir::S2R { .. } | Ir::Bar | Ir::CCtl { .. } => vec![],
        Ir::MemBar { pred, .. } => pred.iter().map(|p| p.0).collect(),
        Ir::IMadWide { a, b, c, .. } => {
            let mut v = vec![*a];
            v.extend(vals(&[*b]));
            v.extend(c.iter().copied());
            v
        }
        Ir::PopC { src, .. } | Ir::BRev { src, .. } | Ir::IAbs { src, .. } | Ir::Flo { src, .. } => vec![*src],
        Ir::BMsk { pos, width, .. } => vec![*pos, *width],
        Ir::Su { coord, data, handle, .. } => {
            let mut v = vals(coord);
            v.extend(vals(data));
            v.push(*handle);
            v
        }
    }
}

fn defs(ir: &Ir) -> Vec<V> {
    match ir {
        Ir::Ald { dst, .. } => dst.clone(),
        Ir::Ipa { dst, .. } | Ir::PixLd { dst, .. } | Ir::MuFu { dst, .. } | Ir::FMul { dst, .. } | Ir::FAdd { dst, .. }
        | Ir::FFma { dst, .. } | Ir::FMnMx { dst, .. } | Ir::Mov { dst, .. } | Ir::IMad { dst, .. }
        | Ir::Shf { dst, .. } | Ir::ShfR { dst, .. } | Ir::Lop3 { dst, .. } | Ir::Cvt { dst, .. }
        | Ir::Shfl { dst, .. } | Ir::FSwzAdd { dst, .. } | Ir::IMulHi { dst, .. }
        | Ir::F2F16 { dst, .. } | Ir::F2FP { dst, .. } => vec![*dst],
        Ir::Emit { dst, .. } | Ir::Isberd { dst, .. } => vec![*dst],
        Ir::OutFinal { .. } => vec![],
        Ir::Ldc { dst, .. } => dst.clone(),
        Ir::Tex { dst, .. } => dst.clone(),
        Ir::SetP { dst, .. } | Ir::Sel { dst, .. } | Ir::IMnMx { dst, .. } | Ir::PLop3 { dst, .. } => vec![*dst],
        Ir::Copy { moves } => moves.iter().map(|m| m.0).collect(),
        Ir::Ast { .. } | Ir::Out { .. } | Ir::Label(_) | Ir::Bra { .. } | Ir::Kill { .. }
        | Ir::BSsy { .. } | Ir::BSync { .. } | Ir::Break { .. } | Ir::BClear { .. } | Ir::Nop => vec![],
        Ir::Ldg { dst, .. } | Ir::Lds { dst, .. } => dst.clone(),
        Ir::AtomG { dst, .. } | Ir::AtomS { dst, .. } | Ir::S2R { dst, .. } | Ir::PopC { dst, .. } | Ir::BRev { dst, .. }
        | Ir::IAbs { dst, .. } | Ir::Flo { dst, .. } | Ir::BMsk { dst, .. } => vec![*dst],
        Ir::Su { dst, .. } => dst.clone(),
        Ir::IMadWide { dst, .. } => dst.to_vec(),
        Ir::Stg { .. } | Ir::Sts { .. } | Ir::Bar | Ir::MemBar { .. } | Ir::CCtl { .. } => vec![],
    }
}

/// Where each value is last needed: its last use, or the end of the
/// last block it is live out of - so a value a loop carries, or reads
/// again round its back edge, keeps its register to the loop's end.
/// Liveness by the usual backward dataflow over the blocks the labels
/// and branches make.
///
/// And each value's holes: the stretches inside its life where it is
/// dead - neither read nor written there, nor needed after - by where
/// one begins, with where the value is needed again. A value read in an
/// else-branch only is dead through the then-branch before it; one
/// a loop's exit reads is dead through the loop's other paths. The
/// value sleeps through them, and its register is free meanwhile to
/// whatever is alive only where it is not (`Alloc::lend`, `take`).
fn last_uses(ir: &[Ir]) -> (BTreeMap<V, usize>, BTreeMap<V, usize>, BTreeMap<usize, Vec<(V, usize)>>) {
    let (last, first, runs) = lives(ir);
    (last, first, holes_of(&runs))
}

/// The holes between each value's runs, by where one begins, with where
/// the value is needed again.
fn holes_of(runs: &BTreeMap<V, Vec<(usize, usize)>>) -> BTreeMap<usize, Vec<(V, usize)>> {
    let mut holes: BTreeMap<usize, Vec<(V, usize)>> = BTreeMap::new();
    for (v, rs) in runs.iter() {
        for w in rs.windows(2) {
            if w[1].0 > w[0].1 + 1 {
                holes.entry(w[0].1 + 1).or_default().push((*v, w[1].0));
            }
        }
    }
    holes
}

/// What `last_uses` works from: where each value is last needed, where
/// its life begins, and its runs - the stretches (first and last
/// position) where it holds something, in order; between two that do
/// not touch is a hole.
#[allow(clippy::type_complexity)]
fn lives(ir: &[Ir]) -> (BTreeMap<V, usize>, BTreeMap<V, usize>, BTreeMap<V, Vec<(usize, usize)>>) {
    let (last_at, first_at, run_list) = lives_by_value(ir);
    // Into maps, a key at a time: collected, a map's sort keeps a page
    // of scratch on the stack, and the probe for it is not in the
    // driver's DLL (__chkstk).
    let mut runs: BTreeMap<V, Vec<(usize, usize)>> = BTreeMap::new();
    let (mut last, mut first) = (BTreeMap::new(), BTreeMap::new());
    for (v, rs) in run_list.into_iter().enumerate() {
        if !rs.is_empty() {
            runs.insert(v as V, rs);
        }
        if last_at[v] != usize::MAX {
            last.insert(v as V, last_at[v]);
        }
        if first_at[v] != usize::MAX {
            first.insert(v as V, first_at[v]);
        }
    }
    (last, first, runs)
}

/// `lives`, each answer a list with a place for every value: `usize::MAX`
/// for a value never read (its last need) or never written nor live
/// into a block (its beginning), no runs for one that is neither.
#[allow(clippy::type_complexity)]
fn lives_by_value(ir: &[Ir]) -> (Vec<usize>, Vec<usize>, Vec<Vec<(usize, usize)>>) {
    // Blocks: [start, end) positions, split at labels.
    let mut starts = vec![0usize];
    for (k, i) in ir.iter().enumerate() {
        if let Ir::Label(_) = i {
            if k != 0 {
                starts.push(k);
            }
        }
    }
    let n = starts.len();
    let end = |b: usize| if b + 1 < n { starts[b + 1] } else { ir.len() };
    let mut block_of_label: BTreeMap<u32, usize> = BTreeMap::new();
    for (b, st) in starts.iter().enumerate() {
        if let Some(Ir::Label(l)) = ir.get(*st) {
            block_of_label.insert(*l, b);
        }
    }
    let mut succ: Vec<Vec<usize>> = vec![Vec::new(); n];
    for b in 0..n {
        let mut falls = true;
        for i in &ir[starts[b]..end(b)] {
            if let Ir::Bra { to, cond } = i {
                if let Some(t) = block_of_label.get(to) {
                    succ[b].push(*t);
                }
                if cond.is_none() {
                    falls = false;
                }
            }
        }
        if falls && b + 1 < n {
            succ[b].push(b + 1);
        }
    }
    // Sets of values as bits, a word for every 64: a game's shader has
    // thousands of values and hundreds of blocks, and as ordered sets
    // this was most of what compiling it took once it was done again
    // for every round of relief (compile/relieve.rs).
    let mut top: V = 0;
    for i in ir {
        for v in defs(i).into_iter().chain(uses(i)) {
            top = top.max(v);
        }
    }
    let words = top as usize / 64 + 1;
    let has = |set: &[u64], v: V| set[v as usize / 64] >> (v % 64) & 1 != 0;
    let put = |set: &mut [u64], v: V| set[v as usize / 64] |= 1 << (v % 64);
    let take = |set: &mut [u64], v: V| set[v as usize / 64] &= !(1 << (v % 64));
    let each = |set: &[u64], f: &mut dyn FnMut(V)| {
        for (w, bits) in set.iter().enumerate() {
            let mut bits = *bits;
            while bits != 0 {
                f((w * 64 + bits.trailing_zeros() as usize) as V);
                bits &= bits - 1;
            }
        }
    };
    let mut gen: Vec<Vec<u64>> = vec![vec![0; words]; n];
    let mut kill: Vec<Vec<u64>> = vec![vec![0; words]; n];
    for b in 0..n {
        for i in &ir[starts[b]..end(b)] {
            for u in uses(i) {
                if !has(&kill[b], u) {
                    put(&mut gen[b], u);
                }
            }
            for d in defs(i) {
                put(&mut kill[b], d);
            }
        }
    }
    let mut live_in: Vec<Vec<u64>> = vec![vec![0; words]; n];
    let mut live_out: Vec<Vec<u64>> = vec![vec![0; words]; n];
    let mut out: Vec<u64> = vec![0; words];
    loop {
        let mut changed = false;
        for b in (0..n).rev() {
            out.fill(0);
            for s in &succ[b] {
                for (o, i) in out.iter_mut().zip(live_in[*s].iter()) {
                    *o |= *i;
                }
            }
            if out != live_out[b] {
                live_out[b].copy_from_slice(&out);
                changed = true;
            }
            for w in 0..words {
                let inn = (out[w] & !kill[b][w]) | gen[b][w];
                if inn != live_in[b][w] {
                    live_in[b][w] = inn;
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }
    // Each value's runs of positions where it holds something: read
    // there, written there, or needed after - walked back through each
    // block from what it is live out of.
    //
    // Going back, a value held at k + 1 and not at k can only be one
    // k + 1 wrote: what is live into k + 1 is live out of k, so held at
    // k too. And a run can only open where a value is read or written,
    // or at the block's end for what it is live out of. So each step
    // looks at the instruction's own values, not at everything live.
    const SHUT: usize = usize::MAX;
    let mut run_list: Vec<Vec<(usize, usize)>> = vec![Vec::new(); top as usize + 1];
    // Where each value's open run ends, and the values with one open.
    let mut open: Vec<usize> = vec![SHUT; top as usize + 1];
    let mut opened: Vec<V> = Vec::new();
    let mut live: Vec<u64> = vec![0; words];
    for b in 0..n {
        if starts[b] == end(b) {
            continue;
        }
        live.copy_from_slice(&live_out[b]);
        each(&live, &mut |v| {
            open[v as usize] = end(b) - 1;
            opened.push(v);
        });
        let mut wrote: Vec<V> = Vec::new();
        for k in (starts[b]..end(b)).rev() {
            let made = defs(&ir[k]);
            for d in &made {
                take(&mut live, *d);
            }
            let read = uses(&ir[k]);
            for u in &read {
                put(&mut live, *u);
            }
            // Held at k: live into it, or written by it.
            for v in wrote.drain(..) {
                if !has(&live, v) && !made.contains(&v) && open[v as usize] != SHUT {
                    run_list[v as usize].push((k + 1, open[v as usize]));
                    open[v as usize] = SHUT;
                }
            }
            for v in read.iter().chain(made.iter()) {
                if open[*v as usize] == SHUT {
                    open[*v as usize] = k;
                    opened.push(*v);
                }
            }
            wrote = made;
        }
        for v in opened.drain(..) {
            if open[v as usize] != SHUT {
                run_list[v as usize].push((starts[b], open[v as usize]));
                open[v as usize] = SHUT;
            }
        }
    }
    for rs in run_list.iter_mut() {
        rs.sort_unstable();
    }
    const NEVER: usize = usize::MAX;
    let mut last: Vec<usize> = vec![NEVER; top as usize + 1];
    let later = |at: &mut usize, k: usize| *at = if *at == NEVER { k } else { (*at).max(k) };
    for (k, i) in ir.iter().enumerate() {
        for u in uses(i) {
            later(&mut last[u as usize], k);
        }
    }
    for b in 0..n {
        each(&live_out[b], &mut |v| later(&mut last[v as usize], end(b).saturating_sub(1)));
    }
    // Where each value's life begins: its first definition, or the start
    // of the first block it is live into - earlier, for a variable
    // first stored inside a loop but read after it.
    let mut first: Vec<usize> = vec![NEVER; top as usize + 1];
    for (k, i) in ir.iter().enumerate() {
        for d in defs(i) {
            if first[d as usize] == NEVER {
                first[d as usize] = k;
            }
        }
    }
    for b in 0..n {
        each(&live_in[b], &mut |v| first[v as usize] = first[v as usize].min(starts[b]));
    }
    (last, first, run_list)
}

/// Operations whose results nothing reads, removed - repeatedly, since
/// removing one can leave another unread. Stores and outputs stay; a
/// copy loses the moves into values nothing reads (a variable written
/// and never read, a call's argument the callee only passed on).
/// A pure instruction's identity: the instruction with its destinations
/// blanked, as text - two with the same key compute the same thing from
/// the same values. None for anything that reads memory that can change,
/// depends on its neighbours (shuffles, derivatives), has effects, or is
/// control flow. Nor for a comparison (SETP, PLOP3): there are seven
/// predicates, and one kept for a later use holds one of them the whole
/// way - a run-time-indexed local array ran out (its compares are cheap
/// to make again).
fn pure_key(i: &Ir) -> Option<String> {
    if !is_pure(i) {
        return None;
    }
    let mut c = i.clone();
    match &mut c {
        Ir::MuFu { dst, .. } | Ir::FMnMx { dst, .. } | Ir::Mov { dst, .. } | Ir::FMul { dst, .. }
        | Ir::FAdd { dst, .. } | Ir::FFma { dst, .. } | Ir::IMad { dst, .. } | Ir::Shf { dst, .. }
        | Ir::ShfR { dst, .. } | Ir::Lop3 { dst, .. } | Ir::Cvt { dst, .. } | Ir::IMulHi { dst, .. }
        | Ir::F2F16 { dst, .. } | Ir::F2FP { dst, .. } | Ir::Sel { dst, .. }
        | Ir::IMnMx { dst, .. } | Ir::PopC { dst, .. } | Ir::BRev { dst, .. }
        | Ir::IAbs { dst, .. } | Ir::Flo { dst, .. } | Ir::BMsk { dst, .. } => *dst = 0,
        Ir::IMadWide { dst, .. } => *dst = [0, 0],
        // Constant buffers are read-only to a shader: the same word at
        // the same place is the same value anywhere in a block.
        Ir::Ldc { dst, .. } => dst.iter_mut().for_each(|d| *d = 0),
        _ => return None,
    }
    Some(format!("{c:?}"))
}

/// Whether an operation is one `pure_key` has a key for.
fn is_pure(i: &Ir) -> bool {
    matches!(i, Ir::MuFu { .. } | Ir::FMnMx { .. } | Ir::Mov { .. } | Ir::FMul { .. } | Ir::FAdd { .. }
        | Ir::FFma { .. } | Ir::IMad { .. } | Ir::Shf { .. } | Ir::ShfR { .. } | Ir::Lop3 { .. } | Ir::Cvt { .. }
        | Ir::IMulHi { .. } | Ir::F2F16 { .. } | Ir::F2FP { .. } | Ir::Sel { .. } | Ir::IMnMx { .. }
        | Ir::PopC { .. } | Ir::BRev { .. } | Ir::IAbs { .. } | Ir::Flo { .. } | Ir::BMsk { .. }
        | Ir::IMadWide { .. } | Ir::Ldc { .. })
}

/// Local value numbering: within a block, an instruction that computes
/// exactly what an earlier one did, from the same values, goes, and its
/// results are read from the earlier one's. HDRP's lighting grid read
/// one storage buffer's descriptor 121 times - its address and its size
/// for every field of every light - and redid the address arithmetic and
/// the bounds clamp each time: 473 LDCs, 83 distinct (2026-12-27).
///
/// Only where every value involved has one definition (a copy's
/// destination is defined on each edge into a block, so it is never
/// trusted), and only within a block: what a block starts with is not
/// known to dominate what follows a label.
fn value_numbering(ir: &mut Vec<Ir>) {
    let mut times: BTreeMap<V, u32> = BTreeMap::new();
    for i in ir.iter() {
        for d in defs(i) {
            *times.entry(d).or_insert(0) += 1;
        }
    }
    let once = |v: &V| times.get(v) == Some(&1);
    let mut rename: BTreeMap<V, V> = BTreeMap::new();
    let mut seen: BTreeMap<String, Vec<V>> = BTreeMap::new();
    let mut keep = vec![true; ir.len()];
    for (k, i) in ir.iter_mut().enumerate() {
        if !rename.is_empty() {
            let r = &rename;
            rename_uses(i, &|v| r.get(&v).copied().unwrap_or(v));
        }
        let edge = matches!(i, Ir::Label(_) | Ir::Bra { .. } | Ir::Kill { .. } | Ir::BSsy { .. } | Ir::BSync { .. }
                               | Ir::Break { .. } | Ir::BClear { .. } | Ir::Bar);
        if edge {
            seen.clear();
            continue;
        }
        let Some(key) = pure_key(i) else { continue };
        let made = defs(i);
        if !(made.iter().all(once) && uses(i).iter().all(once)) {
            continue;
        }
        match seen.get(&key) {
            Some(before) => {
                for (now, was) in made.iter().zip(before.iter()) {
                    rename.insert(*now, *was);
                }
                keep[k] = false;
            }
            None => {
                seen.insert(key, made);
            }
        }
    }
    let mut k = 0;
    ir.retain(|_| {
        k += 1;
        keep[k - 1]
    });
}

/// Each LDC moved up its block as far as its operands allow - to just
/// after the last instruction there that defines one, or the block's
/// start - so the constant cache's latency passes under other work
/// instead of stalling the warp: in HDRP's lighting grid 106 of 179 LDCs
/// were read by the very next instruction (2026-12-27). A constant read
/// cannot fault, so running one earlier on a path that branches away
/// is harmless. Blocks begin at labels; the moved LDCs keep their order.
/// No further than `HOIST_REACH` instructions: about the cache's latency,
/// and no more - moved to a block's top, the loads' results lived longer
/// and 24 shaders of HDRPTest's and M&M's needed more registers.
const HOIST_REACH: usize = 12;

fn hoist_constant_loads(ir: &mut Vec<Ir>) {
    let mut out: Vec<Ir> = Vec::with_capacity(ir.len());
    // Where the current block's instructions begin in `out`.
    let mut start = 0usize;
    for i in core::mem::take(ir) {
        if matches!(i, Ir::Label(_)) {
            out.push(i);
            start = out.len();
            continue;
        }
        if let Ir::Ldc { .. } = &i {
            let need = uses(&i);
            // Past the last instruction of this block that defines an
            // operand, or that uses or defines what this one defines.
            let made = defs(&i);
            let floor = start.max(out.len().saturating_sub(HOIST_REACH));
            let mut at = floor;
            for k in (floor..out.len()).rev() {
                let d = defs(&out[k]);
                let u = uses(&out[k]);
                if d.iter().any(|v| need.contains(v) || made.contains(v)) || u.iter().any(|v| made.contains(v))
                    || matches!(out[k], Ir::Ldc { .. })
                {
                    at = k + 1;
                    break;
                }
            }
            out.insert(at, i);
            continue;
        }
        out.push(i);
    }
    *ir = out;
}

/// The most instructions one rematerialized value may take to make.
const REMAT_SIZE: usize = 4;

/// Values made only from constant buffer words read at a fixed offset
/// and immediates, through pure instructions, made again in each block
/// that uses them instead of held in a register from where they were
/// first made: computable anywhere, they need not live across a loop.
/// The words made again are mostly folded into the instructions that
/// read them (`fold_constants`, after this), so the remaking is mostly
/// free. HDRP's lighting grid held 28 such values across its loop, of
/// 153 live at its peak (2026-12-27).
///
/// Once per block a value is used in, at its first use there; only a
/// value with one definition, made by at most `REMAT_SIZE` instructions.
fn rematerialize(ir: &mut Vec<Ir>) {
    let mut times: BTreeMap<V, u32> = BTreeMap::new();
    let mut top: V = 0;
    for i in ir.iter() {
        for d in defs(i) {
            *times.entry(d).or_insert(0) += 1;
            top = top.max(d);
        }
        for u in uses(i) {
            top = top.max(u);
        }
    }
    // Each rematerializable value: the instruction that makes it, and
    // how many instructions making it again takes.
    let mut making: BTreeMap<V, (usize, usize)> = BTreeMap::new();
    let mut block = vec![0usize; ir.len()];
    let mut b = 0;
    for (k, i) in ir.iter().enumerate() {
        if matches!(i, Ir::Label(_)) {
            b += 1;
        }
        block[k] = b;
        let base = matches!(i, Ir::Ldc { index: None, .. });
        let size = if base {
            Some(1)
        } else if pure_key(i).is_some() && !matches!(i, Ir::Mov { .. }) {
            uses(i).iter().try_fold(1usize, |n, u| making.get(u).map(|&(_, s)| n + s))
        } else {
            None
        };
        let Some(size) = size.filter(|s| *s <= REMAT_SIZE) else { continue };
        for d in defs(i) {
            if times.get(&d) == Some(&1) {
                making.insert(d, (k, size));
            }
        }
    }
    if making.is_empty() {
        return;
    }
    let mut out: Vec<Ir> = Vec::with_capacity(ir.len());
    // (block, original value) -> the value made again in that block.
    let mut made: BTreeMap<(usize, V), V> = BTreeMap::new();
    fn again(v: V, here: usize, ir: &[Ir], making: &BTreeMap<V, (usize, usize)>,
             made: &mut BTreeMap<(usize, V), V>, top: &mut V, out: &mut Vec<Ir>) -> V {
        if let Some(&w) = made.get(&(here, v)) {
            return w;
        }
        let (at, _) = making[&v];
        let mut c = ir[at].clone();
        // Its operands made again first, then it, with fresh results.
        let operands: Vec<V> = uses(&c);
        let mut map: BTreeMap<V, V> = BTreeMap::new();
        for u in operands {
            if making.contains_key(&u) {
                let w = again(u, here, ir, making, made, top, out);
                map.insert(u, w);
            }
        }
        rename_uses(&mut c, &|x| map.get(&x).copied().unwrap_or(x));
        let olds = defs(&ir[at]);
        let mut fresh: Vec<V> = Vec::new();
        for _ in &olds {
            *top += 1;
            fresh.push(*top);
        }
        rename_defs(&mut c, &fresh);
        for (o, n) in olds.iter().zip(fresh.iter()) {
            made.insert((here, *o), *n);
        }
        out.push(c);
        made[&(here, v)]
    }
    for (k, i) in ir.iter().enumerate() {
        let here = block[k];
        let mut map: BTreeMap<V, V> = BTreeMap::new();
        for u in uses(i) {
            if let Some(&(at, _)) = making.get(&u) {
                if block[at] != here {
                    let w = again(u, here, ir, &making, &mut made, &mut top, &mut out);
                    map.insert(u, w);
                }
            }
        }
        let mut i = i.clone();
        if !map.is_empty() {
            rename_uses(&mut i, &|x| map.get(&x).copied().unwrap_or(x));
        }
        out.push(i);
    }
    *ir = out;
}

/// An instruction's results renamed, in `defs` order, to `to`. Only for
/// what `pure_key` takes and LDC - what rematerializing makes again -
/// and what relieving makes again besides (compile/relieve.rs): a load
/// from memory, its bounds check, a system register.
fn rename_defs(ir: &mut Ir, to: &[V]) {
    match ir {
        Ir::SetP { dst, .. } | Ir::S2R { dst, .. } => *dst = to[0],
        Ir::Ldg { dst, .. } => {
            let n = dst.len();
            dst.copy_from_slice(&to[..n]);
        }
        Ir::MuFu { dst, .. } | Ir::FMnMx { dst, .. } | Ir::Mov { dst, .. } | Ir::FMul { dst, .. }
        | Ir::FAdd { dst, .. } | Ir::FFma { dst, .. } | Ir::IMad { dst, .. } | Ir::Shf { dst, .. }
        | Ir::ShfR { dst, .. } | Ir::Lop3 { dst, .. } | Ir::Cvt { dst, .. } | Ir::IMulHi { dst, .. }
        | Ir::F2F16 { dst, .. } | Ir::F2FP { dst, .. } | Ir::Sel { dst, .. } | Ir::IMnMx { dst, .. }
        | Ir::PopC { dst, .. } | Ir::BRev { dst, .. } | Ir::IAbs { dst, .. } | Ir::Flo { dst, .. }
        | Ir::BMsk { dst, .. } => *dst = to[0],
        Ir::IMadWide { dst, .. } => *dst = [to[0], to[1]],
        Ir::Ldc { dst, .. } => {
            let n = dst.len();
            dst.copy_from_slice(&to[..n]);
        }
        _ => unreachable!("made again only what pure_key, LDC and again_able cover"),
    }
}

/// Constant buffer words read at a fixed offset, folded into the float
/// arithmetic that uses them: FADD's and FMUL's second source, FFMA's
/// second or third - commutative where an operand must move to make room
/// - as the instruction's own c[bank][offset] operand (`Src::Cb`). The
/// load and the register it held go (`drop_dead` takes an LDC nothing
/// reads any more). NVIDIA's compiler reads every constant this way; we
/// loaded each with an LDC and held it in a register for as long as it
/// was used, which across HDRP's lighting loop was dozens of registers
/// of 161 (2026-12-27).
///
/// Only a word a single definition makes (an LDC's, never a copy's), at
/// an offset under 32 KiB - the operand's offset field is signed - and
/// only into an instruction whose other sources are registers: one
/// immediate or constant an instruction.
fn fold_constants(ir: &mut Vec<Ir>) {
    let mut times: BTreeMap<V, u32> = BTreeMap::new();
    for i in ir.iter() {
        for d in defs(i) {
            *times.entry(d).or_insert(0) += 1;
        }
    }
    let mut words: BTreeMap<V, (u8, u16)> = BTreeMap::new();
    for i in ir.iter() {
        if let Ir::Ldc { dst, cb, offset, mem: Mem::B32 | Mem::B64, index: None } = i {
            for (k, d) in dst.iter().enumerate() {
                let Some(at) = offset.checked_add(4 * k as u16).filter(|a| *a < 0x8000) else { continue };
                if times.get(d) == Some(&1) {
                    words.insert(*d, (*cb, at));
                }
            }
        }
    }
    if words.is_empty() {
        return;
    }
    let constant = |v: Val| -> Option<Val> {
        match v {
            Val::V(x) => words.get(&x).map(|&(cb, offset)| Val::C { cb, offset, neg: false }),
            Val::N(x) => words.get(&x).map(|&(cb, offset)| Val::C { cb, offset, neg: true }),
            _ => None,
        }
    };
    let reg = |v: &Val| matches!(v, Val::V(_) | Val::N(_));
    for i in ir.iter_mut() {
        match i {
            Ir::FMul { a, b, .. } | Ir::FAdd { a, b, .. } => {
                if !(reg(a) && reg(b)) {
                    continue;
                }
                if let Some(c) = constant(*b) {
                    *b = c;
                } else if let Some(c) = constant(*a) {
                    *a = *b;
                    *b = c;
                }
            }
            Ir::FFma { a, b, c, .. } => {
                if !(reg(a) && reg(b) && reg(c)) {
                    continue;
                }
                if let Some(k) = constant(*c) {
                    *c = k;
                } else if let Some(k) = constant(*b) {
                    *b = k;
                } else if let Some(k) = constant(*a) {
                    *a = *b;
                    *b = k;
                }
            }
            _ => {}
        }
    }
}

fn drop_dead(ir: &mut Vec<Ir>) {
    // By how many operations read each value, counted once and kept as
    // operations go: the set of everything read, made afresh for every
    // pass, was a tenth of a game shader's compile once relieving
    // (compile/relieve.rs) ran this after each of its rounds.
    let mut top: V = 0;
    for i in ir.iter() {
        for v in defs(i).into_iter().chain(uses(i)) {
            top = top.max(v);
        }
    }
    let mut reads = vec![0u32; top as usize + 1];
    for i in ir.iter() {
        for u in uses(i) {
            reads[u as usize] += 1;
        }
    }
    let mut gone = vec![false; ir.len()];
    loop {
        let mut changed = false;
        // From the end: what reads a value mostly follows what makes it,
        // so one pass takes a whole chain.
        for k in (0..ir.len()).rev() {
            if gone[k] {
                continue;
            }
            match &mut ir[k] {
                Ir::Copy { moves } => {
                    let n = moves.len();
                    moves.retain(|(d, s)| {
                        if reads[*d as usize] > 0 {
                            return true;
                        }
                        if let Val::V(x) | Val::N(x) = s {
                            reads[*x as usize] -= 1;
                        }
                        false
                    });
                    changed |= moves.len() != n;
                    gone[k] = moves.is_empty();
                }
                Ir::Ast { .. } | Ir::Out { .. } | Ir::Label(_) | Ir::Bra { .. } | Ir::Kill { .. }
                | Ir::BSsy { .. } | Ir::BSync { .. } | Ir::Break { .. } | Ir::BClear { .. } | Ir::Nop => {}
                // A geometry shader's emits and its last OUT.
                Ir::Emit { .. } | Ir::OutFinal { .. } => {}
                // Memory writes and barriers do something whether or not
                // their result is read.
                Ir::Stg { .. } | Ir::Sts { .. } | Ir::AtomG { .. } | Ir::AtomS { .. } | Ir::Bar
                | Ir::MemBar { .. } | Ir::CCtl { .. } => {}
                Ir::Su { op: SuOp::St { .. } | SuOp::Atom { .. }, .. } => {}
                other => {
                    if !defs(other).iter().any(|v| reads[*v as usize] > 0) {
                        for u in uses(other) {
                            reads[u as usize] -= 1;
                        }
                        gone[k] = true;
                        changed = true;
                    }
                }
            }
        }
        if !changed {
            break;
        }
    }
    let mut k = 0;
    ir.retain(|_| {
        k += 1;
        !gone[k - 1]
    });
}

/// Every value an operation reads, renamed by `f`.
fn rename_uses(ir: &mut Ir, f: &dyn Fn(V) -> V) {
    let val = |v: &mut Val| match v {
        Val::V(x) | Val::N(x) => *x = f(*x),
        Val::Imm(_) | Val::C { .. } => {}
    };
    match ir {
        Ir::Ald { vtx, .. } => { if let Some(x) = vtx { *x = f(*x) } }
        Ir::Ipa { offset, .. } => { if let Some(x) = offset { *x = f(*x) } }
        Ir::PixLd { .. } | Ir::Label(_) | Ir::BSsy { .. } | Ir::BSync { .. } | Ir::Break { .. }
        | Ir::BClear { .. } | Ir::Nop => {}
        Ir::Emit { handle, .. } | Ir::OutFinal { handle } => *handle = f(*handle),
        Ir::Isberd { src, .. } => *src = f(*src),
        Ir::MuFu { src, .. } | Ir::Mov { src, .. } => val(src),
        Ir::FMul { a, b, .. } | Ir::FAdd { a, b, .. } | Ir::FMnMx { a, b, .. } | Ir::SetP { a, b, .. }
        | Ir::IMnMx { a, b, .. } => { val(a); val(b); }
        Ir::FFma { a, b, c, .. } | Ir::IMad { a, b, c, .. } => { val(a); val(b); val(c); }
        Ir::Ldc { index, .. } => { if let Some(i) = index { val(i) } }
        Ir::Shf { x, .. } => *x = f(*x),
        Ir::ShfR { x, by, .. } => { *x = f(*x); *by = f(*by); }
        Ir::Lop3 { a, b, c, .. } => { *a = f(*a); val(b); val(c); }
        Ir::Cvt { src, .. } | Ir::F2F16 { src, .. } => *src = f(*src),
        Ir::F2FP { a, b, .. } => { *a = f(*a); val(b); }
        Ir::Shfl { src, .. } => *src = f(*src),
        Ir::FSwzAdd { a, b, .. } => { *a = f(*a); *b = f(*b); }
        Ir::IMulHi { a, b, .. } => { *a = f(*a); val(b); }
        Ir::Ast { vals, vtx, .. } => {
            for v in vals { val(v) }
            if let Some(x) = vtx { *x = f(*x) }
        }
        Ir::Out { vals } => { for (_, v) in vals { val(v) } }
        Ir::Tex { src0, src1, .. } => {
            for c in src0 { val(c) }
            for c in src1 { val(c) }
        }
        Ir::Bra { cond, .. } | Ir::Kill { cond } => { if let Some(c) = cond { c.0 = f(c.0) } }
        Ir::Sel { cond, a, b, .. } => { cond.0 = f(cond.0); val(a); val(b); }
        Ir::PLop3 { a, b, .. } => { *a = f(*a); *b = f(*b); }
        Ir::Copy { moves } => { for (_, v) in moves { val(v) } }
        Ir::Ldg { addr, pred, .. } => {
            for a in addr.iter_mut() { *a = f(*a) }
            if let Some(p) = pred { p.0 = f(p.0) }
        }
        Ir::Stg { addr, vals, pred, .. } => {
            for a in addr.iter_mut() { *a = f(*a) }
            for v in vals { val(v) }
            if let Some(p) = pred { p.0 = f(p.0) }
        }
        Ir::AtomG { addr, data, cmp, pred, .. } => {
            for a in addr.iter_mut() { *a = f(*a) }
            val(data);
            if let Some(c) = cmp { val(c) }
            if let Some(p) = pred { p.0 = f(p.0) }
        }
        Ir::Lds { addr, .. } => { if let Some(a) = addr { *a = f(*a) } }
        Ir::Sts { addr, vals, .. } => {
            if let Some(a) = addr { *a = f(*a) }
            for v in vals { val(v) }
        }
        Ir::AtomS { addr, data, cmp, .. } => {
            if let Some(a) = addr { *a = f(*a) }
            val(data);
            if let Some(c) = cmp { val(c) }
        }
        Ir::S2R { .. } | Ir::Bar | Ir::CCtl { .. } => {}
        Ir::MemBar { pred, .. } => { if let Some(p) = pred { p.0 = f(p.0) } }
        Ir::IMadWide { a, b, c, .. } => {
            *a = f(*a);
            val(b);
            for x in c.iter_mut() { *x = f(*x) }
        }
        Ir::PopC { src, .. } | Ir::BRev { src, .. } | Ir::IAbs { src, .. } | Ir::Flo { src, .. } => *src = f(*src),
        Ir::BMsk { pos, width, .. } => { *pos = f(*pos); *width = f(*width); }
        Ir::Su { coord, data, handle, .. } => {
            for c in coord { val(c) }
            for d in data { val(d) }
            *handle = f(*handle);
        }
    }
}

/// Code with no branch left, made single-assignment: in one block a
/// variable's writes simply follow one another, so each write can be a
/// value of its own and each read the latest - after which the copies
/// between them are copies of values that never change, for
/// `propagate_copies` to remove.
fn straight_line_ssa(ir: &mut [Ir]) {
    if ir.iter().any(|i| matches!(i, Ir::Label(_) | Ir::Bra { .. } | Ir::BSsy { .. })) {
        return;
    }
    let mut ndefs: BTreeMap<V, u32> = BTreeMap::new();
    let mut next = 0;
    for i in ir.iter() {
        for v in defs(i).into_iter().chain(uses(i)) {
            next = next.max(v);
        }
        for d in defs(i) {
            *ndefs.entry(d).or_insert(0) += 1;
        }
    }
    let mut now: BTreeMap<V, V> = BTreeMap::new();
    for i in ir.iter_mut() {
        rename_uses(i, &|v| now.get(&v).copied().unwrap_or(v));
        if let Ir::Copy { moves } = i {
            for (d, _) in moves.iter_mut() {
                if ndefs.get(d).copied().unwrap_or(0) > 1 {
                    next += 1;
                    now.insert(*d, next);
                    *d = next;
                }
            }
        }
    }
}

/// Copies removed where what reads the copy can read its source
/// instead: lowering makes many - a load of a variable is a copy, so are
/// a call's arguments and its return - and each is a register move.
///
/// The copy and everything that reads it must be in one basic block,
/// the reads after the copy, and the source defined once and not again
/// between the copy and the last read. One definition is not enough by
/// itself: in a loop it runs every time round, so a copy made on one
/// iteration and read after the loop holds that iteration's value while
/// the source holds the last one's. Within a block nothing runs twice.
/// The copy must also be its value's only definition: a variable
/// written in several places is not one value. Repeated until nothing
/// changes, so chains of copies go too.
fn propagate_copies(ir: &mut Vec<Ir>) {
    loop {
        let mut block = Vec::new();
        let mut b = 0usize;
        for i in ir.iter() {
            if let Ir::Label(_) = i {
                b += 1;
            }
            block.push(b);
        }
        let mut ndefs: BTreeMap<V, u32> = BTreeMap::new();
        let mut def_at: BTreeMap<V, usize> = BTreeMap::new();
        let mut used_at: BTreeMap<V, Vec<usize>> = BTreeMap::new();
        for (k, i) in ir.iter().enumerate() {
            for d in defs(i) {
                *ndefs.entry(d).or_insert(0) += 1;
                def_at.insert(d, k);
            }
            for u in uses(i) {
                used_at.entry(u).or_default().push(k);
            }
        }
        let single = |v: V| ndefs.get(&v).copied() == Some(1);
        let ok = |d: V, x: V, at: usize| -> bool {
            if !single(d) || !single(x) {
                return false;
            }
            let reads = used_at.get(&d).map(|v| v.as_slice()).unwrap_or(&[]);
            let last = reads.iter().copied().max().unwrap_or(at);
            reads.iter().all(|u| *u > at && block[*u] == block[at])
                && !matches!(def_at.get(&x), Some(dx) if *dx > at && *dx <= last)
        };
        let mut to: BTreeMap<V, V> = BTreeMap::new();
        for (k, i) in ir.iter().enumerate() {
            match i {
                Ir::Mov { dst, src: Val::V(x) } if ok(*dst, *x, k) => { to.insert(*dst, *x); }
                Ir::Copy { moves } => {
                    for (d, s) in moves {
                        if let Val::V(x) = s {
                            if ok(*d, *x, k) {
                                to.insert(*d, *x);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        // One step at a time: a copy's source that is itself a copy
        // removed here is renamed to its source on the next round, when
        // the conditions are checked again against the new reads.
        let to: BTreeMap<V, V> = {
            let mut one: BTreeMap<V, V> = BTreeMap::new();
            for (d, x) in &to {
                if !to.contains_key(x) {
                    one.insert(*d, *x);
                }
            }
            one
        };
        if to.is_empty() {
            return;
        }
        for i in ir.iter_mut() {
            rename_uses(i, &|v| to.get(&v).copied().unwrap_or(v));
        }
        ir.retain(|i| !matches!(i, Ir::Mov { dst, .. } if to.contains_key(dst)));
        for i in ir.iter_mut() {
            if let Ir::Copy { moves } = i {
                moves.retain(|(d, _)| !to.contains_key(d));
            }
        }
        ir.retain(|i| !matches!(i, Ir::Copy { moves } if moves.is_empty()));
    }
}

/// Values read but never written anywhere - a part of a local that no
/// path writes, read anyway (undefined in SPIR-V) - given a definition,
/// zero, before anything runs: the allocator needs one, and a definition
/// at the place of the first write would rerun round a loop and wipe
/// what earlier iterations wrote.
fn define_undefined(ir: &mut Vec<Ir>) {
    let mut defined: BTreeSet<V> = BTreeSet::new();
    for i in ir.iter() {
        defined.extend(defs(i));
    }
    let mut moves: Vec<(V, Val)> = Vec::new();
    for i in ir.iter() {
        for u in uses(i) {
            if !defined.contains(&u) && !moves.iter().any(|m| m.0 == u) {
                moves.push((u, Val::Imm(0)));
            }
        }
    }
    if !moves.is_empty() {
        ir.insert(0, Ir::Copy { moves });
    }
}

/// A sample may skip helper invocations unless its result reaches the
/// coordinates of a later implicit-LOD sample, whose derivatives the
/// helpers exist to provide.
fn mark_nodep(ir: &mut [Ir]) {
    // With branches a result can reach an earlier sample round a loop:
    // every sample keeps its helpers then (the safe answer).
    if ir.iter().any(|i| matches!(i, Ir::Label(_))) {
        for i in ir.iter_mut() {
            if let Ir::Tex { nodep, .. } = i {
                *nodep = false;
            }
        }
        return;
    }
    for i in 0..ir.len() {
        let Ir::Tex { dst, .. } = &ir[i] else { continue };
        let mut tainted: BTreeSet<V> = BTreeSet::new();
        for v in dst {
            tainted.insert(*v);
        }
        let mut needed = false;
        for later in &ir[i + 1..] {
            if !uses(later).iter().any(|v| tainted.contains(v)) {
                continue;
            }
            // A later implicit-LOD sample, or a derivative: either reads
            // the helper lanes' values.
            if matches!(later, Ir::Tex { .. } | Ir::Shfl { .. } | Ir::FSwzAdd { .. }) {
                needed = true;
                break;
            }
            tainted.extend(defs(later));
        }
        if let Ir::Tex { nodep, .. } = &mut ir[i] {
            *nodep = !needed;
        }
    }
}

impl Alloc {
    /// The lowest free run of `n` registers, aligned to `n` rounded up
    /// to a power of two - a vector operand of the hardware's must be.
    /// Values moved into a fresh aligned run of registers - a texture
    /// instruction's source vector - noted in `temps`; RZ for none.
    fn vector(&mut self, v: &[Val], temps: &mut Vec<u8>) -> Result<u8, String> {
        if v.is_empty() {
            return Ok(255);
        }
        let base = self.take(v.len())?;
        for (k, x) in v.iter().enumerate() {
            let src = self.src(*x);
            self.out.push(Op::Mov { dst: base + k as u8, src });
            temps.push(base + k as u8);
        }
        Ok(base)
    }

    fn take(&mut self, n: usize) -> Result<u8, String> {
        // A value a copy will hand to a sleeping phi goes into the
        // phi's own register, when nothing else asleep there is in its
        // way: then the copy is no move, and the two are one register.
        if let (1, Some((_, d))) = (n, self.hands) {
            if let Some(&r) = self.reg.get(&d) {
                let r = r as usize;
                if !self.used[r] && self.asleep[r].contains(&d) && !self.asleep[r].iter().any(|w| self.clashes(*w)) {
                    self.used[r] = true;
                    self.taken.push((self.now, r as u8));
                    return Ok(r as u8);
                }
            }
        }
        let align = n.next_power_of_two();
        'base: for base in (0..=(255 - n)).step_by(align) {
            for r in base..base + n {
                if self.used[r] || self.asleep[r].iter().any(|w| self.clashes(*w)) {
                    continue 'base;
                }
            }
            for r in base..base + n {
                self.used[r] = true;
                self.taken.push((self.now, r as u8));
            }
            if (base + n - 1) as u8 > self.highest {
                self.highest = (base + n - 1) as u8;
                self.highest_at = self.now;
            }
            return Ok(base as u8);
        }
        Err("out of registers".into())
    }

    /// Whether sleeping value `w` is alive anywhere what is being given
    /// registers now is (`need`): both lists in order. But for one
    /// position: where the value being given a register ends in a copy
    /// into `w`, which wakes there (`hands`) - the copy is then from
    /// the register to itself.
    fn clashes(&self, w: V) -> bool {
        let Some(theirs) = self.runs.get(&w) else { return false };
        let handed = self.hands.filter(|f| f.1 == w).map(|f| f.0);
        let (mut a, mut b) = (0, 0);
        while a < theirs.len() && b < self.need.len() {
            if theirs[a].1 < self.need[b].0 {
                a += 1;
            } else if self.need[b].1 < theirs[a].0 {
                b += 1;
            } else if handed.is_some_and(|p| theirs[a].0 == p && self.need[b].1 == p) {
                b += 1;
            } else {
                return true;
            }
        }
        false
    }

    /// `need` for values `vs` taking registers at `at`: their runs, or
    /// for one with none (nothing reads it) the position itself.
    fn needing(&mut self, at: usize, vs: &[V]) {
        self.need.clear();
        self.need.push((at, at));
        for v in vs {
            if let Some(r) = self.runs.get(v) {
                self.need.extend(r.iter().copied().filter(|x| x.1 >= at));
            }
        }
        self.need.sort_unstable();
    }

    /// At `at`: the values whose holes begin here go to sleep, their
    /// registers free until they wake to whatever is alive only while
    /// they are not; and the values that wake here have their registers
    /// again - nothing may still hold one. In that order: what slept
    /// through a hole that ends here and what lived only in it can be
    /// the same register's.
    fn lend(&mut self, at: usize) -> Result<(), String> {
        if let Some(going) = self.holes.get(&at) {
            for &(v, wake) in going {
                let Some(&r) = self.reg.get(&v) else { continue };
                let r = r as usize;
                if self.freed.contains(&v) || !self.used[r] || self.asleep[r].contains(&v) {
                    continue;
                }
                self.used[r] = false;
                self.asleep[r].push(v);
                self.waking.push(Reverse((wake, v)));
            }
        }
        while let Some(&Reverse((wake, v))) = self.waking.peek() {
            if wake > at {
                break;
            }
            self.waking.pop();
            let Some(&r) = self.reg.get(&v) else { continue };
            let r = r as usize;
            // Still asleep there: not given back meanwhile.
            let Some(k) = self.asleep[r].iter().position(|x| *x == v) else { continue };
            self.asleep[r].swap_remove(k);
            if self.used[r] {
                // Held by the value the copy here hands to it, which
                // was put there for that (`take`): the register is the
                // waker's from here, with that value in it.
                match self.fed_by.get(&(at, v)).copied() {
                    Some(x) if self.reg.get(&x) == Some(&(r as u8)) && !self.freed.contains(&x) => {
                        self.freed.insert(x);
                    }
                    _ => return Err(alloc::format!("R{r} of sleeping value {v} is held when it wakes at {at}")),
                }
            }
            self.used[r] = true;
        }
        Ok(())
    }

    fn release_dead(&mut self, at: usize, vs: &[V]) {
        for v in vs {
            if self.last_use.get(v).copied().unwrap_or(0) <= at {
                self.free(*v);
            }
        }
    }

    /// A value's register (or predicate) given back, once.
    fn free(&mut self, v: V) {
        if !self.freed.insert(v) {
            return;
        }
        if let Some(&r) = self.reg.get(&v) {
            let r = r as usize;
            // Asleep, the register is not its own to give up now:
            // whatever holds it meanwhile keeps it.
            match self.asleep[r].iter().position(|x| *x == v) {
                Some(k) => { self.asleep[r].swap_remove(k); }
                None => self.used[r] = false,
            }
        }
        if let Some(p) = self.preg.get(&v) {
            self.pused[*p as usize] = false;
        }
    }

    /// Every value whose life ended before `at` given back - including
    /// those whose last need was a block end, not a read.
    fn sweep(&mut self, at: usize) {
        while let Some(&Reverse((last, v))) = self.expiry.peek() {
            if last >= at {
                break;
            }
            self.expiry.pop();
            self.free(v);
        }
    }

    /// A value's register, noted for `sweep`.
    fn assign(&mut self, v: V, r: u8) {
        self.reg.insert(v, r);
        self.expiry.push(Reverse((self.last_use.get(&v).copied().unwrap_or(0), v)));
    }

    /// A value's predicate, noted for `sweep`.
    fn assign_pred(&mut self, v: V, p: u8) {
        self.preg.insert(v, p);
        self.expiry.push(Reverse((self.last_use.get(&v).copied().unwrap_or(0), v)));
    }

    /// A parallel move into fixed registers: a move goes once no other
    /// pending move still reads its target; a cycle is broken through a
    /// spare register, given back after. `keep` are registers a spare
    /// must not be.
    fn parallel(&mut self, moves: Vec<(u8, Src)>, keep: &[u8]) -> Result<(), String> {
        let reads = |s: Src, t: u8| matches!(s, Src::R(x) | Src::Neg(x) if x == t);
        let mut pending: Vec<(u8, Src)> = moves.into_iter()
            .filter(|(t, s)| *s != Src::R(*t))
            .collect();
        let mut temps = Vec::new();
        while !pending.is_empty() {
            let free = (0..pending.len()).find(|&i| {
                let t = pending[i].0;
                !pending.iter().enumerate().any(|(j, p)| j != i && reads(p.1, t))
            });
            match free {
                Some(i) => {
                    let (t, s) = pending.remove(i);
                    self.out.push(Op::Mov { dst: t, src: s });
                }
                None => {
                    let t = pending[0].0;
                    let tmp = (0..255u8).find(|q| !self.used[*q as usize] && !keep.contains(q))
                        .ok_or("out of registers")?;
                    self.used[tmp as usize] = true;
                    self.taken.push((self.now, tmp));
                    temps.push(tmp);
                    self.highest = self.highest.max(tmp);
                    self.out.push(Op::Mov { dst: tmp, src: Src::R(t) });
                    for p in pending.iter_mut() {
                        p.1 = match p.1 {
                            Src::R(x) if x == t => Src::R(tmp),
                            Src::Neg(x) if x == t => Src::Neg(tmp),
                            s => s,
                        };
                    }
                }
            }
        }
        for t in temps {
            self.used[t as usize] = false;
        }
        Ok(())
    }

    fn pred_reg(&self, v: V) -> u8 {
        self.preg[&v]
    }

    fn src(&self, v: Val) -> Src {
        match v {
            Val::Imm(0) => Src::Zero,
            Val::Imm(bits) => Src::Imm(bits),
            Val::V(x) => Src::R(self.reg[&x]),
            Val::N(x) => Src::Neg(self.reg[&x]),
            Val::C { cb, offset, neg } => Src::Cb { bank: cb, offset, neg },
        }
    }

    fn mov(&mut self, dst: u8, v: Val) {
        if let Val::V(x) = v {
            if self.reg[&x] == dst {
                return;
            }
        }
        let src = self.src(v);
        self.out.push(Op::Mov { dst, src });
    }

    fn run(&mut self, ir: &[Ir]) -> Result<(), String> {
        for (at, i) in ir.iter().enumerate() {
            self.now = at;
            self.sweep(at);
            self.lend(at)?;
            if let Some(vs) = self.early.get(&at).cloned() {
                for v in vs {
                    // One this very copy defines is given its register
                    // by the copy, which may have one to hand it.
                    if matches!(i, Ir::Copy { moves } if moves.iter().any(|m| m.0 == v)) {
                        continue;
                    }
                    if !self.reg.contains_key(&v) {
                        self.hands = None;
                        self.needing(at, &[v]);
                        let r = self.take(1)?;
                        self.assign(v, r);
                    }
                }
            }
            // What this instruction defines keeps its registers wherever
            // it is alive; anything else taken here is given back by the
            // instruction's end.
            let made = defs(i);
            self.hands = match made.as_slice() {
                [x] => self.feeds.get(x).copied(),
                _ => None,
            };
            self.needing(at, &made);
            let read = uses(i);
            match i {
                Ir::Label(l) => self.out.push(Op::Label(*l)),
                Ir::Nop => self.out.push(Op::Nop),
                Ir::BSsy { bar, to } => self.out.push(Op::BSsy { bar: *bar, to: *to }),
                Ir::BSync { bar } => self.out.push(Op::BSync { bar: *bar }),
                Ir::Break { bar } => self.out.push(Op::Break { bar: *bar }),
                Ir::BClear { bar } => self.out.push(Op::BClear { bar: *bar }),
                Ir::Bra { to, cond } => {
                    let cond = cond.map(|(p, n)| (self.pred_reg(p), n));
                    self.out.push(Op::Bra { to: *to, cond });
                }
                Ir::Kill { cond } => {
                    let cond = cond.map(|(p, n)| (self.pred_reg(p), n));
                    self.out.push(Op::Kill { cond });
                }
                Ir::SetP { dst, a, b, cmp } => {
                    let (sa, sb) = (self.src(*a), self.src(*b));
                    self.release_dead(at, &read);
                    let p = (0..7u8).find(|p| !self.pused[*p as usize]).ok_or("out of predicates")?;
                    self.pused[p as usize] = true;
                    self.assign_pred(*dst, p);
                    self.out.push(match cmp {
                        Cmp::F(c) => Op::FSetP { dst: p, a: sa, b: sb, cmp: *c, abs: false },
                        Cmp::FAbs(c) => Op::FSetP { dst: p, a: sa, b: sb, cmp: *c, abs: true },
                        Cmp::I(c, signed) => Op::ISetP { dst: p, a: sa, b: sb, cmp: *c, signed: *signed },
                    });
                }
                Ir::PLop3 { dst, a, b, lut } => {
                    let (pa, pb) = (self.pred_reg(*a), self.pred_reg(*b));
                    self.release_dead(at, &read);
                    let p = (0..7u8).find(|p| !self.pused[*p as usize]).ok_or("out of predicates")?;
                    self.pused[p as usize] = true;
                    self.assign_pred(*dst, p);
                    self.out.push(Op::PLop3 { dst: p, a: pa, b: pb, lut: *lut });
                }
                Ir::Sel { dst, cond, a, b } => {
                    // The first source must be a register (RZ counts):
                    // otherwise the two swap and the condition flips
                    // (NAK's legalize), or a constant goes into one.
                    let is_reg = |s: Src| matches!(s, Src::R(_) | Src::Zero);
                    let (mut sa, mut sb, mut not) = (self.src(*a), self.src(*b), cond.1);
                    let mut temp = None;
                    if !is_reg(sa) {
                        if is_reg(sb) {
                            core::mem::swap(&mut sa, &mut sb);
                            not = !not;
                        } else {
                            let r = self.take(1)?;
                            self.out.push(Op::Mov { dst: r, src: sa });
                            temp = Some(r);
                            sa = Src::R(r);
                        }
                    }
                    let p = self.pred_reg(cond.0);
                    if let Some(r) = temp {
                        self.used[r as usize] = false;
                    }
                    self.release_dead(at, &read);
                    let r = self.take(1)?;
                    self.assign(*dst, r);
                    self.out.push(Op::Sel { dst: r, a: sa, b: sb, cond: (p, not) });
                }
                Ir::IMnMx { dst, a, b, max, signed } => {
                    let (sa, sb) = (self.src(*a), self.src(*b));
                    self.release_dead(at, &read);
                    let r = self.take(1)?;
                    self.assign(*dst, r);
                    self.out.push(Op::IMnMx { dst: r, a: sa, b: sb, max: *max, signed: *signed });
                }
                Ir::Copy { moves } => {
                    // A destination gets its register at its first
                    // definition and keeps it; a destination already
                    // dead takes no move.
                    //
                    // One whose life begins here, copied from a value
                    // that ends here, takes that value's register and
                    // there is no move: both were held through the copy
                    // before, so a block that ended by handing eleven
                    // loaded words to the next held twenty-two
                    // registers for them (HDRP's lighting, 2026-12-31).
                    // Not a register in which something sleeps that is
                    // alive where the destination is, and each source
                    // handed on once.
                    let mut regs = Vec::new();
                    let mut handed: Vec<V> = Vec::new();
                    for (d, s) in moves {
                        if self.freed.contains(d) || self.reg.contains_key(d) {
                            continue;
                        }
                        let Val::V(x) = s else { continue };
                        if self.last_use.get(x).copied().unwrap_or(0) > at || handed.contains(x)
                            || self.freed.contains(x) || !self.last_use.contains_key(d)
                        {
                            continue;
                        }
                        let Some(&r) = self.reg.get(x) else { continue };
                        if self.asleep[r as usize].iter().any(|w| self.clashes(*w)) {
                            continue;
                        }
                        handed.push(*x);
                        self.free(*x);
                        self.used[r as usize] = true;
                        self.assign(*d, r);
                    }
                    for (d, s) in moves {
                        if self.freed.contains(d) {
                            continue;
                        }
                        let r = match self.reg.get(d) {
                            Some(r) => *r,
                            None => {
                                let r = self.take(1)?;
                                self.assign(*d, r);
                                r
                            }
                        };
                        regs.push((r, self.src(*s)));
                    }
                    let keep: Vec<u8> = regs.iter().map(|m| m.0).collect();
                    self.parallel(regs, &keep)?;
                }
                Ir::Ald { dst, addr, vtx } => {
                    let v = vtx.map(|x| self.reg[&x]).unwrap_or(255);
                    let base = self.take(dst.len())?;
                    for (k, d) in dst.iter().enumerate() {
                        self.assign(*d, base + k as u8);
                    }
                    self.out.push(Op::ALd { dst: base, addr: *addr, comps: dst.len() as u8, output: false, vtx: v });
                }
                Ir::Isberd { dst, src } => {
                    let s = self.reg[src];
                    let r = self.take(1)?;
                    self.assign(*dst, r);
                    self.out.push(Op::Isberd { dst: r, src: s });
                }
                Ir::Emit { dst, handle, cut } => {
                    let h = self.reg[handle];
                    let r = self.take(1)?;
                    self.assign(*dst, r);
                    self.out.push(Op::Out { dst: r, handle: h, cut: *cut });
                }
                Ir::OutFinal { handle } => {
                    let h = self.reg[handle];
                    self.out.push(Op::OutFinal { handle: h });
                }
                Ir::Ipa { dst, addr, freq, loc, offset } => {
                    // The result in a register of its own, not the
                    // offset's: the offset is read late, as attribute
                    // loads read theirs.
                    let o = offset.map_or(255, |o| self.reg[&o]);
                    let r = self.take(1)?;
                    self.assign(*dst, r);
                    self.out.push(Op::Ipa { dst: r, addr: *addr, freq: *freq, loc: *loc, offset: o });
                }
                Ir::PixLd { dst, val } => {
                    let r = self.take(1)?;
                    self.assign(*dst, r);
                    self.out.push(Op::PixLd { dst: r, val: *val });
                }
                Ir::MuFu { dst, op, src } => {
                    let s = self.src(*src);
                    self.release_dead(at, &read);
                    let r = self.take(1)?;
                    self.assign(*dst, r);
                    self.out.push(Op::MuFu { dst: r, op: *op, src: s });
                }
                Ir::Mov { dst, src } => {
                    let s = self.src(*src);
                    self.release_dead(at, &read);
                    let r = self.take(1)?;
                    self.assign(*dst, r);
                    // A copy that lands where its source was is nothing.
                    if s != Src::R(r) {
                        self.out.push(Op::Mov { dst: r, src: s });
                    }
                }
                Ir::FMnMx { dst, a, b, max } => {
                    let (sa, sb) = (self.src(*a), self.src(*b));
                    self.release_dead(at, &read);
                    let r = self.take(1)?;
                    self.assign(*dst, r);
                    self.out.push(Op::FMnMx { dst: r, a: sa, b: sb, max: *max });
                }
                Ir::FMul { dst, a, b, rnd, ftz } => {
                    let (sa, sb) = (self.src(*a), self.src(*b));
                    self.release_dead(at, &read);
                    let r = self.take(1)?;
                    self.assign(*dst, r);
                    self.out.push(Op::FMul { dst: r, a: sa, b: sb, rnd: *rnd, ftz: *ftz });
                }
                Ir::FAdd { dst, a, b, sat } => {
                    let (sa, sb) = (self.src(*a), self.src(*b));
                    self.release_dead(at, &read);
                    let r = self.take(1)?;
                    self.assign(*dst, r);
                    self.out.push(Op::FAdd { dst: r, a: sa, b: sb, rnd: Round::NearestEven, ftz: false, sat: *sat });
                }
                Ir::FFma { dst, a, b, c } => {
                    // The second and third sources cannot both be
                    // immediates: the third goes into a register then.
                    let mut temp = None;
                    let sc = match (b, c) {
                        (Val::Imm(_), Val::Imm(bits)) if *bits != 0 => {
                            let r = self.take(1)?;
                            self.out.push(Op::Mov { dst: r, src: Src::Imm(*bits) });
                            temp = Some(r);
                            Src::R(r)
                        }
                        _ => self.src(*c),
                    };
                    let (sa, sb) = (self.src(*a), self.src(*b));
                    if let Some(r) = temp {
                        self.used[r as usize] = false;
                    }
                    self.release_dead(at, &read);
                    let r = self.take(1)?;
                    self.assign(*dst, r);
                    self.out.push(Op::FFma { dst: r, a: sa, b: sb, c: sc, rnd: Round::NearestEven, ftz: false });
                }
                Ir::ShfR { dst, x, by, right, signed } => {
                    let (sx, sb) = (self.reg[x], self.reg[by]);
                    self.release_dead(at, &read);
                    let r = self.take(1)?;
                    self.assign(*dst, r);
                    self.out.push(Op::ShfR { dst: r, x: sx, by: sb, right: *right, signed: *signed });
                }
                Ir::Lop3 { dst, a, b, c, lut } => {
                    // LOP3's third source is a register, always, as
                    // NAK's legalizer makes it - it swaps a non-register
                    // third source into the second slot and copies
                    // whatever is left into a register (sm70_encode.rs,
                    // OpLop3::legalize). The bitfield insert's mask went
                    // there (form 2, 0x412), the prime suspect for the
                    // "Illegal Instruction Encoding" that took Monsters
                    // & Memories' channel down (2026-12-24/25; GPUSAFE
                    // step 9 tries it on the card).
                    let (sa, mut sb, mut sc, mut lut) = (Src::R(self.reg[a]), self.src(*b), self.src(*c), *lut);
                    let mut temp = None;
                    if matches!(sc, Src::Imm(_) | Src::UR(_)) {
                        if matches!(sb, Src::R(_) | Src::Zero) {
                            core::mem::swap(&mut sb, &mut sc);
                            lut = lop3_swap_bc(lut);
                        } else {
                            let r = self.take(1)?;
                            self.out.push(Op::Mov { dst: r, src: sc });
                            temp = Some(r);
                            sc = Src::R(r);
                        }
                    }
                    if let Some(r) = temp {
                        self.used[r as usize] = false;
                    }
                    self.release_dead(at, &read);
                    let r = self.take(1)?;
                    self.assign(*dst, r);
                    self.out.push(Op::Lop3 { dst: r, a: sa, b: sb, c: sc, lut });
                }
                Ir::Shfl { dst, src, lane, c, mode } => {
                    let s = self.reg[src];
                    self.release_dead(at, &read);
                    let r = self.take(1)?;
                    self.assign(*dst, r);
                    self.out.push(Op::Shfl { dst: r, src: s, lane: *lane, c: *c, mode: *mode });
                }
                Ir::IMulHi { dst, a, b, signed } => {
                    // The product into an aligned pair, the high word
                    // kept and the low one free again at once.
                    let (sa, sb) = (Src::R(self.reg[a]), self.src(*b));
                    self.release_dead(at, &read);
                    let pair = self.take(2)?;
                    self.out.push(Op::IMadWide { dst: pair, a: sa, b: sb, c: 255, signed: *signed });
                    self.used[pair as usize] = false;
                    self.assign(*dst, pair + 1);
                }
                Ir::FSwzAdd { dst, a, b, ops } => {
                    let (sa, sb) = (self.reg[a], self.reg[b]);
                    self.release_dead(at, &read);
                    let r = self.take(1)?;
                    self.assign(*dst, r);
                    self.out.push(Op::FSwzAdd { dst: r, a: sa, b: sb, ops: *ops });
                }
                Ir::Cvt { dst, src, to_float, signed, frnd } => {
                    let s = Src::R(self.reg[src]);
                    self.release_dead(at, &read);
                    let r = self.take(1)?;
                    self.assign(*dst, r);
                    self.out.push(if let Some(mode) = frnd {
                        Op::FRnd { dst: r, src: s, mode: *mode }
                    } else if *to_float {
                        Op::I2F { dst: r, src: s, signed: *signed }
                    } else {
                        Op::F2I { dst: r, src: s, signed: *signed }
                    });
                }
                Ir::F2F16 { dst, src, high } => {
                    let s = Src::R(self.reg[src]);
                    self.release_dead(at, &read);
                    let r = self.take(1)?;
                    self.assign(*dst, r);
                    self.out.push(Op::F2F16 { dst: r, src: s, high: *high });
                }
                Ir::F2FP { dst, a, b } => {
                    let (sa, sb) = (Src::R(self.reg[a]), self.src(*b));
                    self.release_dead(at, &read);
                    let r = self.take(1)?;
                    self.assign(*dst, r);
                    self.out.push(Op::F2FP { dst: r, a: sa, b: sb });
                }
                Ir::Shf { dst, x, by, right, signed } => {
                    let sx = self.reg[x];
                    self.release_dead(at, &read);
                    let r = self.take(1)?;
                    self.assign(*dst, r);
                    self.out.push(Op::Shf { dst: r, x: sx, by: *by, right: *right, signed: *signed });
                }
                // x * 1 + k: IADD3 x, k, RZ - one immediate, no register
                // spent on the other (223 MOVs in HDRP's lighting grid).
                Ir::IMad { dst, a, b: Val::Imm(1), c: Val::Imm(k) } if *k != 0 && !matches!(a, Val::Imm(_)) => {
                    let sa = self.src(*a);
                    self.release_dead(at, &read);
                    let r = self.take(1)?;
                    self.assign(*dst, r);
                    self.out.push(Op::IAdd3 { dst: r, a: sa, b: Src::Imm(*k), c: Src::Zero });
                }
                Ir::IMad { dst, a, b, c } => {
                    let mut temp = None;
                    let sc = match (b, c) {
                        (Val::Imm(_), Val::Imm(bits)) if *bits != 0 => {
                            let r = self.take(1)?;
                            self.out.push(Op::Mov { dst: r, src: Src::Imm(*bits) });
                            temp = Some(r);
                            Src::R(r)
                        }
                        _ => self.src(*c),
                    };
                    let (sa, sb) = (self.src(*a), self.src(*b));
                    if let Some(r) = temp {
                        self.used[r as usize] = false;
                    }
                    self.release_dead(at, &read);
                    let r = self.take(1)?;
                    self.assign(*dst, r);
                    self.out.push(Op::IMad { dst: r, a: sa, b: sb, c: sc, signed: false });
                }
                Ir::Ldc { dst, cb, offset, mem, index } => {
                    let index = match index {
                        Some(i) => match self.src(*i) {
                            Src::R(r) => r,
                            _ => return Err("a constant buffer index that is not a register".into()),
                        },
                        None => 255,
                    };
                    let base = self.take(dst.len())?;
                    for (k, v) in dst.iter().enumerate() {
                        self.assign(*v, base + k as u8);
                    }
                    self.out.push(Op::Ldc { dst: base, cb: *cb, offset: *offset, mem: *mem, index });
                    for v in dst {
                        if !self.last_use.contains_key(v) {
                            self.free(*v);
                        }
                    }
                }
                Ir::Ast { addr, vals, vtx } => {
                    let vreg = vtx.map(|x| self.reg[&x]).unwrap_or(255);
                    let n = vals.len();
                    // Stored from where its words already are, when they
                    // sit in a run whose other slots are free.
                    let fits = |a: &Alloc, base: u8| -> bool {
                        base as usize % n.next_power_of_two() == 0
                            && (base as usize + n) <= 255
                            && (0..n).all(|k| {
                                let r = base as usize + k;
                                match vals[k] {
                                    Val::V(x) if a.reg.get(&x) == Some(&(r as u8)) => true,
                                    _ => !a.used[r],
                                }
                            })
                    };
                    let base = match vals[0] {
                        Val::V(x) if fits(self, self.reg[&x]) => self.reg[&x],
                        _ => {
                            let b = self.take(n)?;
                            for r in b..b + n as u8 {
                                self.used[r as usize] = false;
                            }
                            b
                        }
                    };
                    for k in 0..n {
                        let r = base + k as u8;
                        self.used[r as usize] = true;
                        if !matches!(vals[k], Val::V(x) if self.reg.get(&x) == Some(&r)) {
                            self.taken.push((at, r));
                        }
                        self.highest = self.highest.max(r);
                        self.mov(r, vals[k]);
                    }
                    self.out.push(Op::ASt { data: base, addr: *addr, comps: n as u8, vtx: vreg });
                    // The slots that held no live value are free again: a
                    // value asleep in one does not hold it.
                    for k in 0..n {
                        let r = base + k as u8;
                        let live = self.reg.iter().any(|(v, reg)| {
                            *reg == r && self.last_use.get(v).copied().unwrap_or(0) > at
                                && !self.freed.contains(v) && !self.asleep[r as usize].contains(v)
                        });
                        if !live {
                            self.used[r as usize] = false;
                        }
                    }
                }
                Ir::Tex { op, dst, src0, src1, cb, dim, lod_mode, dc, aoffi, mask, nodep } => {
                    // The scalar form: a constant-buffer handle and an
                    // empty second vector, for a sample, fetch or gather -
                    // NAK's try_scalarize_tex rebalances the first vector
                    // over both, as pairs or single registers.
                    let scalar = cb.is_some() && src1.is_empty()
                        && matches!(op, TexOp::Tex | TexOp::Tld | TexOp::Tld4(_));
                    let (a, b): (Vec<Val>, Vec<Val>) = if scalar {
                        let k = match src0.len() { 3 | 4 => 2, 2 => 1, n => n };
                        (src0[..k].to_vec(), src0[k..].to_vec())
                    } else {
                        (src0.clone(), src1.clone())
                    };
                    // Each vector in registers of its own, aligned as a
                    // vector must be - every value moved in, constants
                    // too.
                    let mut temps = Vec::new();
                    let ra = self.vector(&a, &mut temps)?;
                    let rb = self.vector(&b, &mut temps)?;
                    // Results in fresh registers - not over the sources,
                    // which the texture unit reads late - two pairs at
                    // most, as the components the mask names.
                    let n = dst.len();
                    let d0 = self.take(n.min(2))?;
                    let d1 = if n > 2 { self.take(n - 2)? } else { 255 };
                    for (k, v) in dst.iter().enumerate() {
                        self.assign(*v, if k < 2 { d0 + k as u8 } else { d1 + k as u8 - 2 });
                    }
                    for r in temps {
                        self.used[r as usize] = false;
                    }
                    let (cbuf, offset) = cb.unwrap_or((0, 0));
                    self.out.push(Op::Tex {
                        op: *op, dst0: d0, dst1: d1, src0: ra, src1: rb, n0: a.len() as u8, n1: b.len() as u8,
                        cb: cbuf, offset, dim: *dim, mask: *mask, scalar, nodep: *nodep, bindless: cb.is_none(),
                        lod_mode: *lod_mode, dc: *dc, aoffi: *aoffi,
                    });
                    // A result nothing reads is free again at once.
                    for v in dst {
                        if !self.last_use.contains_key(v) {
                            self.free(*v);
                        }
                    }
                }
                Ir::Ldg { .. } | Ir::Stg { .. } | Ir::AtomG { .. } | Ir::Lds { .. } | Ir::Sts { .. }
                | Ir::AtomS { .. } | Ir::S2R { .. } | Ir::Bar | Ir::MemBar { .. } | Ir::CCtl { .. }
                | Ir::IMadWide { .. } => self.memory(at, i)?,
                Ir::Su { .. } => self.surface(i)?,
                Ir::PopC { dst, src } => {
                    let s = Src::R(self.reg[src]);
                    self.release_dead(at, &read);
                    let r = self.take(1)?;
                    self.assign(*dst, r);
                    self.out.push(Op::PopC { dst: r, src: s });
                }
                Ir::BRev { dst, src } => {
                    let s = Src::R(self.reg[src]);
                    self.release_dead(at, &read);
                    let r = self.take(1)?;
                    self.assign(*dst, r);
                    self.out.push(Op::BRev { dst: r, src: s });
                }
                Ir::IAbs { dst, src } => {
                    let s = Src::R(self.reg[src]);
                    self.release_dead(at, &read);
                    let r = self.take(1)?;
                    self.assign(*dst, r);
                    self.out.push(Op::IAbs { dst: r, src: s });
                }
                Ir::Flo { dst, src, signed, shift } => {
                    let s = Src::R(self.reg[src]);
                    self.release_dead(at, &read);
                    let r = self.take(1)?;
                    self.assign(*dst, r);
                    self.out.push(Op::Flo { dst: r, src: s, signed: *signed, shift: *shift });
                }
                Ir::BMsk { dst, pos, width } => {
                    let (p, w) = (Src::R(self.reg[pos]), Src::R(self.reg[width]));
                    self.release_dead(at, &read);
                    let r = self.take(1)?;
                    self.assign(*dst, r);
                    self.out.push(Op::BMsk { dst: r, pos: p, width: w });
                }
                Ir::Out { vals } => {
                    // A parallel copy into the output registers.
                    let targets: Vec<u8> = vals.iter().map(|x| x.0).collect();
                    let mut moves = Vec::new();
                    for (t, v) in vals {
                        self.highest = self.highest.max(*t);
                        moves.push((*t, self.src(*v)));
                    }
                    self.parallel(moves, &targets)?;
                }
            }
            if !matches!(i, Ir::MuFu { .. } | Ir::Mov { .. } | Ir::FMnMx { .. } | Ir::FMul { .. } | Ir::Shf { .. }
                | Ir::ShfR { .. } | Ir::Lop3 { .. } | Ir::Cvt { .. } | Ir::Sel { .. } | Ir::IMnMx { .. }
                | Ir::F2F16 { .. } | Ir::F2FP { .. }
                | Ir::Shfl { .. } | Ir::FSwzAdd { .. } | Ir::IMulHi { .. }
                | Ir::FAdd { .. } | Ir::FFma { .. }) {
                self.release_dead(at, &read);
            }
        }
        self.out.push(Op::Exit);
        Ok(())
    }
}

// ---- scheduling ----------------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
enum Class {
    Alu,
    Fma,
    /// Attribute and interpolation ops: variable latency, read late.
    Agu,
    /// Other variable-latency ops.
    Decoupled,
    /// IMAD.WIDE: fixed latency, its high word late (NAK's
    /// IMADWideWriteDH: up to 6 cycles to a reader).
    Wide,
}

fn class(op: &Op) -> Class {
    match op {
        Op::Mov { .. } | Op::UMov { .. } | Op::FMnMx { .. } | Op::Shf { .. } | Op::ShfR { .. }
        | Op::Lop3 { .. } | Op::Nop | Op::Cs2r { .. }
        | Op::FSetP { .. } | Op::ISetP { .. }
        | Op::Sel { .. } | Op::IMnMx { .. } | Op::PLop3 { .. } | Op::F2FP { .. } | Op::IAdd3 { .. } => Class::Alu,
        Op::Label(_) | Op::Bra { .. } | Op::Kill { .. } | Op::BSsy { .. } | Op::BSync { .. }
        | Op::Break { .. } | Op::BClear { .. } => Class::Decoupled,
        Op::FMul { .. } | Op::FAdd { .. } | Op::FFma { .. } | Op::IMad { .. } => Class::Fma,
        // NAK's sm80 table: Ipa and PixLd are DecoupledAgu.
        Op::ALd { .. } | Op::ASt { .. } | Op::Ipa { .. } | Op::PixLd { .. } | Op::Shfl { .. } => Class::Agu,
        // NAK's sm80 table: Out, OutFinal and Isberd are DecoupledAgu.
        Op::Out { .. } | Op::OutFinal { .. } | Op::Isberd { .. } => Class::Agu,
        Op::FSwzAdd { .. } => Class::Fma,
        Op::MuFu { .. } | Op::Tex { .. } | Op::Ldc { .. } | Op::Exit
        | Op::I2F { .. } | Op::F2I { .. } | Op::FRnd { .. } | Op::F2F16 { .. } => Class::Decoupled,
        Op::IMadWide { .. } => Class::Wide,
        // Memory and barriers read their registers late, as attribute
        // loads do: NAK's sm80 table has Ld, St, Atom, Bar and CCtl as
        // DecoupledAgu - five cycles from a coupled writer, not the four
        // plain decoupled readers get. Classed Decoupled, an STS read its
        // address a cycle before the IMAD that scaled it had written it,
        // and every warp of a grid with shared memory faulted on the card
        // with "Misaligned Address" (2026-12-23). S2R and MEMBAR are plain
        // Decoupled.
        Op::Ldg { .. } | Op::Stg { .. } | Op::AtomG { .. } | Op::Lds { .. } | Op::Sts { .. }
        | Op::AtomS { .. } | Op::Bar | Op::CCtl { .. } => Class::Agu,
        Op::S2R { .. } | Op::MemBar { .. } => Class::Decoupled,
        // POPC: variable latency (NAK: BRev, Flo, PopC are not fixed).
        // FLO is variable-latency in NAK's sm80 table, as POPC and BREV
        // are; IABS and BMSK are fixed ALU operations.
        Op::PopC { .. } | Op::BRev { .. } | Op::Flo { .. } => Class::Decoupled,
        Op::IAbs { .. } | Op::BMsk { .. } => Class::Alu,
        // NAK's sm80 table: SuLd, SuSt and SuAtom are Decoupled, as
        // the texture instructions are.
        Op::Su { .. } => Class::Decoupled,
    }
}

/// Cycles an instruction takes before the next may issue, whatever it
/// reads or writes (NAK's exec_latency for SM80 and later): BAR and
/// MEMBAR 6, CCTL 11 (CCTL.I's; CCTL.C needs 8). 1 for the rest.
fn exec_latency(op: &Op) -> u64 {
    match op {
        Op::Bar | Op::MemBar { .. } => 6,
        Op::CCtl { .. } => 11,
        _ => 1,
    }
}

/// Cycles from a fixed-latency writer to a reader of its result
/// (Ampere; NAK's sm80_instr_latencies.rs).
fn raw(writer: Class, reader: Class) -> u8 {
    // IMAD.WIDE reads as an FMA does (NAK: IMADWideReadAB/CL against
    // the coupled writers), and its result is ready for anything in 6.
    let reader = if reader == Class::Wide { Class::Fma } else { reader };
    if writer == Class::Wide {
        return 6;
    }
    match (writer, reader) {
        (Class::Alu, Class::Alu) => 4,
        (Class::Alu, Class::Fma) | (Class::Fma, Class::Alu) => 5,
        (Class::Fma, Class::Fma) => 4,
        (_, Class::Agu) => 5,
        (_, Class::Decoupled) => 4,
        _ => 1,
    }
}

fn regs(op: &Op) -> (Vec<u8>, Vec<u8>) {
    let r = |s: &Src| if let Src::R(x) | Src::Neg(x) = s { vec![*x] } else { vec![] };
    // An address register, or pair; RZ is none.
    let one = |x: u8| if x != 255 { vec![x] } else { vec![] };
    let pair = |x: u8| if x != 255 { vec![x, x + 1] } else { vec![] };
    match op {
        Op::Mov { dst, src } => (vec![*dst], r(src)),
        Op::UMov { .. } | Op::Exit | Op::Nop | Op::Label(_) | Op::Bra { .. } | Op::Kill { .. }
        | Op::BSsy { .. } | Op::BSync { .. } | Op::Break { .. } | Op::BClear { .. } | Op::PLop3 { .. } => (vec![], vec![]),
        Op::Sel { dst, a, b, .. } | Op::IMnMx { dst, a, b, .. } => {
            let mut s = r(a);
            s.extend(r(b));
            (vec![*dst], s)
        }
        Op::FSetP { a, b, .. } | Op::ISetP { a, b, .. } => {
            let mut s = r(a);
            s.extend(r(b));
            (vec![], s)
        }
        Op::ALd { dst, comps, vtx, .. } => ((*dst..*dst + *comps).collect(), one(*vtx)),
        Op::ASt { data, comps, vtx, .. } => {
            let mut s: Vec<u8> = (*data..*data + *comps).collect();
            s.extend(one(*vtx));
            (vec![], s)
        }
        Op::Out { dst, handle, .. } => (vec![*dst], vec![*handle]),
        Op::OutFinal { handle } => (vec![], vec![*handle]),
        Op::Isberd { dst, src } => (vec![*dst], vec![*src]),
        Op::Ipa { dst, offset, .. } => (vec![*dst], one(*offset)),
        Op::PixLd { dst, .. } => (vec![*dst], vec![]),
        Op::MuFu { dst, src, .. } => (vec![*dst], r(src)),
        Op::FMul { dst, a, b, .. } | Op::FAdd { dst, a, b, .. } | Op::FMnMx { dst, a, b, .. } => {
            let mut s = r(a);
            s.extend(r(b));
            (vec![*dst], s)
        }
        Op::FFma { dst, a, b, c, .. } => {
            let mut s = r(a);
            s.extend(r(b));
            s.extend(r(c));
            (vec![*dst], s)
        }
        Op::Ldc { dst, mem, index, .. } => {
            ((*dst..*dst + mem.words()).collect(), if *index != 255 { vec![*index] } else { vec![] })
        }
        Op::Shf { dst, x, .. } => (vec![*dst], vec![*x]),
        Op::ShfR { dst, x, by, .. } => (vec![*dst], vec![*x, *by]),
        Op::Lop3 { dst, a, b, c, .. } => {
            let mut s = r(a);
            s.extend(r(b));
            s.extend(r(c));
            (vec![*dst], s)
        }
        Op::I2F { dst, src, .. } | Op::F2I { dst, src, .. } | Op::FRnd { dst, src, .. }
        | Op::F2F16 { dst, src, .. } => (vec![*dst], r(src)),
        Op::F2FP { dst, a, b } => {
            let mut s = r(a);
            s.extend(r(b));
            (vec![*dst], s)
        }
        Op::Shfl { dst, src, .. } => (vec![*dst], vec![*src]),
        Op::FSwzAdd { dst, a, b, .. } => (vec![*dst], vec![*a, *b]),
        Op::IMad { dst, a, b, c, .. } | Op::IAdd3 { dst, a, b, c } => {
            let mut s = r(a);
            s.extend(r(b));
            s.extend(r(c));
            (vec![*dst], s)
        }
        Op::IMadWide { dst, a, b, c, .. } => {
            let mut s = r(a);
            s.extend(r(b));
            if *c != 255 {
                s.extend([*c, *c + 1]);
            }
            (vec![*dst, *dst + 1], s)
        }
        Op::Ldg { dst, addr, mem, .. } | Op::Lds { dst, addr, mem, .. } => {
            let a = match op { Op::Ldg { .. } => pair(*addr), _ => one(*addr) };
            ((*dst..*dst + mem.words()).collect(), a)
        }
        Op::Stg { addr, data, mem, .. } | Op::Sts { addr, data, mem, .. } => {
            let mut s = match op { Op::Stg { .. } => pair(*addr), _ => one(*addr) };
            s.extend(*data..*data + mem.words());
            (vec![], s)
        }
        Op::AtomG { dst, addr, data, cmp, .. } | Op::AtomS { dst, addr, data, cmp, .. } => {
            let mut s = match op { Op::AtomG { .. } => pair(*addr), _ => one(*addr) };
            s.push(*data);
            s.extend(cmp.iter().copied());
            (one(*dst), s)
        }
        Op::S2R { dst, .. } => (vec![*dst], vec![]),
        Op::Cs2r { dst, wide, .. } => (if *wide { vec![*dst, *dst + 1] } else { vec![*dst] }, vec![]),
        Op::PopC { dst, src } | Op::BRev { dst, src } | Op::IAbs { dst, src } | Op::Flo { dst, src, .. } => (vec![*dst], r(src)),
        Op::BMsk { dst, pos, width } => (vec![*dst], { let mut v = r(pos); v.extend(r(width)); v }),
        Op::Bar | Op::MemBar { .. } | Op::CCtl { .. } => (vec![], vec![]),
        Op::Su { op, dst, coord, data, handle, dim } => {
            let mut s: Vec<u8> = (*coord..*coord + dim.coords()).collect();
            if *data != 255 {
                s.extend(*data..*data + op.data_regs());
            }
            s.push(*handle);
            let d = if *dst != 255 { (*dst..*dst + op.dst_regs()).collect() } else { vec![] };
            (d, s)
        }
        Op::Tex { dst0, dst1, src0, src1, n0, n1, mask, .. } => {
            // The components the mask names, two to a pair.
            let n = mask.count_ones() as u8;
            let mut d: Vec<u8> = (*dst0..*dst0 + n.min(2)).collect();
            if *dst1 != 255 {
                d.extend(*dst1..*dst1 + n.saturating_sub(2));
            }
            let mut s = Vec::new();
            if *src0 != 255 {
                s.extend(*src0..*src0 + *n0);
            }
            if *src1 != 255 {
                s.extend(*src1..*src1 + *n1);
            }
            (d, s)
        }
    }
}

/// Whether a variable-latency op needs a read scoreboard: NAK's rule.
/// It does when a later instruction overwrites one of its sources
/// before anything has waited for its results (a wait for the results
/// covers the reads), and at EXIT, which waits for everything, when it
/// has no results to wait for.
fn needs_read_scoreboard(ops: &[Op], at: usize) -> bool {
    let (dsts, srcs) = regs(&ops[at]);
    if srcs.is_empty() {
        return false;
    }
    for later in &ops[at + 1..] {
        // EXIT and branches wait for every scoreboard; after a label the
        // first instruction does.
        if matches!(later, Op::Exit | Op::Bra { .. } | Op::Label(_)) {
            return dsts.is_empty();
        }
        let (d, s) = regs(later);
        if d.iter().chain(s.iter()).any(|r| dsts.contains(r)) {
            return false;
        }
        if d.iter().any(|r| srcs.contains(r)) {
            return true;
        }
    }
    false
}

/// Predicates an op writes and reads.
fn pregs(op: &Op) -> (Option<u8>, Vec<u8>) {
    match op {
        Op::FSetP { dst, .. } | Op::ISetP { dst, .. } => (Some(*dst), vec![]),
        Op::PLop3 { dst, a, b, .. } => (Some(*dst), vec![*a, *b]),
        Op::Bra { cond: Some((p, _)), .. } | Op::Kill { cond: Some((p, _)) } | Op::Sel { cond: (p, _), .. }
        | Op::Ldg { pred: Some((p, _)), .. } | Op::Stg { guard: Some((p, _)), .. }
        | Op::AtomG { guard: Some((p, _)), .. } | Op::MemBar { guard: Some((p, _)), .. } => (None, vec![*p]),
        _ => (None, vec![]),
    }
}

/// Cycles from a predicate write to a read of it (SM80: 13, NAK's
/// sm80_instr_latencies.rs, reader classed RedirectedFP64).
const PRED_LATENCY: u64 = 13;
/// The longest fixed latency a register's reader can need.
const MAX_RAW: u64 = 5;

/// Set the stall after the last real instruction, NOPs taking whatever
/// is over 15 (NAK's calc_instr_deps splits the same way).
fn stall(out: &mut Vec<Instr>, last: usize, delay: u64) {
    if delay <= 15 {
        out[last].deps.delay = delay as u8;
        return;
    }
    out[last].deps.delay = 15;
    let mut left = delay - 15;
    let mut at = last + 1;
    while left > 0 {
        let d = left.min(15);
        out.insert(at, Instr { op: Op::Nop, deps: Deps { delay: d as u8, yld: false, wr: None, rd: None, wait: 0, reuse: 0 } });
        left -= d;
        at += 1;
    }
}

/// Which operations may share a scoreboard: alike in latency - memory,
/// constant loads, texture, and the rest of what has variable latency.
fn bar_kind(op: &Op) -> u8 {
    match op {
        Op::Ldg { .. } | Op::Stg { .. } | Op::AtomG { .. } | Op::Lds { .. } | Op::Sts { .. } | Op::AtomS { .. }
        | Op::Su { .. } => 0,
        Op::Ldc { .. } => 1,
        Op::Tex { .. } => 2,
        _ => 3,
    }
}

fn schedule(ops: &[Op]) -> Result<Vec<Instr>, String> {
    let mut out: Vec<Instr> = Vec::new();
    // Per register: the scoreboard a pending long write holds, the
    // scoreboards of every pending long read of it (a mask - two LDCs
    // indexed by one register each hold one until they have read it, and
    // an overwrite waits for both), and when a fixed-latency write is
    // ready; per predicate, when it is.
    let mut write_bar: BTreeMap<u8, u8> = BTreeMap::new();
    let mut read_bar: BTreeMap<u8, u8> = BTreeMap::new();
    let mut ready: BTreeMap<u8, (u64, Class)> = BTreeMap::new();
    let mut ready_p: BTreeMap<u8, u64> = BTreeMap::new();
    let mut busy = [false; 6];
    let mut since = [0usize; 6];
    // What kind of operation (`bar_kind`) each scoreboard last took.
    let mut kinds = [0u8; 6];
    let mut last: Option<(usize, u64)> = None; // index in out, issue cycle
    let mut set_by_prev: Option<(Option<u8>, Option<u8>)> = None;
    // A lower bound on the next issue: a branch or a label drains.
    let mut min_next = 0u64;
    let mut wait_all = false;

    // When every fixed-latency result now pending is readable by anything.
    let drained = |ready: &BTreeMap<u8, (u64, Class)>, ready_p: &BTreeMap<u8, u64>| -> u64 {
        let r = ready.values().map(|(at, c)| at + if *c == Class::Wide { 6 } else { MAX_RAW }).max().unwrap_or(0);
        let p = ready_p.values().map(|at| at + PRED_LATENCY).max().unwrap_or(0);
        r.max(p)
    };

    for (at, o) in ops.iter().enumerate() {
        if let Op::Label(_) = o {
            // Whatever falls into a block arrives with nothing pending;
            // its first instruction waits on every scoreboard (a wait on
            // an idle one is free), and the stall before it drains.
            min_next = min_next.max(drained(&ready, &ready_p));
            out.push(Instr { op: *o, deps: Deps::default() });
            write_bar.clear();
            read_bar.clear();
            ready.clear();
            ready_p.clear();
            busy = [false; 6];
            // set_by_prev survives: the first instruction waits on every
            // scoreboard, including one the fall-through just set, and
            // the +2 rule still applies to that.
            wait_all = true;
            continue;
        }
        let (dsts, srcs) = regs(o);
        let (pdst, psrc) = pregs(o);
        let c = class(o);
        let mut wait = 0u8;
        if matches!(o, Op::Exit | Op::Bra { .. }) {
            for (b, held) in busy.iter().enumerate() {
                if *held {
                    wait |= 1 << b;
                }
            }
        } else {
            for r in srcs.iter().chain(dsts.iter()) {
                if let Some(b) = write_bar.get(r) {
                    wait |= 1 << b;
                }
            }
            for r in &dsts {
                if let Some(readers) = read_bar.get(r) {
                    wait |= readers;
                }
            }
        }
        if wait_all {
            wait = 0x3f;
            wait_all = false;
        }
        // A wait frees what it waited for.
        for b in 0..6u8 {
            if wait & (1 << b) != 0 {
                busy[b as usize] = false;
                write_bar.retain(|_, x| *x != b);
                read_bar.retain(|_, readers| {
                    *readers &= !(1 << b);
                    *readers != 0
                });
            }
        }
        // A free scoreboard; with all six busy, the youngest one holding
        // the same kind of operation is shared - a scoreboard counts what
        // is outstanding on it and a wait waits for all of it, so sharing
        // only makes a later reader wait for a neighbour of the same
        // latency - and only with none of that kind, the one set longest
        // ago is waited for here and taken over (NAK's free_some_bar).
        // Waiting there made a constant load wait out a memory load: with
        // LDCs moved up to hide their latency, HDRP's heaviest grids got
        // 16-23% slower on the card (2026-12-27).
        let kind = bar_kind(o);
        let mut take = |wait: &mut u8| -> u8 {
            let shared = (0..6u8).filter(|b| busy[*b as usize] && kinds[*b as usize] == kind)
                .max_by_key(|b| since[*b as usize]);
            let b = match (0..6u8).find(|b| !busy[*b as usize]).or(shared) {
                Some(b) => b,
                None => {
                    let b = (0..6u8).min_by_key(|b| since[*b as usize]).unwrap_or(0);
                    *wait |= 1 << b;
                    write_bar.retain(|_, x| *x != b);
                    read_bar.retain(|_, readers| {
                        *readers &= !(1 << b);
                        *readers != 0
                    });
                    b
                }
            };
            busy[b as usize] = true;
            since[b as usize] = at;
            kinds[b as usize] = kind;
            b
        };
        let variable = matches!(c, Class::Agu | Class::Decoupled) && !matches!(o, Op::Exit);
        let wr = if variable && !dsts.is_empty() { Some(take(&mut wait)) } else { None };
        let rd = if variable && !srcs.is_empty() && needs_read_scoreboard(ops, at) { Some(take(&mut wait)) } else { None };

        // When it may issue.
        let prev = last.map(|(_, c)| c);
        let mut earliest = prev.map(|c| c + 1).unwrap_or(0).max(min_next);
        if !matches!(o, Op::Exit) {
            for r in &srcs {
                if let Some((at, wc)) = ready.get(r) {
                    earliest = earliest.max(at + raw(*wc, c) as u64);
                }
            }
        }
        for p in &psrc {
            if let Some(at) = ready_p.get(p) {
                earliest = earliest.max(at + PRED_LATENCY);
            }
        }
        if let (Some(prev), Some((pw, pr))) = (prev, set_by_prev) {
            let mask = pw.map(|b| 1 << b).unwrap_or(0) | pr.map(|b| 1 << b).unwrap_or(0);
            if wait & mask != 0 {
                earliest = earliest.max(prev + 2);
            }
        }
        if let (Some(prev), Some((li, _))) = (prev, last) {
            stall(&mut out, li, earliest - prev);
        }
        min_next = 0;

        for r in &dsts {
            if let Some(b) = wr {
                write_bar.insert(*r, b);
                ready.remove(r);
            } else {
                ready.insert(*r, (earliest, c));
            }
        }
        if let Some(p) = pdst {
            ready_p.insert(p, earliest);
        }
        // Added to what the register's earlier readers hold, not in place
        // of it. In place of it, the second of two LDCs indexed by R13 took
        // the register over, the MOV that next wrote R13 waited for that
        // one only, and the first LDC - not yet having read its index -
        // read the MOV's 0x6a instead: an LDC.64 at an odd address, and
        // HDRP's first frame on the card faulted with "Misaligned
        // Address" (2026-12-26).
        if let Some(b) = rd {
            for r in &srcs {
                *read_bar.entry(*r).or_insert(0) |= 1 << b;
            }
        }
        set_by_prev = Some((wr, rd));
        // The yield hint on what waits for other threads: NAK's
        // needs_yield, BAR and BSYNC (and NANOSLEEP, not emitted here).
        // BSYNC had it and BAR did not, and a BAR.SYNC without it let a
        // warp through while the other warp of its group was still
        // working toward it: VKCOMPUTE's steps 7 and 8 on hardware, a
        // value left in shared memory by a late thread read as the zero
        // before it by every thread of the other warp - and M&M's light
        // pass reading a count that way ran off the end of shared memory.
        let yld = matches!(o, Op::BSync { .. } | Op::Bar);
        out.push(Instr { op: *o, deps: Deps { delay: 1, yld, wr, rd, wait, reuse: 0 } });
        last = Some((out.len() - 1, earliest));
        // What takes cycles of its own before anything may follow it:
        // nothing issues until they have passed, and a NOP with a delay
        // of 2 goes after it - NAK's exec_latency and the NOP it inserts
        // because NVIDIA's compiler does. Without them an LDS issued the
        // cycle after a BAR.SYNC read shared memory before the barrier
        // had taken hold: on the card, every warp but the late one read
        // the value from before the late thread's store (VKCOMPUTE steps
        // 7, 20, 23), while a read a few instructions later was right
        // (steps 21, 22) - and M&M's light pass, reading its count the
        // cycle after a barrier, ran off the end of shared memory.
        let own = exec_latency(o);
        if own > 1 {
            let at_op = out.len() - 1;
            stall(&mut out, at_op, own);
            out.push(Instr { op: Op::Nop, deps: Deps { delay: 2, yld: false, wr: None, rd: None, wait: 0, reuse: 0 } });
            last = Some((out.len() - 1, earliest + own));
            min_next = earliest + own + 2;
        }
        // After a branch, whatever runs next - fall-through or target -
        // may read anything at once.
        if matches!(o, Op::Bra { .. }) {
            min_next = drained(&ready, &ready_p);
        }
    }
    Ok(out)
}

/// Operand reuse: where the next instruction reads the register this one
/// reads, in the same slot, this one keeps it in the slot's reuse cache
/// and the next takes it from there instead of the register file - a
/// read saved, and the bank conflict it might have been. Only for two
/// ALU operations back to back: no label between (a branch could land
/// on the second with something else cached), the first not writing the
/// register, the second waiting on no scoreboard and the first stalling
/// no more than 4 cycles - the pairs NVIDIA's compiler marks, nothing
/// looser. The first also carries bit 109, which NVIDIA's compiler sets
/// on every instruction carrying a reuse: nvdisasm shows no reuse where
/// it is clear.
fn mark_reuse(instrs: &mut [Instr]) {
    for k in 1..instrs.len() {
        let (Some((here, wrote)), Some((next, _))) =
            (crate::encode::reuse_slots(&instrs[k - 1].op), crate::encode::reuse_slots(&instrs[k].op))
        else {
            continue;
        };
        if instrs[k].deps.wait != 0 || instrs[k - 1].deps.delay > 4 {
            continue;
        }
        let mut mask = 0u8;
        for s in 0..3 {
            if let (Some(x), Some(y)) = (here[s], next[s]) {
                if x == y && wrote != Some(x) {
                    mask |= 1 << s;
                }
            }
        }
        if mask != 0 {
            instrs[k - 1].deps.reuse = mask;
            instrs[k - 1].deps.yld = true;
        }
    }
}

/// Registers for the IR's values, and the instructions with them.
///
/// On the heap, and never inlined: the allocator's own size, twice over
/// for the second try, made the compiling function's frame bigger than
/// a page, and the stack probe that calls for is not in the driver's
/// DLL (__chkstk, unresolved at link).
#[inline(never)]
fn allocate(ir: &[Ir], constant_loads: bool) -> Result<Box<Alloc>, String> {
    let (last_use, first, runs) = lives(ir);
    let holes = holes_of(&runs);
    // The values whose lives end in a copy into another value.
    let mut feeds: BTreeMap<V, (usize, V)> = BTreeMap::new();
    let mut fed_by: BTreeMap<(usize, V), V> = BTreeMap::new();
    for (k, i) in ir.iter().enumerate() {
        let Ir::Copy { moves } = i else { continue };
        for (d, s) in moves {
            let Val::V(x) = s else { continue };
            if last_use.get(x) == Some(&k) && !moves.iter().any(|m| m.0 == *x) && !feeds.contains_key(x) {
                feeds.insert(*x, (k, *d));
                fed_by.insert((k, *d), *x);
            }
        }
    }
    let mut early: BTreeMap<usize, Vec<V>> = BTreeMap::new();
    for i in ir {
        if let Ir::Copy { moves } = i {
            for (d, _) in moves {
                if let Some(at) = first.get(d) {
                    let list = early.entry(*at).or_default();
                    if !list.contains(d) {
                        list.push(*d);
                    }
                }
            }
        }
    }
    // R253 and R254 are never handed out: with the two registers the
    // hardware reserves, a thread using them would need a count past
    // 255, which the count's field cannot say (register_count).
    let mut used = [false; 255];
    used[HIGHEST_REGISTER as usize + 1..].fill(true);
    let alloc = |holes: BTreeMap<usize, Vec<(V, usize)>>| Alloc {
        reg: BTreeMap::new(), used, last_use: last_use.clone(), out: Vec::new(), highest: 0,
        freed: BTreeSet::new(), early: early.clone(), preg: BTreeMap::new(), pused: [false; 7],
        expiry: BinaryHeap::new(), constant_loads,
        asleep: vec![Vec::new(); 255], waking: BinaryHeap::new(), holes, runs: runs.clone(), need: Vec::new(),
        hands: None, feeds: feeds.clone(), fed_by: fed_by.clone(),
        taken: Vec::new(), now: 0, highest_at: 0, without_holes: None,
    };
    // With the holes' registers free to others, then - should a register
    // be found held when a value asleep in it wakes, which the check in
    // `take` is there to prevent - without.
    let mut a = Box::new(alloc(holes));
    if let Err(why) = a.run(ir) {
        *a = alloc(BTreeMap::new());
        a.run(ir)?;
        a.without_holes = Some(why);
    }
    Ok(a)
}

// ---- the whole thing -------------------------------------------------------

/// SPIR-V words to what the card runs, descriptor set `s` at constant
/// buffer `1 + s` and binding `b` at byte `4 * b` - the layout of a
/// set of single combined image-samplers (a storage buffer's sixteen
/// bytes at `16 * b`).
pub fn compile(words: &[u32]) -> Result<Compiled, String> {
    compile_with(words, &|set, binding, kind| match kind {
        Kind::Texture => Some(((1 + set) as u8, (4 * binding) as u16)),
        Kind::Uniform => Some(((5 + binding) as u8, 0)),
        Kind::Push => Some((0, 0)),
        Kind::Storage | Kind::UniformMemory => Some(((1 + set) as u8, (16 * binding) as u16)),
        Kind::DynamicOffset => None,
    })
}

/// SPIR-V words to what the card runs, descriptors where `bind` says.
pub fn compile_with(words: &[u32], bind: Bindings<'_>) -> Result<Compiled, String> {
    compile_specialized(words, bind, &[])
}

/// The largest output vertex count and invocation count a geometry
/// shader may ask for (the limits the driver reports, NVK's).
pub const MAX_GEOMETRY_VERTICES: u32 = 1024;
pub const MAX_GEOMETRY_INVOCATIONS: u32 = 32;

/// A lowering of module `m`, nothing lowered yet.
fn lower_new<'a>(m: &'a Module, bind: Bindings<'a>, stage: Stage, emit_keys: Vec<u16>) -> Lower<'a> {
    Lower {
        m, bind, textures: BTreeMap::new(), ms_textures: BTreeSet::new(), parts: BTreeMap::new(), stage, ir: Vec::new(), next: 0, values: BTreeMap::new(), places: BTreeMap::new(),
        locals: BTreeMap::new(), outputs: BTreeMap::new(), inputs: BTreeMap::new(), rcp_w: [None; 2],
        opts: Options::default(), per_sample: false,
        types: BTreeMap::new(), has_cf: false, block: 0, preds: BTreeSet::new(),
        bools: BTreeMap::new(), out_vars: BTreeMap::new(), local_vars: BTreeMap::new(),
        kills: false, next_label: 0x8000_0000, calls: 0,
        bvecs: BTreeMap::new(), bool_locals: BTreeMap::new(), bool_phis: BTreeMap::new(), bool_regs: BTreeMap::new(), local_known: BTreeMap::new(),
        depth: 0, blocks_lowered: 0,
        shared: BTreeMap::new(), shared_bytes: 0, barrier: false,
        stored: BTreeSet::new(), gs_handle: 0, gs_vbase: 0, emit_keys,
    }
}

/// SPIR-V words to what the card runs, descriptors where `bind` says
/// and specialization constants as `spec` sets them: (SpecId, value),
/// the value a VkSpecializationMapEntry's bytes read little-endian and
/// zero-extended (a boolean is true if not zero). What the constants
/// decide is folded: comparisons and logic on them, selects on them,
/// branches on them - the side not taken is not compiled at all.
pub fn compile_specialized(words: &[u32], bind: Bindings<'_>, spec: &[(u32, u64)]) -> Result<Compiled, String> {
    compile_options(words, bind, spec, Options::default())
}

/// `compile_specialized`, with what `opts` asks for as well.
pub fn compile_options(words: &[u32], bind: Bindings<'_>, spec: &[(u32, u64)], opts: Options)
                       -> Result<Compiled, String> {
    compile_seen(words, bind, spec, opts, &mut |_, _| {})
}

/// `compile_options`, showing `seen` the operations the allocator was
/// given and what it made of them (compile/pressure.rs looks at what
/// they hold, compile/check.rs at whether the registers are right).
fn compile_seen(words: &[u32], bind: Bindings<'_>, spec: &[(u32, u64)], opts: Options,
                seen: &mut dyn FnMut(&[Ir], &Alloc))
                -> Result<Compiled, String> {
    let m = spirv::parse_specialized(words, spec)?;
    let stage = match m.model {
        spirv::MODEL_VERTEX => Stage::Vertex,
        spirv::MODEL_FRAGMENT => Stage::Fragment,
        spirv::MODEL_GL_COMPUTE => Stage::Compute,
        spirv::MODEL_GEOMETRY => Stage::Geometry,
        other => return Err(format!("execution model {other} is not compiled yet")),
    };
    // Location 0 index 1 and location 1 are both target 1: a shader with
    // both is refused rather than one of them silently lost. Only the
    // variables the code uses count - the entry point and the functions
    // it may call - so another entry point's outputs in the module do not.
    if stage == Stage::Fragment {
        let (mut second, mut one) = (false, false);
        let used = |var: Id| m.body.iter().chain(m.functions.values().flatten())
            .any(|i| i.words.iter().skip(1).any(|w| *w == var));
        for (var, (_, storage)) in &m.variables {
            let d = m.decor.get(var).copied().unwrap_or_default();
            if *storage == spirv::STORAGE_OUTPUT && d.builtin.is_none() && used(*var) {
                second |= d.location == Some(0) && d.index == Some(1);
                one |= d.location == Some(1);
            }
        }
        if second && one {
            return Err("a pixel shader writing both location 1 and location 0 index 1 - one target".into());
        }
    }
    // A geometry shader's shape, checked before anything is lowered.
    let topology = if stage == Stage::Geometry {
        let g = m.geometry;
        let t = match g.output {
            spirv::MODE_OUTPUT_POINTS => 1,
            spirv::MODE_OUTPUT_LINE_STRIP => 6,
            spirv::MODE_OUTPUT_TRIANGLE_STRIP => 7,
            _ => return Err("a geometry shader with no output primitive".into()),
        };
        if g.input_vertices == 0 {
            return Err("a geometry shader with no input primitive".into());
        }
        if g.max_vertices == 0 || g.max_vertices > MAX_GEOMETRY_VERTICES {
            return Err(format!("a geometry shader of {} output vertices - 1 to {MAX_GEOMETRY_VERTICES} here",
                               g.max_vertices));
        }
        if g.invocations == 0 || g.invocations > MAX_GEOMETRY_INVOCATIONS {
            return Err(format!("a geometry shader of {} invocations - 1 to {MAX_GEOMETRY_INVOCATIONS} here",
                               g.invocations));
        }
        t
    } else {
        0
    };
    // A geometry shader is lowered twice: the first time only to learn
    // every output word it stores, which each EmitVertex of the second
    // then stores (a store later in the code than an emit can still
    // come before it, round a loop).
    let emit_keys: Vec<u16> = if stage == Stage::Geometry {
        let mut first = lower_new(&m, bind, stage, Vec::new());
        first.lay_out_shared()?;
        first.run()?;
        first.stored.iter().copied().collect()
    } else {
        Vec::new()
    };
    // A pixel shader that reads which sample it is or where that is, or
    // an input interpolated at the sample, runs for each sample - known
    // before anything is lowered, since it decides where the position is
    // interpolated. Only what the code uses counts, as for NIR (DXVK's
    // own pixel shaders all declare SampleId and few read it).
    // "Uses": the variable as the pointer of a load, the base of an
    // access chain, or an operand of a call or an extended instruction
    // (the interpolation functions take the input itself) - the places
    // an id is an id, so a literal that happens to equal it is not one.
    let reads = |i: &Inst, var: Id| -> bool {
        let w = &i.words;
        match i.opcode {
            op::LOAD | 65 | 66 | 83 => w.get(3) == Some(&var),
            op::EXT_INST => w.iter().skip(5).any(|x| *x == var),
            57 => w.iter().skip(4).any(|x| *x == var),
            _ => false,
        }
    };
    let per_sample = stage == Stage::Fragment && m.variables.iter().any(|(var, (_, storage))| {
        let d = m.decor.get(var).copied().unwrap_or_default();
        *storage == spirv::STORAGE_INPUT
            && (matches!(d.builtin, Some(BUILTIN_SAMPLE_ID | BUILTIN_SAMPLE_POSITION)) || d.sample)
            && m.body.iter().chain(m.functions.values().flatten()).any(|i| reads(i, *var))
    });
    let mut l = lower_new(&m, bind, stage, emit_keys);
    l.opts = opts;
    l.per_sample = per_sample;
    l.lay_out_shared()?;
    l.run()?;
    l.finish();
    // With no branch left - every one decided, by specialization say -
    // the code is one block: its labels only name places nothing jumps
    // to, and would cost a drain each.
    if !l.ir.iter().any(|i| matches!(i, Ir::Bra { .. } | Ir::BSsy { .. })) {
        l.ir.retain(|i| !matches!(i, Ir::Label(_)));
    }
    straight_line_ssa(&mut l.ir);
    propagate_copies(&mut l.ir);
    value_numbering(&mut l.ir);
    rematerialize(&mut l.ir);
    fold_constants(&mut l.ir);
    drop_dead(&mut l.ir);
    // Whether global loads take the read-only path (`Alloc`'s
    // `constant_loads`) - asked before the shared memory check adds its
    // record's stores, which write a buffer no load of the shader's
    // reads.
    let constant_loads = !l.ir.iter().any(|i| matches!(i, Ir::Stg { .. } | Ir::AtomG { .. }));
    // What is held where the most is held, made again where it is read
    // (compile/relieve.rs) - before the constant loads are moved up,
    // so that the ones it makes are too.
    let held = if opts.hold { None } else { relieve::relieve(&l.ir, constant_loads) };
    if let Some(r) = held {
        l.ir = r;
    }
    hoist_constant_loads(&mut l.ir);
    define_undefined(&mut l.ir);
    mark_nodep(&mut l.ir);
    // The shared memory check goes in last, on the IR the allocator will
    // see: every access left is one the code holds, in order. Its words
    // are in the push constants' constant buffer, which the layout must
    // have.
    let sites = if opts.shared_check && stage == Stage::Compute {
        let (cb, _) = bind(0, 0, Kind::Push).ok_or("the shared memory check, and no push constants' constant buffer")?;
        shared_check::instrument(&mut l.ir, cb, shared_limit(l.shared_bytes), m.local_size)
    } else {
        0
    };

    let a = allocate(&l.ir, constant_loads)?;
    seen(&l.ir, &a);
    let mut instrs = schedule(&a.out)?;
    mark_reuse(&mut instrs);
    // Each site's instruction: each IR shared access became one LDS,
    // STS or ATOMS, in order, and the check makes none of its own.
    // Labels take no space in the code.
    let mut shared_sites = Vec::new();
    if sites > 0 {
        let mut at = 0u32;
        for i in &instrs {
            match i.op {
                Op::Label(_) => continue,
                Op::Lds { .. } | Op::Sts { .. } | Op::AtomS { .. } => shared_sites.push(at),
                _ => {}
            }
            at += 1;
        }
        if shared_sites.len() != sites as usize {
            return Err(format!("the shared memory check counted {sites} sites and the code holds {}", shared_sites.len()));
        }
    }

    let mut h = Header::new(stage);
    if stage != Stage::Compute {
        let any = a.out.iter().any(|o| matches!(o, Op::Ldg { .. } | Op::Stg { .. } | Op::AtomG { .. } | Op::Su { .. }));
        let stores = a.out.iter().any(|o| matches!(o, Op::Stg { .. } | Op::AtomG { .. }
            | Op::Su { op: SuOp::St { .. } | SuOp::Atom { .. }, .. }));
        h.set_memory(any, stores);
    }
    match stage {
        Stage::Vertex | Stage::Geometry => {
            // Inputs: generic words by bit, the system values below them
            // (a geometry shader's position, primitive id) in the AB
            // word and those from 0x2c0 (instance and vertex id) in C -
            // NAK's mark_attrs_read.
            let mut mask: u128 = 0;
            let mut system_ab = 0u32;
            let mut system_c = 0u16;
            for addr in l.inputs.keys() {
                if (0x2c0..0x300).contains(addr) {
                    system_c |= 1 << ((addr - 0x2c0) / 4);
                } else if *addr < GENERIC {
                    system_ab |= 1 << (addr / 4);
                } else {
                    mask |= 1 << ((addr - GENERIC) / 4);
                }
            }
            h.set_vertex_inputs(mask);
            if system_ab != 0 {
                h.set_system_values_in_ab(system_ab);
            }
            if system_c != 0 {
                h.set_system_values_in_c(system_c);
            }
            let keys: Vec<u16> = l.stored.iter().copied().collect();
            output_header(&mut h, &keys);
            if stage == Stage::Geometry {
                let g = m.geometry;
                h.set_geometry(topology, g.max_vertices as u16, g.invocations as u8);
            }
        }
        Stage::Fragment => {
            // Position w always (perspective inputs divide by it); the
            // system values below the generic inputs by bit, one a word
            // (x at 0x70 is bit 28), as NAK sets them.
            let mut ab = 0x8000_0000u32;
            for (addr, imap) in &l.inputs {
                if *addr < GENERIC {
                    ab |= 1 << (addr / 4);
                } else {
                    h.set_pixel_input(((addr - GENERIC) / 4) as usize, *imap);
                }
            }
            h.set_system_values_in_ab(ab);
            let mut targets = 0u32;
            for r in l.outputs.keys().filter(|k| **k < 32) {
                targets |= 1 << r;
            }
            h.set_pixel_outputs(targets);
            if l.outputs.contains_key(&FRAG_DEPTH_KEY) {
                h.set_writes_depth();
            }
            if l.outputs.contains_key(&FRAG_SAMPLE_MASK_KEY) {
                h.set_writes_sample_mask();
            }
            if l.kills {
                h.set_kills_pixels();
            }
        }
        Stage::Compute => {}
    }
    let compute = (stage == Stage::Compute).then(|| ComputeInfo {
        local_size: m.local_size,
        shared_bytes: l.shared_bytes,
        barriers: l.barrier,
    });
    // No fewer than the code needs, whatever was asked for.
    let registers = register_count(a.highest).max(opts.registers as u32);
    let mut code = crate::encode::encode_all(&instrs);
    if opts.bar_bit80 {
        for w in code.chunks_mut(4) {
            if w[0] & 0xfff == 0xb1d {
                w[2] |= 1 << (80 - 64);
            }
        }
    }
    if opts.shared_plain {
        for w in code.chunks_mut(4) {
            match w[0] & 0xfff {
                // LDS: no uniform register (37:32, URZ here) and bit 91
                // clear.
                0x984 => {
                    w[1] &= !0x3f;
                    w[2] &= !(1 << (91 - 64));
                }
                // STS: the non-uniform opcode 0x388, no uniform register
                // (69:64) and bit 91 clear.
                0x988 => {
                    w[0] = (w[0] & !0xfff) | 0x388;
                    w[2] &= !(0x3f | 1 << (91 - 64));
                }
                _ => {}
            }
        }
    }
    Ok(Compiled {
        stage,
        header: if stage == Stage::Compute { [0; 32] } else { h.words },
        code,
        registers,
        compute,
        writes_layer: matches!(stage, Stage::Vertex | Stage::Geometry) && l.output_written(LAYER),
        // The colour words only: depth (FRAG_DEPTH_KEY) is not a target.
        color_outputs: if stage == Stage::Fragment {
            l.outputs.keys().filter(|&&k| k != FRAG_DEPTH_KEY && k < 4 * MAX_COLOR_TARGETS as u16).fold(0, |m, k| m | 1 << k)
        } else { 0 },
        per_sample,
        writes_sample_mask: stage == Stage::Fragment && l.outputs.contains_key(&FRAG_SAMPLE_MASK_KEY),
        shared_sites,
    })
}

/// A VTG shader's outputs in its header: the generic attribute words
/// (OMAP_GENERIC_VECTOR), the system values below them - position,
/// layer, viewport index, primitive id - one bit a word
/// (OMAP_SYSTEM_VALUES_AB), and the first and last words it stores.
fn output_header(h: &mut Header, keys: &[u16]) {
    let mut out_mask: u128 = 0;
    let mut system = 0u32;
    for addr in keys {
        if *addr < GENERIC {
            system |= 1 << (addr / 4);
        } else {
            out_mask |= 1 << ((addr - GENERIC) / 4);
        }
    }
    h.set_vertex_outputs(out_mask);
    h.set_system_values_out_ab(system);
    if let (Some(first), Some(last)) = (keys.iter().min(), keys.iter().max()) {
        h.set_store_range((first / 4) as u8, (last / 4) as u8);
    }
}

/// The inverse of a square matrix of 2, 3 or 4 columns, column by
/// column as SPIR-V lays it out, by Gauss-Jordan elimination with
/// partial pivoting. None if it has no inverse.
fn invert(m: &[f64]) -> Option<Vec<f64>> {
    let n = match m.len() { 4 => 2, 9 => 3, 16 => 4, _ => return None };
    // a[r][c], from column-major m.
    let mut a = vec![vec![0.0f64; 2 * n]; n];
    for r in 0..n {
        for c in 0..n {
            a[r][c] = m[c * n + r];
        }
        a[r][n + r] = 1.0;
    }
    for c in 0..n {
        let abs = |v: f64| if v < 0.0 { -v } else { v };
        let p = (c..n).max_by(|&x, &y| abs(a[x][c]).partial_cmp(&abs(a[y][c])).unwrap_or(core::cmp::Ordering::Equal))?;
        if abs(a[p][c]) < 1e-30 {
            return None;
        }
        a.swap(c, p);
        let d = a[c][c];
        for v in a[c].iter_mut() {
            *v /= d;
        }
        for r in 0..n {
            if r != c {
                let f = a[r][c];
                if f != 0.0 {
                    for k in 0..2 * n {
                        a[r][k] -= f * a[c][k];
                    }
                }
            }
        }
    }
    let mut out = vec![0.0; n * n];
    for c in 0..n {
        for r in 0..n {
            out[c * n + r] = a[r][n + c];
        }
    }
    Some(out)
}

#[cfg(test)]
mod invert_tests {
    use super::invert;

    #[test]
    fn a_matrix_times_its_inverse_is_the_identity() {
        // Column-major 3x3, not symmetric, needing a pivot (a zero first).
        let m = [0.0, 2.0, 1.0, 1.0, 0.0, 3.0, 4.0, 1.0, 0.0];
        let inv = invert(&m).unwrap();
        for r in 0..3 {
            for c in 0..3 {
                let v: f64 = (0..3).map(|k| m[k * 3 + r] * inv[c * 3 + k]).sum();
                let want = if r == c { 1.0 } else { 0.0 };
                assert!((v - want).abs() < 1e-12, "({r},{c}) = {v}");
            }
        }
        assert!(invert(&[1.0, 2.0, 2.0, 4.0]).is_none());
    }
}

/// A float's bits as a half's, rounded to nearest even - overflow to
/// infinity, the half's denormals kept, NaN kept a (quiet) NaN: what
/// F2FP gives a constant would.
fn f32_to_f16(bits: u32) -> u16 {
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exp = ((bits >> 23) & 0xff) as i32;
    let man = bits & 0x7f_ffff;
    if exp == 0xff {
        return sign | 0x7c00 | if man != 0 { 0x200 | (man >> 13) as u16 } else { 0 };
    }
    // The value is man' * 2^(e - 23 - 127) with the hidden bit in man'.
    let (m, e) = if exp == 0 { (man, -126 - 23) } else { (man | 0x80_0000, exp - 127 - 23) };
    if m == 0 {
        return sign;
    }
    // A half is h * 2^(E - 10 - 15), h < 2^11, E at least 1 (with
    // denormals at the same scale as E = 1): the shift that puts m at
    // that scale, rounding the bits shifted out to nearest even.
    let top = 31 - m.leading_zeros() as i32; // m's highest bit
    let value_exp = e + top; // floor(log2 |x|)
    let half_exp = value_exp.max(-14);
    let shift = half_exp - 10 - e; // bits of m below the half's last
    let r = if shift <= 0 {
        m << (-shift) as u32
    } else if shift >= 32 {
        0
    } else {
        let q = m >> shift as u32;
        let rem = m & ((1u32 << shift as u32) - 1);
        let half = 1u32 << (shift as u32 - 1);
        if rem > half || (rem == half && q & 1 == 1) { q + 1 } else { q }
    };
    // r is the significand at exponent half_exp (with the hidden bit when
    // normal); rounding up may carry it to 2^11.
    let biased = half_exp + 15;
    let bits16 = if r >= 0x800 {
        ((biased + 1) as u32) << 10 | ((r >> 1) & 0x3ff)
    } else if r >= 0x400 {
        (biased as u32) << 10 | (r & 0x3ff)
    } else {
        r // denormal (biased exponent 0)
    };
    if bits16 >= 0x7c00 {
        return sign | 0x7c00;
    }
    sign | bits16 as u16
}

/// A half's bits widened to a float's - exact.
fn f16_to_f32(h: u16) -> u32 {
    let sign = ((h & 0x8000) as u32) << 16;
    let exp = ((h >> 10) & 0x1f) as u32;
    let man = (h & 0x3ff) as u32;
    match exp {
        0 if man == 0 => sign,
        0 => {
            // A denormal: normalise.
            let shift = man.leading_zeros() - 21; // to bring the top bit to bit 10
            let m = (man << shift) & 0x3ff;
            sign | ((127 - 15 + 1 - shift) << 23) | (m << 13)
        }
        0x1f => sign | 0x7f80_0000 | (man << 13),
        e => sign | ((e + 127 - 15) << 23) | (man << 13),
    }
}

#[cfg(test)]
mod half_tests {
    use super::{f16_to_f32, f32_to_f16};
    extern crate std;
    use std::vec::Vec;

    /// A half's value from its definition, in double precision.
    fn value(h: u16) -> f64 {
        let s = if h & 0x8000 != 0 { -1.0 } else { 1.0 };
        let (e, m) = (((h >> 10) & 0x1f) as i32, (h & 0x3ff) as f64);
        match e {
            0 => s * m * libm_pow2(-24),
            31 => if m == 0.0 { s * f64::INFINITY } else { f64::NAN },
            e => s * (1024.0 + m) * libm_pow2(e - 25),
        }
    }

    fn libm_pow2(e: i32) -> f64 {
        f64::from_bits(((e + 1023) as u64) << 52)
    }

    /// Every half widens to the value its definition gives.
    #[test]
    fn every_half_widens_exactly() {
        for h in 0..=u16::MAX {
            let (got, want) = (f32::from_bits(f16_to_f32(h)) as f64, value(h));
            assert!(got == want || (got.is_nan() && want.is_nan()), "{h:#x}: {got} not {want}");
        }
    }

    /// Floats round to the nearest half, ties to even, by search over the
    /// finite halves - every float of a range of exponents in steps, and
    /// every half and every midpoint between two exactly.
    #[test]
    fn floats_round_to_the_nearest_half() {
        let finite: Vec<f64> = (0..0x7c00u16).map(value).collect();
        let nearest = |x: f32| -> u16 {
            let a = (x as f64).abs();
            let sign = if x.is_sign_negative() { 0x8000 } else { 0 };
            if a >= 65520.0 {
                return sign | 0x7c00;
            }
            let i = finite.partition_point(|v| *v <= a) - 1;
            if i + 1 == finite.len() {
                return sign | i as u16; // below 65520: the largest half
            }
            let (lo, hi) = (i as u16, i as u16 + 1);
            let (dl, dh) = (a - finite[i], finite[i + 1] - a);
            sign | if dl < dh || (dl == dh && lo & 1 == 0) { lo } else { hi }
        };
        let check = |x: f32| assert_eq!(f32_to_f16(x.to_bits()), nearest(x), "{x:e} ({:#x})", x.to_bits());
        for h in 0..0x7bffu16 {
            let (a, b) = (value(h) as f32, value(h + 1) as f32);
            check(a);
            check(-a);
            check(((a as f64 + b as f64) / 2.0) as f32);
            check(f32::from_bits(a.to_bits() + 1));
        }
        let mut bits = 0x3000_0000u32; // from 2^-31 up past 65520
        while bits < 0x4800_0000 {
            check(f32::from_bits(bits));
            bits += 0x1235;
        }
        assert_eq!(f32_to_f16(f32::INFINITY.to_bits()), 0x7c00);
        assert_eq!(f32_to_f16(f32::NEG_INFINITY.to_bits()), 0xfc00);
        assert_eq!(f32_to_f16(f32::NAN.to_bits()) & 0x7e00, 0x7e00);
    }
}

/// A float rounded to an integral value in FRND's direction `mode`,
/// for constants: no std here, so by hand. Every float of magnitude
/// 2^23 or more is already integral; NaN and infinities are left to
/// the card (None).
fn round_constant(x: f32, mode: u8) -> Option<f32> {
    if x.is_nan() || x.is_infinite() {
        return None;
    }
    let a = if x < 0.0 { -x } else { x };
    if a >= 8_388_608.0 {
        return Some(x);
    }
    let t = x as i32 as f32; // toward zero
    let r = match mode {
        3 => t,
        1 => if t > x { t - 1.0 } else { t },
        2 => if t < x { t + 1.0 } else { t },
        _ => {
            let f = x - t; // signed fraction, |f| < 1
            let fa = if f < 0.0 { -f } else { f };
            let step = if x < 0.0 { -1.0 } else { 1.0 };
            if fa > 0.5 || (fa == 0.5 && (t as i32) % 2 != 0) { t + step } else { t }
        }
    };
    // Keep the sign of a zero result as the card does (-0.4 -> -0.0).
    Some(if r == 0.0 && x < 0.0 { -0.0 } else { r })
}

#[cfg(test)]
mod round_tests {
    use super::round_constant;

    #[test]
    fn constants_round_in_each_direction() {
        let r = |x: f32, m| round_constant(x, m).unwrap();
        assert_eq!((r(2.7, 1), r(-2.2, 1), r(2.0, 1)), (2.0, -3.0, 2.0));
        assert_eq!((r(2.2, 2), r(-2.7, 2)), (3.0, -2.0));
        assert_eq!((r(2.7, 3), r(-2.7, 3)), (2.0, -2.0));
        assert_eq!((r(2.5, 0), r(3.5, 0), r(-2.5, 0), r(2.6, 0)), (2.0, 4.0, -2.0, 3.0));
        assert!(r(-0.4, 3).is_sign_negative() && r(-0.4, 3) == 0.0);
        assert_eq!(r(1.0e10, 1), 1.0e10);
        assert!(round_constant(f32::NAN, 1).is_none());
    }
}

/// A LOP3 table with its second and third sources exchanged: bit i of
/// the table is the result for a = i.2, b = i.1, c = i.0, so the new
/// table at (a, b, c) is the old one at (a, c, b).
pub fn lop3_swap_bc(lut: u8) -> u8 {
    let mut out = 0u8;
    for i in 0..8u8 {
        let (a, b, c) = (i >> 2 & 1, i >> 1 & 1, i & 1);
        if lut >> (a << 2 | c << 1 | b) & 1 != 0 {
            out |= 1 << i;
        }
    }
    out
}

/// The magic number of unsigned division by a constant 1 < d < 2^31
/// that is not a power of two: (m, l) with l = ceil(log2 d) and
/// m = floor(2^(32+l) / d) + 1 - 2^32, so that with t = mulhi(m, n),
/// n / d = (t + ((n - t) >> 1)) >> (l - 1) for every 32-bit n.
fn udiv_magic(d: u32) -> (u32, u32) {
    let l = 32 - (d - 1).leading_zeros();
    let m = ((1u64 << (32 + l)) / d as u64 + 1 - (1u64 << 32)) as u32;
    (m, l)
}

/// The magic number and shift of signed division by a constant d,
/// 2 <= d < 2^31 (Hacker's Delight, figure 10-1): q = mulhi(M, n),
/// plus n if M is negative, shifted right arithmetically by s, plus
/// one if that is negative.
fn sdiv_magic(d: i32) -> (i32, u32) {
    const TWO31: u32 = 0x8000_0000;
    let ad = d.unsigned_abs();
    let t = TWO31.wrapping_add((d as u32) >> 31);
    let anc = t - 1 - t % ad;
    let mut p = 31u32;
    let (mut q1, mut r1) = (TWO31 / anc, TWO31 - (TWO31 / anc) * anc);
    let (mut q2, mut r2) = (TWO31 / ad, TWO31 - (TWO31 / ad) * ad);
    loop {
        p += 1;
        q1 = q1.wrapping_mul(2);
        r1 = r1.wrapping_mul(2);
        if r1 >= anc {
            q1 = q1.wrapping_add(1);
            r1 = r1.wrapping_sub(anc);
        }
        q2 = q2.wrapping_mul(2);
        r2 = r2.wrapping_mul(2);
        if r2 >= ad {
            q2 = q2.wrapping_add(1);
            r2 = r2.wrapping_sub(ad);
        }
        let delta = ad - r2;
        if !(q1 < delta || (q1 == delta && r1 == 0)) {
            break;
        }
    }
    (q2.wrapping_add(1) as i32, p - 32)
}

#[cfg(test)]
mod division_tests {
    use super::{sdiv_magic, udiv_magic};
    use alloc::vec::Vec;

    fn samples() -> Vec<u32> {
        let mut v: Vec<u32> = (0..4096).collect();
        let mut x = 0x1234_5678u32;
        for _ in 0..20000 {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            v.push(x);
        }
        v.extend([u32::MAX, u32::MAX - 1, 0x8000_0000, 0x7fff_ffff, 0x8000_0001]);
        v
    }

    #[test]
    fn unsigned_magic_divides_like_division() {
        for d in [3u32, 5, 6, 7, 9, 10, 12, 25, 100, 641, 1000, 65537, 0x7fff_ffff, 0x4000_0001] {
            let (m, l) = udiv_magic(d);
            for n in samples() {
                let t = ((m as u64 * n as u64) >> 32) as u32;
                let q = (t + ((n - t) >> 1)) >> (l - 1);
                assert_eq!(q, n / d, "{n} / {d}");
            }
        }
    }

    #[test]
    fn signed_magic_divides_like_division() {
        for d in [3i32, 5, 6, 7, 9, 10, 12, 25, 100, 641, 1000, 65537, 0x7fff_ffff] {
            let (m, s) = sdiv_magic(d);
            for n in samples() {
                let n = n as i32;
                let mut q = ((m as i64 * n as i64) >> 32) as i32;
                if m < 0 {
                    q = q.wrapping_add(n);
                }
                q >>= s;
                q = q.wrapping_add(((q as u32) >> 31) as i32);
                assert_eq!(q, n.wrapping_div(d), "{n} / {d}");
            }
        }
    }
}

#[cfg(test)]
mod read_scoreboard_tests {
    use super::schedule;
    use crate::encode::{Mem, Op, Src};

    /// The shape HDRP's compute shader faulted on: two LDCs indexed by
    /// one register, each holding a read scoreboard, then a write to the
    /// register. The write must wait for both reads, not just the last.
    #[test]
    fn an_overwrite_waits_for_every_pending_read() {
        let r13 = 13u8;
        let ops = [
            Op::Mov { dst: r13, src: Src::Imm(0xb0) },
            Op::Ldc { dst: 26, cb: 6, offset: 0, mem: Mem::B64, index: r13 },
            Op::Ldc { dst: 28, cb: 6, offset: 8, mem: Mem::B64, index: r13 },
            Op::Mov { dst: r13, src: Src::Imm(0x6a) },
            Op::IMad { dst: 30, a: Src::R(26), b: Src::R(28), c: Src::R(13), signed: false },
            Op::Exit,
        ];
        let out = schedule(&ops).unwrap();
        let ldcs: alloc::vec::Vec<u8> = out.iter()
            .filter(|i| matches!(i.op, Op::Ldc { .. }))
            .map(|i| i.deps.rd.expect("an LDC whose index is overwritten holds a read scoreboard"))
            .collect();
        assert_eq!(ldcs.len(), 2);
        assert_ne!(ldcs[0], ldcs[1]);
        let write = out.iter()
            .find(|i| matches!(i.op, Op::Mov { dst: 13, src: Src::Imm(0x6a) }))
            .unwrap();
        for b in ldcs {
            assert!(write.deps.wait & (1 << b) != 0,
                    "the write to R13 waits {:#08b}, not for read scoreboard {b}", write.deps.wait);
        }
    }
}

#[cfg(test)]
mod holes {
    use super::*;

    /// v1 is read in the else-branch only: dead through the then-branch
    /// before it, where v4 and v5 live and die.
    fn if_else() -> Vec<Ir> {
        vec![
            Ir::Mov { dst: 1, src: Val::Imm(1) },
            Ir::Mov { dst: 2, src: Val::Imm(2) },
            Ir::SetP { dst: 3, a: Val::V(2), b: Val::Imm(0), cmp: Cmp::F(FCmp::OrdLt) },
            Ir::Bra { to: 1, cond: Some((3, false)) },
            Ir::Label(0),
            Ir::FAdd { dst: 4, a: Val::V(2), b: Val::Imm(0x3f80_0000), sat: false },
            Ir::FAdd { dst: 5, a: Val::V(4), b: Val::V(4), sat: false },
            Ir::Copy { moves: vec![(6, Val::V(5))] },
            Ir::Bra { to: 2, cond: None },
            Ir::Label(1),
            Ir::Copy { moves: vec![(6, Val::V(1))] },
            Ir::Label(2),
            Ir::Out { vals: vec![(0, Val::V(6))] },
        ]
    }

    #[test]
    fn a_value_read_in_the_else_branch_only_is_dead_through_the_then_branch() {
        let (_, _, holes) = last_uses(&if_else());
        // From the then-branch's label to the else-branch's, where it is
        // read again.
        assert_eq!(holes.get(&4), Some(&vec![(1, 9)]), "{holes:?}");
    }

    #[test]
    fn the_then_branch_borrows_its_register() {
        let ir = if_else();
        let a = allocate(&ir, false).unwrap();
        assert!(a.reg[&4] == a.reg[&1] || a.reg[&5] == a.reg[&1],
                "nothing in the then-branch took R{} from v1: {:?}", a.reg[&1], a.reg);
        // And everything live at once has a register of its own.
        assert_ne!(a.reg[&1], a.reg[&2]);
        assert_ne!(a.reg[&4], a.reg[&2]);
        assert_eq!(check::check_allocation(&ir, &a), Ok(()));
    }

    /// Two variables written and read by turns: v1 alive at 0-1 and
    /// 4-5, v2 at 2-3 and 6-7. Neither's life lies inside a hole of the
    /// other's, and they are never alive together.
    fn by_turns() -> Vec<Ir> {
        let one = 0x3f80_0000;
        vec![
            Ir::Copy { moves: vec![(1, Val::Imm(one))] },
            Ir::FAdd { dst: 10, a: Val::V(1), b: Val::Imm(one), sat: false },
            Ir::Copy { moves: vec![(2, Val::Imm(one))] },
            Ir::FAdd { dst: 11, a: Val::V(2), b: Val::V(10), sat: false },
            Ir::Copy { moves: vec![(1, Val::V(11))] },
            Ir::FAdd { dst: 12, a: Val::V(1), b: Val::Imm(one), sat: false },
            Ir::Copy { moves: vec![(2, Val::V(12))] },
            Ir::FAdd { dst: 13, a: Val::V(2), b: Val::Imm(one), sat: false },
            Ir::Out { vals: vec![(0, Val::V(13))] },
        ]
    }

    #[test]
    fn values_alive_by_turns_share_a_register() {
        let ir = by_turns();
        let a = allocate(&ir, false).unwrap();
        assert!(a.without_holes.is_none(), "{:?}", a.without_holes);
        assert_eq!(a.reg[&1], a.reg[&2], "{:?}", a.reg);
        assert_eq!(check::check_allocation(&ir, &a), Ok(()));
    }

    /// A phi set on both ways into a block: the first copy hands its
    /// source's register to the phi, and the second's source is made in
    /// the phi's register, which sleeps meanwhile. Neither copy is a
    /// move.
    #[test]
    fn what_a_copy_hands_to_a_sleeping_phi_is_made_in_its_register() {
        let one = 0x3f80_0000;
        let ir = vec![
            Ir::Mov { dst: 1, src: Val::Imm(one) },
            Ir::SetP { dst: 3, a: Val::V(1), b: Val::Imm(0), cmp: Cmp::F(FCmp::OrdLt) },
            Ir::Bra { to: 1, cond: Some((3, false)) },
            Ir::Label(0),
            Ir::FAdd { dst: 4, a: Val::V(1), b: Val::Imm(one), sat: false },
            Ir::Copy { moves: vec![(6, Val::V(4))] },
            Ir::Bra { to: 2, cond: None },
            Ir::Label(1),
            Ir::FMul { dst: 2, a: Val::V(1), b: Val::Imm(one), rnd: Round::NearestEven, ftz: false },
            Ir::FAdd { dst: 5, a: Val::V(2), b: Val::V(1), sat: false },
            Ir::Copy { moves: vec![(6, Val::V(5))] },
            Ir::Label(2),
            Ir::Out { vals: vec![(0, Val::V(6))] },
        ];
        let a = allocate(&ir, false).unwrap();
        assert!(a.without_holes.is_none(), "{:?}", a.without_holes);
        assert_eq!((a.reg[&4], a.reg[&5]), (a.reg[&6], a.reg[&6]), "{:?}", a.reg);
        let r = a.reg[&6];
        assert!(!a.out.iter().any(|o| matches!(o, Op::Mov { dst, .. } if *dst == r)), "a move into the phi's R{r}");
        assert_eq!(check::check_allocation(&ir, &a), Ok(()));
    }

    /// The check itself: the same allocation with a value moved into a
    /// register another is alive in is refused, and says which.
    #[test]
    fn two_values_alive_in_one_register_are_found() {
        let ir = by_turns();
        let mut a = allocate(&ir, false).unwrap();
        // v10 is alive from 1 to 3, v2 from 2.
        let r = a.reg[&2];
        a.reg.insert(10, r);
        let found = check::check_allocation(&ir, &a);
        assert!(found.as_ref().is_err_and(|e| e.contains(&alloc::format!("R{r} "))), "{found:?}");
    }
}

#[cfg(test)]
mod lives_tests {
    use super::*;
    extern crate std;

    /// `lives` as it was, with ordered sets: what the bits must agree
    /// with.
    #[allow(clippy::type_complexity)]
    fn lives_by_sets(ir: &[Ir]) -> (BTreeMap<V, usize>, BTreeMap<V, usize>, BTreeMap<V, Vec<(usize, usize)>>) {
        // Blocks: [start, end) positions, split at labels.
        let mut starts = vec![0usize];
        for (k, i) in ir.iter().enumerate() {
            if let Ir::Label(_) = i {
                if k != 0 {
                    starts.push(k);
                }
            }
        }
        let n = starts.len();
        let end = |b: usize| if b + 1 < n { starts[b + 1] } else { ir.len() };
        let mut block_of_label: BTreeMap<u32, usize> = BTreeMap::new();
        for (b, st) in starts.iter().enumerate() {
            if let Some(Ir::Label(l)) = ir.get(*st) {
                block_of_label.insert(*l, b);
            }
        }
        let mut succ: Vec<Vec<usize>> = vec![Vec::new(); n];
        for b in 0..n {
            let mut falls = true;
            for i in &ir[starts[b]..end(b)] {
                if let Ir::Bra { to, cond } = i {
                    if let Some(t) = block_of_label.get(to) {
                        succ[b].push(*t);
                    }
                    if cond.is_none() {
                        falls = false;
                    }
                }
            }
            if falls && b + 1 < n {
                succ[b].push(b + 1);
            }
        }
        let mut gen: Vec<BTreeSet<V>> = vec![BTreeSet::new(); n];
        let mut kill: Vec<BTreeSet<V>> = vec![BTreeSet::new(); n];
        for b in 0..n {
            for i in &ir[starts[b]..end(b)] {
                for u in uses(i) {
                    if !kill[b].contains(&u) {
                        gen[b].insert(u);
                    }
                }
                kill[b].extend(defs(i));
            }
        }
        let mut live_in: Vec<BTreeSet<V>> = vec![BTreeSet::new(); n];
        let mut live_out: Vec<BTreeSet<V>> = vec![BTreeSet::new(); n];
        loop {
            let mut changed = false;
            for b in (0..n).rev() {
                let mut out: BTreeSet<V> = BTreeSet::new();
                for s in &succ[b] {
                    for v in &live_in[*s] {
                        out.insert(*v);
                    }
                }
                let mut inn: BTreeSet<V> = BTreeSet::new();
                for v in &out {
                    if !kill[b].contains(v) {
                        inn.insert(*v);
                    }
                }
                inn.extend(gen[b].iter().copied());
                if out != live_out[b] || inn != live_in[b] {
                    live_out[b] = out;
                    live_in[b] = inn;
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        // Each value's runs of positions where it holds something: read
        // there, written there, or needed after - walked back through each
        // block from what it is live out of.
        //
        // Going back, a value held at k + 1 and not at k can only be one
        // k + 1 wrote: what is live into k + 1 is live out of k, so held at
        // k too. And a run can only open where a value is read or written,
        // or at the block's end for what it is live out of. So each step
        // looks at the instruction's own values, not at everything live.
        let mut runs: BTreeMap<V, Vec<(usize, usize)>> = BTreeMap::new();
        for b in 0..n {
            if starts[b] == end(b) {
                continue;
            }
            let mut live: BTreeSet<V> = live_out[b].clone();
            // Inserted one by one: collected, the map's sort keeps a page of
            // scratch on the stack, and the probe for it is not in the
            // driver's DLL (__chkstk).
            let mut open: BTreeMap<V, usize> = BTreeMap::new();
            for v in &live {
                open.insert(*v, end(b) - 1);
            }
            let mut wrote: Vec<V> = Vec::new();
            for k in (starts[b]..end(b)).rev() {
                let made = defs(&ir[k]);
                for d in &made {
                    live.remove(d);
                }
                let read = uses(&ir[k]);
                live.extend(read.iter().copied());
                // Held at k: live into it, or written by it.
                for v in wrote.drain(..) {
                    if !live.contains(&v) && !made.contains(&v) {
                        if let Some(e) = open.remove(&v) {
                            runs.entry(v).or_default().push((k + 1, e));
                        }
                    }
                }
                for v in read.iter().chain(made.iter()) {
                    open.entry(*v).or_insert(k);
                }
                wrote = made;
            }
            for (v, e) in open {
                runs.entry(v).or_default().push((starts[b], e));
            }
        }
        for rs in runs.values_mut() {
            rs.sort_unstable();
        }
        let mut last: BTreeMap<V, usize> = BTreeMap::new();
        for (k, i) in ir.iter().enumerate() {
            for u in uses(i) {
                let e = last.entry(u).or_insert(0);
                *e = (*e).max(k);
            }
        }
        for b in 0..n {
            for v in &live_out[b] {
                let e = last.entry(*v).or_insert(0);
                *e = (*e).max(end(b).saturating_sub(1));
            }
        }
        // Where each value's life begins: its first definition, or the start
        // of the first block it is live into - earlier, for a variable
        // first stored inside a loop but read after it.
        let mut first: BTreeMap<V, usize> = BTreeMap::new();
        for (k, i) in ir.iter().enumerate() {
            for d in defs(i) {
                first.entry(d).or_insert(k);
            }
        }
        for b in 0..n {
            for v in &live_in[b] {
                let e = first.entry(*v).or_insert(starts[b]);
                *e = (*e).min(starts[b]);
            }
        }
        (last, first, runs)
    }


    /// `drop_dead` as it was, a set of everything read for each pass.
    fn drop_dead_by_sets(ir: &mut Vec<Ir>) {
        loop {
            let mut read: BTreeSet<V> = BTreeSet::new();
            for i in ir.iter() {
                read.extend(uses(i));
            }
            let before = ir.len();
            let mut moves_dropped = false;
            for i in ir.iter_mut() {
                if let Ir::Copy { moves } = i {
                    let n = moves.len();
                    moves.retain(|(d, _)| read.contains(d));
                    moves_dropped |= moves.len() != n;
                }
            }
            ir.retain(|i| match i {
                Ir::Copy { moves } => !moves.is_empty(),
                Ir::Ast { .. } | Ir::Out { .. } | Ir::Label(_) | Ir::Bra { .. } | Ir::Kill { .. }
                | Ir::BSsy { .. } | Ir::BSync { .. } | Ir::Break { .. } | Ir::BClear { .. } | Ir::Nop => true,
                // A geometry shader's emits and its last OUT.
                Ir::Emit { .. } | Ir::OutFinal { .. } => true,
                // Memory writes and barriers do something whether or not
                // their result is read.
                Ir::Stg { .. } | Ir::Sts { .. } | Ir::AtomG { .. } | Ir::AtomS { .. } | Ir::Bar
                | Ir::MemBar { .. } | Ir::CCtl { .. } => true,
                Ir::Su { op: SuOp::St { .. } | SuOp::Atom { .. }, .. } => true,
                other => defs(other).iter().any(|v| read.contains(v)),
            });
            if ir.len() == before && !moves_dropped {
                return;
            }
        }
    }

    /// Every module of the corpus that compiles with the plain bindings:
    /// the operations the allocator is given have the same lives by bits
    /// as by sets.
    #[test]
    fn lives_by_bits_are_lives_by_sets() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus");
        let (mut seen, mut dropped) = (0, 0);
        for e in std::fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            if p.extension().is_none_or(|x| x != "spv") {
                continue;
            }
            let b = std::fs::read(&p).unwrap();
            let w: Vec<u32> = b.chunks(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
            let _ = compile_seen(&w, &|set, binding, kind| match kind {
                Kind::Texture => Some(((1 + set) as u8, (4 * binding) as u16)),
                Kind::Uniform => Some(((5 + binding) as u8, 0)),
                Kind::Push => Some((0, 0)),
                Kind::Storage | Kind::UniformMemory => Some(((1 + set) as u8, (16 * binding) as u16)),
                Kind::DynamicOffset => None,
            }, &[], Options::default(), &mut |ir, _| {
                assert!(lives(ir) == lives_by_sets(ir), "{}", p.display());
                // And with every other operation's results unread, the
                // same operations are dropped either way.
                let mut cut: Vec<Ir> = ir.iter().enumerate()
                    .filter(|(k, i)| k % 2 == 0 || defs(i).is_empty() || matches!(i, Ir::Copy { .. }))
                    .map(|(_, i)| i.clone()).collect();
                let mut by_sets = cut.clone();
                let before = cut.len();
                drop_dead(&mut cut);
                drop_dead_by_sets(&mut by_sets);
                assert!(alloc::format!("{cut:?}") == alloc::format!("{by_sets:?}"), "{}", p.display());
                dropped += before - cut.len();
                seen += 1;
            });
        }
        assert!(seen >= 30 && dropped >= 100, "{seen} modules compared, {dropped} operations dropped");
    }
}
