//! Depth and stencil: the zeta buffer, the layout it has to be in, and
//! the state that tests against it.
//!
//! ## What the hardware requires
//!
//! The 3D class's depth target - the "zeta" buffer, `SET_ZT_*` - has no
//! pitch-linear form at all. `SET_COLOR_TARGET_MEMORY` has a LAYOUT bit
//! that picks pitch or block-linear; `SET_ZT_*` has only
//! `SET_ZT_BLOCK_SIZE`, the block's width, height and depth in GOBs, and
//! a width in texels (clc797.h). NVK asserts a depth image is never
//! linear ("Depth and stencil are never linear", nvk_cmd_draw.c,
//! `nvk_rendering_linear`), and its format table refuses linear tiling
//! for every depth format.
//!
//! And a zeta buffer and a pitch-linear colour target do not go
//! together. Mesa's Gallium driver for these cards binds no zeta buffer
//! at all when any colour buffer is linear (nvc0_state_validate.c,
//! `nvc0_validate_fb`: `if (fb->zsbuf.texture && !cbuf_is_linear)`),
//! and NVK, given a linear colour attachment beside a depth attachment,
//! renders into a block-linear "tiled shadow" of the colour image and
//! copies it in and out around the pass (`linear_tiled_shadow`). This
//! driver's images are all linear, so it does what NVK does.
//!
//! ## The layout
//!
//! Block-linear, as nil (Mesa's image layout library, MIT) lays out a 2D
//! image of one level, one layer, one sample: memory is a row-major
//! array of blocks, each block a column of GOBs, each GOB 64 bytes wide
//! and 8 rows tall (512 bytes, its bytes swizzled inside - which only
//! matters to a processor reading it, and nothing here does). Blocks
//! are one GOB wide; how many GOBs tall is chosen from the height the
//! way NVIDIA's own driver chooses it (nil's `Tiling::choose`, from
//! reverse engineering), then clamped so a block is never more than
//! twice the image (`Tiling::clamp`).
//!
//! ## The page kind
//!
//! On Turing and Ampere a depth surface's pages carry a PTE kind naming
//! its format - Z16, S8Z24, ZF32_X24S8 - except plain 32-bit float
//! depth, which is generic memory; uncompressed, those are 0x01, 0x03,
//! 0x04 and 0x06 (dev_mmu.h for TU102, which NVK uses for every class
//! from Turing to before Blackwell; nil's `tu102_choose_pte_kind`).
//! Colour stays generic memory, block-linear or not.

use crate::gpfifo::{header, GR_SUBCHANNEL};

// ---- the layout --------------------------------------------------------

/// A GOB: 64 bytes by 8 rows on every generation since Fermi.
pub const GOB_BYTES: u32 = 64;
pub const GOB_ROWS: u32 = 8;

/// A 2D block-linear surface of one level, one layer, one sample.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct BlockLinear {
    /// Block height in GOBs, log 2 - the `HEIGHT` of every BLOCK_SIZE
    /// field (0 one GOB .. 5 thirty-two).
    pub y_log2: u32,
    /// Bytes from one row of blocks' first row to the next row's - a
    /// whole number of GOBs across. The depth and colour targets take
    /// it divided by the texel size as their width.
    pub row_stride: u32,
    /// The height padded to whole blocks.
    pub rows: u32,
    /// Bytes the surface takes, a multiple of `align`.
    pub size: u64,
    /// Where it may start: a whole block, and at least a page.
    pub align: u32,
}

/// ceil(log2(n)) for n >= 1.
fn ceil_log2(n: u32) -> u32 {
    if n <= 1 { 0 } else { 32 - (n - 1).leading_zeros() }
}

impl BlockLinear {
    /// nil's layout for a `width` x `height` image of `texel`-byte
    /// texels: `Tiling::choose` for a 2D image (the block height from
    /// the pixel height), `Tiling::clamp` (no taller than the image's
    /// GOBs, rounded up to a power of two), the level padded to whole
    /// blocks, and `new_tiled`'s alignment - a block, at least 4 KiB.
    pub fn new(width: u32, height: u32, texel: u32) -> BlockLinear {
        let chosen = match height {
            86.. => 4,
            43.. => 3,
            22.. => 2,
            11.. => 1,
            _ => 0,
        };
        let y_log2 = chosen.min(ceil_log2(height.div_ceil(GOB_ROWS).max(1)));
        let block_rows = GOB_ROWS << y_log2;
        let row_stride = (width * texel).next_multiple_of(GOB_BYTES);
        let rows = height.max(1).next_multiple_of(block_rows);
        let block = GOB_BYTES * block_rows;
        let align = block.max(4096);
        let size = (row_stride as u64 * rows as u64).next_multiple_of(align as u64);
        BlockLinear { y_log2, row_stride, rows, size, align }
    }

    /// The BLOCK_SIZE word every method family shares: width one GOB
    /// (3:0 = 0), height (7:4), depth one GOB (11:8 = 0).
    pub fn block_size(&self) -> u32 {
        self.y_log2 << 4
    }
}

// ---- formats and kinds -------------------------------------------------

/// `SET_ZT_FORMAT` values (clc797.h), named as the class names them. A
/// Vulkan format's name lists components from the lowest bits, NVIDIA's
/// from the highest: VK_FORMAT_D24_UNORM_S8_UINT is S8Z24 (nil's table:
/// PIPE_FORMAT_Z24_UNORM_S8_UINT -> S8Z24).
pub const ZT_Z16: u32 = 0x13;
pub const ZT_S8Z24: u32 = 0x16;
pub const ZT_ZF32: u32 = 0x0a;
pub const ZT_ZF32_X24S8: u32 = 0x19;

/// Uncompressed PTE kinds from Turing on (dev_mmu.h, TU102).
pub const KIND_Z16: u8 = 0x01;
pub const KIND_S8Z24: u8 = 0x03;
pub const KIND_ZF32_X24S8: u8 = 0x04;
pub const KIND_GENERIC: u8 = 0x06;

/// What a depth format is to the card: bytes a texel, SET_ZT_FORMAT,
/// the page kind, and whether it holds stencil and float depth.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct ZetaFormat {
    pub texel: u32,
    pub zt: u32,
    pub kind: u8,
    pub stencil: bool,
    pub float: bool,
}

pub const D16: ZetaFormat = ZetaFormat { texel: 2, zt: ZT_Z16, kind: KIND_Z16, stencil: false, float: false };
pub const D24S8: ZetaFormat = ZetaFormat { texel: 4, zt: ZT_S8Z24, kind: KIND_S8Z24, stencil: true, float: false };
pub const D32: ZetaFormat = ZetaFormat { texel: 4, zt: ZT_ZF32, kind: KIND_GENERIC, stencil: false, float: true };
/// Eight bytes a texel (nil: Z32_FLOAT_S8X24_UINT is a 64-bit format).
pub const D32S8: ZetaFormat = ZetaFormat { texel: 8, zt: ZT_ZF32_X24S8, kind: KIND_ZF32_X24S8, stencil: true, float: true };

// ---- the methods -------------------------------------------------------

/// The zeta target: `SET_ZT_A` (address upper 7:0) then B (lower),
/// FORMAT, BLOCK_SIZE and ARRAY_PITCH (bytes / 4), consecutive.
pub const SET_ZT_A: u32 = 0x0fe0;
/// Target count in bit 0.
pub const SET_ZT_SELECT: u32 = 0x1538;
/// WIDTH (27:0, texels - the row stride over the texel size, since the
/// hardware has no tile width; NVK), HEIGHT, then SIZE_C: THIRD_DIMENSION
/// 15:0 with CONTROL 16 = 0, the third dimension is the array size.
pub const SET_ZT_SIZE_A: u32 = 0x1228;
pub const SET_ZT_LAYER: u32 = 0x179c;
pub const SET_ZT_READ_ONLY: u32 = 0x07f8;
pub const SET_ZT_SPARSE: u32 = 0x1208;
pub const SET_Z_COMPRESSION: u32 = 0x19cc;
/// `SET_COLOR_COMPRESSION(0)`: colour target 0's compression enable.
pub const SET_COLOR_COMPRESSION: u32 = 0x19e0;
pub const SET_STENCIL_COMPRESSION: u32 = 0x111c;
/// No zcull region active (NVK's word when it has no zcull storage),
/// and zcull itself off: nothing culls against storage never set up.
pub const SET_ACTIVE_ZCULL_REGION: u32 = 0x1590;
pub const NO_ZCULL_REGION: u32 = 0x3f;
pub const SET_ZCULL: u32 = 0x1968;

/// Clears: the depth clear value is an f32 whatever the format, the
/// stencil one a byte; `CLEAR_SURFACE`'s Z_ENABLE is bit 0, STENCIL bit 1.
pub const SET_Z_CLEAR_VALUE: u32 = 0x0d90;
pub const SET_STENCIL_CLEAR_VALUE: u32 = 0x0da0;
pub const CLEAR_Z: u32 = 1 << 0;
pub const CLEAR_STENCIL: u32 = 1 << 1;

/// The tests.
pub const SET_DEPTH_TEST: u32 = 0x12cc;
pub const SET_DEPTH_WRITE: u32 = 0x12e8;
pub const SET_DEPTH_FUNC: u32 = 0x130c;
pub const SET_DEPTH_BOUNDS_TEST: u32 = 0x19bc;
/// MIN then MAX, f32s.
pub const SET_DEPTH_BOUNDS_MIN: u32 = 0x0f9c;
pub const SET_STENCIL_TEST: u32 = 0x1380;
/// Front face: OP_FAIL, OP_ZFAIL, OP_ZPASS, FUNC, FUNC_REF, FUNC_MASK,
/// MASK (the write mask) - seven consecutive methods.
pub const SET_STENCIL_OP_FAIL: u32 = 0x1384;
pub const SET_TWO_SIDED_STENCIL_TEST: u32 = 0x1594;
/// Back face: OP_FAIL, OP_ZFAIL, OP_ZPASS, FUNC consecutive here, and
/// FUNC_REF, MASK, FUNC_MASK consecutive (in that order) at 0x0f54.
pub const SET_BACK_STENCIL_OP_FAIL: u32 = 0x1598;
pub const SET_BACK_STENCIL_FUNC_REF: u32 = 0x0f54;

/// Depth bias: the enables for points, lines and polygons
/// (consecutive), the constant, slope and clamp factors as f32s, and
/// the control word - DEPTH_FORMAT_DEPENDENT true, the constant in the
/// format's least representable step, which is what Vulkan's default
/// representation means (NVK).
pub const SET_POLY_OFFSET_POINT: u32 = 0x0dc0;
pub const SET_DEPTH_BIAS: u32 = 0x15bc;
pub const SET_SLOPE_SCALE_DEPTH_BIAS: u32 = 0x156c;
pub const SET_DEPTH_BIAS_CLAMP: u32 = 0x187c;
pub const SET_DEPTH_BIAS_CONTROL: u32 = 0x1110;

/// Clip space depth is 0..w, Vulkan's (RANGE_ZERO_TO_POSITIVE_W).
pub const SET_VIEWPORT_Z_CLIP: u32 = 0x0d7c;
pub const Z_CLIP_ZERO_TO_W: u32 = 1;

/// A Vulkan compare op (VK_COMPARE_OP_NEVER 0 .. ALWAYS 7) as the
/// class's OGL encoding, 0x200 + op: NEVER 0x200, LESS 0x201, ...,
/// ALWAYS 0x207 (clc797.h; NVK's `vk_to_nv9097_compare_op`). The same
/// numbers serve the stencil functions.
pub const fn compare(op: u32) -> u32 {
    0x200 | (op & 7)
}

/// A Vulkan stencil op (KEEP 0 .. DECREMENT_AND_WRAP 7) as the class's
/// D3D encoding, op + 1: KEEP 1, ZERO 2, REPLACE 3, INCRSAT 4, DECRSAT
/// 5, INVERT 6, INCR 7, DECR 8 (NVK's `vk_to_nv9097_stencil_op`).
pub const fn stencil_op(op: u32) -> u32 {
    (op & 7) + 1
}

/// `SET_VIEWPORT_CLIP_CONTROL` for Vulkan's depth clamp and clip, as NVK
/// builds it (`nvk_flush_rs_state`) without the depth-range extensions:
///
/// - depth is clamped to [0, 1] at the end unless the format is float
///   (MIN_Z_ZERO_MAX_Z_ONE, bit 0), when clamping is off;
/// - Z_CLIP_RANGE (17:16): the viewport's min/max depth (1) when
///   clamping, unbounded (3) for float depth unclamped, else the field
///   above decides (0);
/// - PIXEL_MIN_Z and PIXEL_MAX_Z clamp (bits 3, 4), guardbands scale 256;
/// - GEOMETRY_CLIP (13:11) XYZ frustum (3) when depth clips, XY (2)
///   when not, with GEOMETRY_GUARDBAND_Z (2:1) tight (2) when clipping
///   so the geometry clipper does it, before any depth bias - NVK's
///   comment says why.
pub fn clip_control(clamp: bool, clip: bool, float_depth: bool) -> u32 {
    let zero_one = !float_depth;
    let min_z_zero_max_z_one = !clamp && zero_one;
    let range = if clamp { 1 } else if !zero_one { 3 } else { 0 };
    let (geometry, guardband_z) = if clip { (3, 2) } else { (2, 1) };
    (min_z_zero_max_z_one as u32) | (guardband_z << 1) | (1 << 3) | (1 << 4)
        | (geometry << 11) | (range << 16)
}

// ---- the targets -------------------------------------------------------

/// A zeta target, as `SET_ZT_*` takes it.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Zeta {
    pub va: u64,
    /// SET_ZT_FORMAT.
    pub format: u32,
    pub layout: BlockLinear,
    /// Bytes a texel, for the width in texels.
    pub texel: u32,
    pub height: u32,
}

impl Zeta {
    /// Every word that binds it, in a fixed order: the target, the
    /// count, the size, layer zero, writable, uncompressed, not sparse,
    /// and no zcull.
    pub fn emit(&self, m: &mut dyn FnMut(u32, &[u32])) {
        m(SET_ZT_A, &[(self.va >> 32) as u32 & 0xff, self.va as u32, self.format,
                      self.layout.block_size(), (self.layout.size >> 2) as u32]);
        m(SET_ZT_SELECT, &[1]);
        m(SET_ZT_SIZE_A, &[self.layout.row_stride / self.texel, self.height, 1]);
        m(SET_ZT_LAYER, &[0]);
        m(SET_ZT_READ_ONLY, &[0]);
        m(SET_Z_COMPRESSION, &[0]);
        m(SET_STENCIL_COMPRESSION, &[0]);
        m(SET_ZT_SPARSE, &[0]);
        m(SET_ACTIVE_ZCULL_REGION, &[NO_ZCULL_REGION]);
        m(SET_ZCULL, &[0]);
    }
}

/// SET_COLOR_TARGET_MEMORY for a block-linear colour target: block
/// width and depth one GOB, the height, LAYOUT_BLOCKLINEAR (bit 12
/// clear), the third dimension an array size (bit 16 clear).
pub fn block_linear_memory(layout: &BlockLinear) -> u32 {
    layout.block_size()
}

/// The words binding no zeta target - exactly what the colour-only
/// streams have always sent.
pub fn no_zeta(m: &mut dyn FnMut(u32, &[u32])) {
    m(SET_ZT_SELECT, &[0]);
}

/// What a pass renders into: one colour target (pitch-linear, or
/// block-linear beside a zeta target; or DISABLED, format 0, for a pass
/// with none) and the zeta target, if any.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Targets {
    pub color: crate::gpfifo::ClearTarget,
    pub format: u32,
    /// SET_COLOR_TARGET_MEMORY, as `Draw::target_memory`.
    pub memory: u32,
    pub zeta: Option<Zeta>,
}

impl Targets {
    /// The words binding them, as a draw binds them: one colour target,
    /// then the zeta target or none.
    pub fn emit(&self, m: &mut dyn FnMut(u32, &[u32])) {
        use crate::gpfifo::{GR_SET_COLOR_TARGET, GR_SET_CT_SELECT};
        let c = &self.color;
        m(GR_SET_CT_SELECT, &[1]);
        m(GR_SET_COLOR_TARGET, &[(c.va >> 32) as u32 & 0xff, c.va as u32, c.pitch, c.height, self.format,
                                 self.memory, 1, 0, 0]);
        // A block-linear target uncompressed, as NVK says per image: its
        // pages are generic memory, which has no compression tags.
        if self.memory & crate::gpfifo::GR_LAYOUT_PITCH == 0 && self.format != 0 {
            m(SET_COLOR_COMPRESSION, &[0]);
        }
        match &self.zeta {
            Some(z) => z.emit(m),
            None => no_zeta(m),
        }
    }
}

/// What a clear writes: the colour (four f32s as bits), the depth, the
/// stencil value - each only when given.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Clear {
    pub rgba: Option<[u32; 4]>,
    pub depth: Option<f32>,
    pub stencil: Option<u32>,
}

impl Clear {
    /// CLEAR_SURFACE's word: Z (bit 0), STENCIL (1), R, G, B, A (2-5) of
    /// colour target 0.
    pub fn word(&self) -> u32 {
        let mut w = 0;
        if self.depth.is_some() {
            w |= CLEAR_Z;
        }
        if self.stencil.is_some() {
            w |= CLEAR_STENCIL;
        }
        if self.rgba.is_some() {
            w |= crate::gpfifo::GR_CLEAR_RGBA;
        }
        w
    }

    /// The state a clear of `clip` (x, y, width, height) sets before its
    /// CLEAR_SURFACE: the values, the surface clip that bounds it with
    /// the control word zero (as `gr_clear_as`), the targets, one sample
    /// and render-always.
    pub fn emit(&self, t: &Targets, clip: (u32, u32, u32, u32), m: &mut dyn FnMut(u32, &[u32])) {
        use crate::gpfifo::*;
        let (x, y, w, h) = clip;
        if let Some(rgba) = self.rgba {
            m(GR_SET_COLOR_CLEAR_VALUE, &rgba);
        }
        if let Some(z) = self.depth {
            m(SET_Z_CLEAR_VALUE, &[z.to_bits()]);
        }
        if let Some(s) = self.stencil {
            m(SET_STENCIL_CLEAR_VALUE, &[s & 0xff]);
        }
        m(GR_SET_SURFACE_CLIP, &[(x & 0xffff) | (w << 16), (y & 0xffff) | (h << 16)]);
        m(GR_SET_CLEAR_SURFACE_CONTROL, &[0]);
        t.emit(m);
        m(GR_SET_ANTI_ALIAS, &[0]);
        m(GR_SET_RENDER_ENABLE_OVERRIDE, &[GR_OVERRIDE_ALWAYS]);
    }
}

/// A clear of any of a pass's targets, every word sent: the general
/// `gr_clear_as`, released through the report semaphore the same way.
pub fn gr_clear_targets(class_engine: u32, t: &Targets, clip: (u32, u32, u32, u32), c: &Clear,
                        semaphore_va: u64, payload: u32) -> alloc::vec::Vec<u32> {
    use crate::gpfifo::*;
    let mut w = alloc::vec::Vec::with_capacity(64);
    let mut m = |method: u32, data: &[u32]| {
        w.push(header(method, data.len() as u32, GR_SUBCHANNEL));
        w.extend_from_slice(data);
    };
    m(SET_OBJECT, &[class_engine]);
    c.emit(t, clip, &mut m);
    m(GR_CLEAR_SURFACE, &[c.word()]);
    m(GR_REPORT_SEMAPHORE_A, &[((semaphore_va >> 32) & 0xff) as u32, semaphore_va as u32, payload,
                               GR_REPORT_D_RELEASE_ONE_WORD]);
    w
}

// ---- the tests' state --------------------------------------------------

/// One face's stencil state, in Vulkan's terms.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Face {
    /// VkStencilOp values.
    pub fail: u32,
    pub pass: u32,
    pub depth_fail: u32,
    /// VkCompareOp.
    pub compare: u32,
    pub compare_mask: u32,
    pub write_mask: u32,
    pub reference: u32,
}

impl Face {
    /// Keep everything, always pass.
    pub const KEEP: Face = Face { fail: 0, pass: 0, depth_fail: 0, compare: 7, compare_mask: 0xff,
                                  write_mask: 0xff, reference: 0 };
}

/// Everything a draw tests against the zeta buffer, and how its depth
/// is clipped, clamped and biased.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Depth {
    pub test: bool,
    pub write: bool,
    /// VkCompareOp.
    pub compare: u32,
    pub bounds_test: bool,
    pub bounds: (f32, f32),
    pub stencil_test: bool,
    pub front: Face,
    pub back: Face,
    pub bias: bool,
    /// Constant, clamp, slope.
    pub bias_factors: [f32; 3],
    pub clamp: bool,
    pub clip: bool,
    /// The depth attachment's format is floating point.
    pub float_depth: bool,
}

impl Depth {
    /// No tests, no bias, depth clipped and not clamped: a draw with no
    /// depth attachment, and Vulkan's defaults.
    pub const OFF: Depth = Depth {
        test: false, write: false, compare: 7, bounds_test: false, bounds: (0.0, 1.0),
        stencil_test: false, front: Face::KEEP, back: Face::KEEP, bias: false,
        bias_factors: [0.0; 3], clamp: false, clip: true, float_depth: false,
    };

    /// Every word of it, in a fixed order. Sent whole: the shadow drops
    /// what has not changed.
    pub fn emit(&self, m: &mut dyn FnMut(u32, &[u32])) {
        m(SET_DEPTH_TEST, &[self.test as u32]);
        m(SET_DEPTH_WRITE, &[self.write as u32]);
        m(SET_DEPTH_FUNC, &[compare(self.compare)]);
        m(SET_DEPTH_BOUNDS_TEST, &[self.bounds_test as u32]);
        m(SET_DEPTH_BOUNDS_MIN, &[self.bounds.0.to_bits(), self.bounds.1.to_bits()]);
        m(SET_STENCIL_TEST, &[self.stencil_test as u32]);
        let f = &self.front;
        m(SET_STENCIL_OP_FAIL, &[stencil_op(f.fail), stencil_op(f.depth_fail), stencil_op(f.pass),
                                 compare(f.compare), f.reference & 0xff, f.compare_mask & 0xff,
                                 f.write_mask & 0xff]);
        m(SET_TWO_SIDED_STENCIL_TEST, &[1]);
        let b = &self.back;
        m(SET_BACK_STENCIL_OP_FAIL, &[stencil_op(b.fail), stencil_op(b.depth_fail), stencil_op(b.pass),
                                      compare(b.compare)]);
        m(SET_BACK_STENCIL_FUNC_REF, &[b.reference & 0xff, b.write_mask & 0xff, b.compare_mask & 0xff]);
        let on = self.bias as u32;
        m(SET_POLY_OFFSET_POINT, &[on, on, on]);
        let [constant, clamp, slope] = self.bias_factors;
        m(SET_DEPTH_BIAS, &[constant.to_bits()]);
        m(SET_SLOPE_SCALE_DEPTH_BIAS, &[slope.to_bits()]);
        m(SET_DEPTH_BIAS_CLAMP, &[clamp.to_bits()]);
        m(SET_DEPTH_BIAS_CONTROL, &[1]);
        m(SET_VIEWPORT_Z_CLIP, &[Z_CLIP_ZERO_TO_W]);
        m(crate::gpfifo::draw::SET_VIEWPORT_CLIP_CONTROL,
          &[clip_control(self.clamp, self.clip, self.float_depth)]);
    }
}

/// `emit`'s words as a stream of their own.
pub fn words(emit: impl FnOnce(&mut dyn FnMut(u32, &[u32]))) -> alloc::vec::Vec<u32> {
    let mut w = alloc::vec::Vec::new();
    let mut m = |method: u32, data: &[u32]| {
        w.push(header(method, data.len() as u32, GR_SUBCHANNEL));
        w.extend_from_slice(data);
    };
    emit(&mut m);
    w
}

// ---- the copy engine, block-linear -------------------------------------

/// `NVC7B5_SET_SRC_BLOCK_SIZE`, then SRC WIDTH, HEIGHT, DEPTH, LAYER;
/// the origin of the rectangle at `SRC_ORIGIN_X`/`_Y`. The destination's
/// the same at 0x70c and 0x74c (clc7b5.h).
pub const CE_SET_SRC_BLOCK_SIZE: u32 = 0x0728;
pub const CE_SRC_ORIGIN_X: u32 = 0x0744;
pub const CE_SET_DST_BLOCK_SIZE: u32 = 0x070c;
pub const CE_DST_ORIGIN_X: u32 = 0x074c;
/// GOB_HEIGHT_FERMI_8 in BLOCK_SIZE's 15:12.
pub const CE_GOB_HEIGHT_8: u32 = 1 << 12;
/// LAUNCH_DMA's SRC_MEMORY_LAYOUT (bit 7) and DST_MEMORY_LAYOUT (bit 8):
/// set is PITCH, clear BLOCKLINEAR.
pub const CE_SRC_PITCH: u32 = 1 << 7;
pub const CE_DST_PITCH: u32 = 1 << 8;

/// One side of a copy: pitch-linear at an address and pitch, or a
/// block-linear surface and the texel the rectangle starts at.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Side {
    /// The address of the rectangle's first byte, and the row pitch.
    Pitch { va: u64, pitch: u32 },
    /// The surface's base, its layout and height, and where in it the
    /// rectangle starts - x in bytes.
    Block { va: u64, layout: BlockLinear, height: u32, x_bytes: u32, y: u32 },
}

/// A rectangle of `line_bytes` by `lines` from one surface to another by
/// the copy engine, either side pitch or block-linear - NVK's
/// `nouveau_copy_rect` without component remapping, so every X is in
/// bytes and a block-linear side's width is its row stride in bytes. A
/// one-word semaphore release when it has landed, as `ce_copy_rect`.
#[allow(clippy::too_many_arguments)]
pub fn ce_copy(class_engine: u32, src: Side, dst: Side, line_bytes: u32, lines: u32,
               semaphore_va: u64, payload: u32) -> alloc::vec::Vec<u32> {
    use crate::gpfifo::{CE_LAUNCH, CE_LAUNCH_BLIT, CE_OFFSET_IN_UPPER, CE_SEMAPHORE_A,
                        COPY_SUBCHANNEL, SET_OBJECT};
    let mut w = alloc::vec::Vec::with_capacity(40);
    let mut m = |method: u32, data: &[u32]| {
        w.push(header(method, data.len() as u32, COPY_SUBCHANNEL));
        w.extend_from_slice(data);
    };
    let (src_va, src_pitch) = match src {
        Side::Pitch { va, pitch } => (va, pitch),
        Side::Block { va, layout, .. } => (va, layout.row_stride),
    };
    let (dst_va, dst_pitch) = match dst {
        Side::Pitch { va, pitch } => (va, pitch),
        Side::Block { va, layout, .. } => (va, layout.row_stride),
    };
    m(SET_OBJECT, &[class_engine]);
    m(CE_OFFSET_IN_UPPER, &[(src_va >> 32) as u32 & 0xff, src_va as u32, (dst_va >> 32) as u32 & 0xff,
                            dst_va as u32, src_pitch, dst_pitch, line_bytes, lines]);
    let mut launch = CE_LAUNCH_BLIT;
    if let Side::Block { layout, height, x_bytes, y, .. } = src {
        m(CE_SET_SRC_BLOCK_SIZE, &[layout.block_size() | CE_GOB_HEIGHT_8, layout.row_stride, height, 1, 0]);
        m(CE_SRC_ORIGIN_X, &[x_bytes, y]);
        launch &= !CE_SRC_PITCH;
    }
    if let Side::Block { layout, height, x_bytes, y, .. } = dst {
        m(CE_SET_DST_BLOCK_SIZE, &[layout.block_size() | CE_GOB_HEIGHT_8, layout.row_stride, height, 1, 0]);
        m(CE_DST_ORIGIN_X, &[x_bytes, y]);
        launch &= !CE_DST_PITCH;
    }
    m(CE_SEMAPHORE_A, &[((semaphore_va >> 32) & 0x1_ffff) as u32, semaphore_va as u32, payload]);
    m(CE_LAUNCH, &[launch]);
    w
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use crate::gpfifo::{CE_LAUNCH_BLIT, COPY_SUBCHANNEL};

    /// nil's layout, worked by hand for each case: the chosen block
    /// height from the pixel height, the clamp to the image's GOBs
    /// rounded up to a power of two, the row stride to whole GOBs, the
    /// rows to whole blocks, the alignment a block and at least 4 KiB.
    #[test]
    fn the_block_linear_layout_is_nils() {
        // 64x64, four bytes: 64 >= 43 chooses 3; 8 GOBs tall, ceil log2
        // 3; blocks 64 rows; 256 bytes a row; 64*256; a block is 4 KiB.
        std::assert_eq!(BlockLinear::new(64, 64, 4),
                        BlockLinear { y_log2: 3, row_stride: 256, rows: 64, size: 16384, align: 4096 });
        // 640x480: 480 chooses 4; 60 GOBs, log2 ceil 6, so 4 stands;
        // 128-row blocks, 480 -> 512 rows; 2560 * 512 = 1310720, a
        // multiple of the 8 KiB block.
        std::assert_eq!(BlockLinear::new(640, 480, 4),
                        BlockLinear { y_log2: 4, row_stride: 2560, rows: 512, size: 1_310_720, align: 8192 });
        // 100x20, two bytes: 20 chooses 1; 3 GOBs, log2 ceil 2; 16-row
        // blocks, 32 rows; 200 bytes -> 256; 8192, 4 KiB aligned.
        std::assert_eq!(BlockLinear::new(100, 20, 2),
                        BlockLinear { y_log2: 1, row_stride: 256, rows: 32, size: 8192, align: 4096 });
        // 8x5, eight bytes: one GOB of everything, a page.
        std::assert_eq!(BlockLinear::new(8, 5, 8),
                        BlockLinear { y_log2: 0, row_stride: 64, rows: 8, size: 4096, align: 4096 });
        // 1280x800, eight bytes (D32S8 at the laptop panel's size): 800
        // chooses 4, 100 GOBs keeps it; 10240 a row, 800 -> 896 rows.
        std::assert_eq!(BlockLinear::new(1280, 800, 8),
                        BlockLinear { y_log2: 4, row_stride: 10240, rows: 896, size: 9_175_040, align: 8192 });
        // 12 rows: 11.. chooses 1, but 2 GOBs tall clamps to... 1 (log2
        // ceil of 2 is 1): 16-row blocks.
        std::assert_eq!(BlockLinear::new(16, 12, 4).y_log2, 1);
        // 90 rows: chooses 4, 12 GOBs -> log2 ceil 4: stays 4.
        std::assert_eq!(BlockLinear::new(16, 90, 4).y_log2, 4);
        // 9 rows: chooses 0.
        std::assert_eq!(BlockLinear::new(16, 9, 4).y_log2, 0);
    }

    /// Clip control, every combination, against the fields of clc797.h.
    #[test]
    fn clip_control_is_nvks() {
        // No depth attachment (not float), clip, no clamp: [0,1] clamp
        // on (bit 0), range from the field (0), XYZ clip, tight Z band.
        std::assert_eq!(clip_control(false, true, false), 1 | (2 << 1) | 8 | 16 | (3 << 11));
        std::assert_eq!(clip_control(false, true, false), 0x181d);
        // DXVK's usual: clamp on, clip on, float depth: range MIN_Z_MAX_Z.
        std::assert_eq!(clip_control(true, true, true), (2 << 1) | 8 | 16 | (3 << 11) | (1 << 16));
        // Clip off, clamp on (D3D's DepthClipEnable = FALSE): XY clip,
        // Z guardband scale 256.
        std::assert_eq!(clip_control(true, false, true), (1 << 1) | 8 | 16 | (2 << 11) | (1 << 16));
        // Float depth, neither: unbounded range.
        std::assert_eq!(clip_control(false, true, true), (2 << 1) | 8 | 16 | (3 << 11) | (3 << 16));
    }

    #[test]
    fn compare_and_stencil_ops_are_the_class_encodings() {
        // clc797.h: SET_DEPTH_FUNC_V_OGL_NEVER 0x200 .. OGL_ALWAYS 0x207.
        std::assert_eq!(compare(0), 0x200);
        std::assert_eq!(compare(1), 0x201); // LESS
        std::assert_eq!(compare(3), 0x203); // LEQUAL
        std::assert_eq!(compare(7), 0x207);
        // SET_STENCIL_OP_FAIL_V_D3D_KEEP 1 .. D3D_DECR 8.
        std::assert_eq!(stencil_op(0), 1);
        std::assert_eq!(stencil_op(2), 3); // REPLACE
        std::assert_eq!(stencil_op(7), 8);
    }

    #[test]
    fn a_zeta_target_binds_in_nvks_words() {
        let layout = BlockLinear::new(640, 480, 8);
        let z = Zeta { va: 0x12_3456_8000, format: ZT_ZF32_X24S8, layout, texel: 8, height: 480 };
        let w = words(|m| z.emit(m));
        std::assert_eq!(&w[..6], &[header(SET_ZT_A, 5, 0), 0x12, 0x3456_8000, 0x19, 4 << 4,
                                   (layout.size / 4) as u32]);
        std::assert_eq!(&w[6..8], &[header(SET_ZT_SELECT, 1, 0), 1]);
        // 5120 bytes a row / 8 = 640 texels wide, 480 tall, one layer.
        std::assert_eq!(&w[8..12], &[header(SET_ZT_SIZE_A, 3, 0), 640, 480, 1]);
        std::assert!(w.windows(2).any(|p| p == [header(SET_ACTIVE_ZCULL_REGION, 1, 0), 0x3f]));
        std::assert_eq!(words(no_zeta), std::vec![header(SET_ZT_SELECT, 1, 0), 0]);
    }

    #[test]
    fn depth_state_words_land_where_the_class_says() {
        let d = Depth {
            test: true, write: true, compare: 1, bounds_test: false, bounds: (0.0, 1.0),
            stencil_test: true,
            front: Face { fail: 1, pass: 2, depth_fail: 3, compare: 4, compare_mask: 0x1f,
                          write_mask: 0x0f, reference: 0x5a },
            back: Face { fail: 0, pass: 0, depth_fail: 0, compare: 7, compare_mask: 0xff,
                         write_mask: 0x33, reference: 0x77 },
            bias: true, bias_factors: [1.0, 0.5, 2.0], clamp: true, clip: true, float_depth: true,
        };
        let w = words(|m| d.emit(m));
        let at = |method: u32, n: u32| -> usize {
            w.iter().position(|x| *x == header(method, n, 0)).expect("method") + 1
        };
        std::assert_eq!(w[at(SET_DEPTH_TEST, 1)], 1);
        std::assert_eq!(w[at(SET_DEPTH_FUNC, 1)], 0x201);
        // ZERO=1 -> 2 on fail, INCRSAT=3 -> 4 on depth fail, REPLACE=2
        // -> 3 on pass, GREATER=4 -> 0x204, then ref, compare mask, write mask.
        let i = at(SET_STENCIL_OP_FAIL, 7);
        std::assert_eq!(&w[i..i + 7], &[2, 4, 3, 0x204, 0x5a, 0x1f, 0x0f]);
        let i = at(SET_BACK_STENCIL_FUNC_REF, 3);
        std::assert_eq!(&w[i..i + 3], &[0x77, 0x33, 0xff]);
        let i = at(SET_POLY_OFFSET_POINT, 3);
        std::assert_eq!(&w[i..i + 3], &[1, 1, 1]);
        std::assert_eq!(w[at(SET_SLOPE_SCALE_DEPTH_BIAS, 1)], 2.0f32.to_bits());
        std::assert_eq!(w[at(SET_DEPTH_BIAS_CLAMP, 1)], 0.5f32.to_bits());
        std::assert_eq!(w[at(crate::gpfifo::draw::SET_VIEWPORT_CLIP_CONTROL, 1)],
                        clip_control(true, true, true));
        // Method addresses from clc797.h, checked once more here since
        // a wrong one is silent on the card.
        std::assert_eq!((SET_DEPTH_TEST, SET_DEPTH_WRITE, SET_DEPTH_FUNC), (0x12cc, 0x12e8, 0x130c));
        std::assert_eq!((SET_STENCIL_TEST, SET_STENCIL_OP_FAIL, SET_BACK_STENCIL_OP_FAIL), (0x1380, 0x1384, 0x1598));
        std::assert_eq!((SET_ZT_A, SET_ZT_SELECT, SET_ZT_SIZE_A, SET_ZT_LAYER), (0x0fe0, 0x1538, 0x1228, 0x179c));
        std::assert_eq!((SET_Z_CLEAR_VALUE, SET_STENCIL_CLEAR_VALUE), (0x0d90, 0x0da0));
    }

    /// A colour-only clear through the general clear is word for word
    /// the clear the desktop and the driver have always sent.
    #[test]
    fn a_colour_clear_is_the_old_clear() {
        use crate::gpfifo::{gr_clear_as, ClearTarget, GR_FORMAT_A8B8G8R8, GR_LAYOUT_PITCH};
        let target = ClearTarget { va: 0x40_0000_1000, pitch: 2560, height: 480 };
        let t = Targets { color: target, format: GR_FORMAT_A8B8G8R8, memory: GR_LAYOUT_PITCH, zeta: None };
        let rgba = [1, 2, 3, 4];
        let c = Clear { rgba: Some(rgba), depth: None, stencil: None };
        std::assert_eq!(gr_clear_targets(0xc797, &t, (8, 16, 100, 50), &c, 0x20_0000_0100, 9),
                        gr_clear_as(0xc797, &target, GR_FORMAT_A8B8G8R8, (8, 16, 100, 50), rgba,
                                    0x20_0000_0100, 9).to_vec());
    }

    /// A depth and stencil clear: the two values, the zeta target bound,
    /// and CLEAR_SURFACE with Z and STENCIL but no colour bits.
    #[test]
    fn a_depth_clear_names_the_zeta_target() {
        use crate::gpfifo::{ClearTarget, GR_CLEAR_SURFACE, GR_FORMAT_A8B8G8R8};
        let layout = BlockLinear::new(64, 64, 8);
        let z = Zeta { va: 0x10_0000_0000, format: ZT_ZF32_X24S8, layout, texel: 8, height: 64 };
        let t = Targets { color: ClearTarget { va: 0x10_0100_0000, pitch: 64, height: 64 },
                          format: GR_FORMAT_A8B8G8R8, memory: block_linear_memory(&BlockLinear::new(64, 64, 4)),
                          zeta: Some(z) };
        let c = Clear { rgba: None, depth: Some(0.25), stencil: Some(0x15a) };
        let w = gr_clear_targets(0xc797, &t, (0, 0, 64, 64), &c, 0x20_0000_0100, 1);
        let at = |m: u32, n: u32| w.iter().position(|x| *x == header(m, n, 0)).expect("method") + 1;
        std::assert_eq!(w[at(SET_Z_CLEAR_VALUE, 1)], 0.25f32.to_bits());
        std::assert_eq!(w[at(SET_STENCIL_CLEAR_VALUE, 1)], 0x5a);
        std::assert_eq!(w[at(SET_ZT_SELECT, 1)], 1);
        std::assert_eq!(w[at(GR_CLEAR_SURFACE, 1)], 0b11);
        // The colour target block-linear: MEMORY is the block size,
        // layout bit 12 clear.
        let i = at(crate::gpfifo::GR_SET_COLOR_TARGET, 9);
        std::assert_eq!(w[i + 5], 3 << 4);
    }

    /// Pitch to block-linear: the destination's block size, width (its
    /// row stride in bytes), height, depth 1, layer 0, its origin in
    /// bytes, and the launch with DST_MEMORY_LAYOUT cleared.
    #[test]
    fn a_copy_into_a_block_linear_surface() {
        let layout = BlockLinear::new(640, 480, 4);
        let w = ce_copy(0xc7b5, Side::Pitch { va: 0x40_0000_0000 + 16 * 2560 + 32, pitch: 2560 },
                        Side::Block { va: 0x10_0010_0000, layout, height: 480, x_bytes: 32, y: 16 },
                        400, 100, 0x20_0000_0200, 1);
        let h = |m: u32, n: u32| header(m, n, COPY_SUBCHANNEL);
        let i = w.iter().position(|x| *x == h(CE_SET_DST_BLOCK_SIZE, 5)).unwrap();
        std::assert_eq!(&w[i + 1..i + 6], &[(4 << 4) | (1 << 12), 2560, 480, 1, 0]);
        let i = w.iter().position(|x| *x == h(CE_DST_ORIGIN_X, 2)).unwrap();
        std::assert_eq!(&w[i + 1..i + 3], &[32, 16]);
        std::assert!(!w.contains(&h(CE_SET_SRC_BLOCK_SIZE, 5)));
        std::assert_eq!(*w.last().unwrap(), CE_LAUNCH_BLIT & !CE_DST_PITCH);
        // The block-linear side's offset is its base, not the rectangle.
        let i = w.iter().position(|x| *x == h(crate::gpfifo::CE_OFFSET_IN_UPPER, 8)).unwrap();
        std::assert_eq!(&w[i + 3..i + 5], &[0x10, 0x0010_0000]);
        std::assert_eq!(&w[i + 7..i + 9], &[400, 100]);
    }

    /// And back: SRC_MEMORY_LAYOUT cleared, the source's block words.
    #[test]
    fn a_copy_out_of_a_block_linear_surface() {
        let layout = BlockLinear::new(64, 64, 4);
        let w = ce_copy(0xc7b5, Side::Block { va: 0x10_0000_0000, layout, height: 64, x_bytes: 0, y: 0 },
                        Side::Pitch { va: 0x40_0000_0000, pitch: 256 }, 256, 64, 0x20_0000_0200, 1);
        let h = |m: u32, n: u32| header(m, n, COPY_SUBCHANNEL);
        let i = w.iter().position(|x| *x == h(CE_SET_SRC_BLOCK_SIZE, 5)).unwrap();
        std::assert_eq!(&w[i + 1..i + 6], &[(3 << 4) | (1 << 12), 256, 64, 1, 0]);
        std::assert_eq!(*w.last().unwrap(), CE_LAUNCH_BLIT & !CE_SRC_PITCH);
        // CE_LAUNCH_BLIT itself names both sides pitch.
        std::assert_eq!(CE_LAUNCH_BLIT & (CE_SRC_PITCH | CE_DST_PITCH), CE_SRC_PITCH | CE_DST_PITCH);
    }
}
