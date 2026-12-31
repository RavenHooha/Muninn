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
//! driver does the same for its linear colour images (a swapchain's, or
//! one made with linear tiling); an optimal one is block-linear already
//! (`image`) and binds beside a zeta target as it is.
//!
//! ## The layout
//!
//! Block-linear, as nil (Mesa's image layout library, MIT) lays out a 2D
//! image of one level, one layer, one sample (an image of four samples
//! is the image of its samples, `image` says how): memory is a row-major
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

/// A 2D block-linear surface of one level and one layer; its rows are
/// rows of samples when the image has four a pixel (`of_level`).
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct BlockLinear {
    /// Block height in GOBs, log 2 - the `HEIGHT` of every BLOCK_SIZE
    /// field (0 one GOB .. 5 thirty-two).
    pub y_log2: u32,
    /// Block depth in GOBs, log 2 - a 3D level's; zero for every 2D
    /// surface and every depth target.
    pub z_log2: u32,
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
        BlockLinear { y_log2, z_log2: 0, row_stride, rows, size, align }
    }

    /// Level `l` of a block-linear image as one surface: its tiling,
    /// row stride and padded rows, with the image's layer stride as its
    /// size - what the zeta target's ARRAY_PITCH takes.
    pub fn of_level(layout: &crate::image::Layout, l: u32) -> BlockLinear {
        let lv = layout.level[l as usize];
        let (_, rows, _) = layout.level_extent_bytes(l);
        let (_, th, _) = lv.tiling.extent();
        BlockLinear {
            y_log2: lv.tiling.y_log2, z_log2: lv.tiling.z_log2, row_stride: lv.row_stride,
            rows: rows.next_multiple_of(th), size: layout.array_stride, align: layout.align,
        }
    }

    /// The BLOCK_SIZE word every method family shares: width one GOB
    /// (3:0 = 0), height (7:4), depth (11:8).
    pub fn block_size(&self) -> u32 {
        (self.y_log2 << 4) | (self.z_log2 << 8)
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

/// The compressible form of a kind (dev_mmu.h for TU102, which Ampere
/// shares), for a render target in the card's memory; None for a kind
/// that has none. NVIDIA's driver picks these (mem_mgr_tu102.c,
/// `memmgrChooseKind_TU102` and `memmgrChooseKindCompressZ_TU102`, MIT):
/// colour GENERIC_MEMORY_COMPRESSIBLE 0x08, or 0x09 without post-L2
/// compression when the card is not to have it (`plc` false); every
/// depth format without it, D32_SFLOAT - generic memory otherwise - as
/// 0x09. NVK gives D32_SFLOAT 0x08 (nil's `tu102_choose_pte_kind`); where
/// they differ this follows NVIDIA.
pub const fn compressible(kind: u8, depth: bool, plc: bool) -> Option<u8> {
    Some(match kind {
        KIND_GENERIC if depth || !plc => 0x09,
        KIND_GENERIC => 0x08,
        KIND_Z16 => 0x0b,
        KIND_S8Z24 => 0x0c,
        KIND_ZF32_X24S8 => 0x0d,
        _ => return None,
    })
}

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
    /// The layer drawn into (SET_ZT_LAYER), counted in the layout's
    /// size from `va`; SIZE_C's third dimension is `layers` past it, as
    /// NVK binds a view (`base_array_layer + layer_count`).
    pub layer: u32,
    /// How many layers from `layer` a layered pass draws into; 0 is
    /// taken as 1.
    pub layers: u32,
    /// Whether its pages have a compressible kind (`compressible`).
    pub compressed: bool,
}

impl Zeta {
    /// Every word that binds it, in a fixed order: the target, the
    /// count, the size, the layer, writable, compressed or not as its
    /// pages are (NVK's `image->is_compressed`), not sparse, and no zcull.
    pub fn emit(&self, m: &mut dyn FnMut(u32, &[u32])) {
        m(SET_ZT_A, &[(self.va >> 32) as u32 & 0xff, self.va as u32, self.format,
                      self.layout.block_size(), (self.layout.size >> 2) as u32]);
        m(SET_ZT_SELECT, &[1]);
        m(SET_ZT_SIZE_A, &[self.layout.row_stride / self.texel, self.height, self.layer + self.layers.max(1)]);
        m(SET_ZT_LAYER, &[self.layer]);
        m(SET_ZT_READ_ONLY, &[0]);
        m(SET_Z_COMPRESSION, &[self.compressed as u32]);
        m(SET_STENCIL_COMPRESSION, &[self.compressed as u32]);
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

/// One colour target, as `SET_COLOR_TARGET_*(i)` takes it: the surface
/// (its address; a pitch-linear target's row pitch in bytes, a
/// block-linear one's width in texels - its row stride over the texel
/// size, since the hardware has no tile width; its height), the format
/// (0, DISABLED, for none), MEMORY (`Draw::target_memory`'s values:
/// GR_LAYOUT_PITCH, or a block size, with bit 16 for a 3D level's
/// slices), and THIRD_DIMENSION and ARRAY_PITCH in bytes - layers, or a
/// 3D level's depth; one and zero for a single surface.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Color {
    pub surface: crate::gpfifo::ClearTarget,
    pub format: u32,
    pub memory: u32,
    pub third: u32,
    pub array_pitch: u32,
    /// Whether its pages have a compressible kind (`compressible`).
    pub compressed: bool,
}

impl Color {
    /// A single surface.
    pub const fn new(surface: crate::gpfifo::ClearTarget, format: u32, memory: u32) -> Color {
        Color { surface, format, memory, third: 1, array_pitch: 0, compressed: false }
    }

    /// NVK's unused target (nvk_CmdBeginRendering, a slot with no view):
    /// address 0, width 64, height 0, format DISABLED, block-linear, the
    /// pass's layer count as its third dimension. Nothing is written to it.
    pub const fn none(layers: u32) -> Color {
        Color { surface: crate::gpfifo::ClearTarget { va: 0, pitch: 64, height: 0 }, format: 0, memory: 0,
                third: layers, array_pitch: 0, compressed: false }
    }

    /// Its nine `SET_COLOR_TARGET_A(i)`.. words: A, B, WIDTH, HEIGHT,
    /// FORMAT, MEMORY, THIRD_DIMENSION, ARRAY_PITCH (in words), LAYER.
    pub fn words(&self) -> [u32; 9] {
        let c = &self.surface;
        [(c.va >> 32) as u32 & 0xff, c.va as u32, c.pitch, c.height, self.format, self.memory, self.third,
         self.array_pitch >> 2, 0]
    }
}

/// `SET_COLOR_TARGET_A(j)`'s stride: sixteen methods a target.
pub const COLOR_TARGET_STRIDE: u32 = 64;

/// What a pass renders into: up to eight colour targets (each
/// pitch-linear, or block-linear - which is the only kind that binds
/// beside a zeta target - or none) and the zeta target, if any. `count`
/// is SET_CT_SELECT's TARGET_COUNT: targets 0..count are bound, in
/// order (TARGETn = n), and every one of them is written out.
///
/// `samples`: how many samples a pixel of every one of them has, one or
/// four. The targets themselves cannot say - SET_COLOR_TARGET_* and
/// SET_ZT_* have no field for it (NVK's begin rendering says the same) -
/// so SET_ANTI_ALIAS says it for all of them, and each target's height
/// is then its rows of samples and its width its row stride in samples,
/// as nil lays a multisampled image out (`image`). The surface clip,
/// the viewports and the scissors stay in pixels.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Targets {
    pub colors: [Color; crate::blend::MAX_TARGETS],
    pub count: u32,
    pub zeta: Option<Zeta>,
    pub samples: u32,
}

/// `SET_ANTI_ALIAS`'s SAMPLES (3:0) for a sample count: MODE_1X1 for
/// one, MODE_2X2 for four - the layout an image of four samples is made
/// in, which NVK names the same way (`nil_to_nv9097_samples_mode`).
pub const fn anti_alias_mode(samples: u32) -> u32 {
    if samples == 4 { ANTI_ALIAS_2X2 } else { ANTI_ALIAS_1X1 }
}
pub const ANTI_ALIAS_1X1: u32 = 0;
pub const ANTI_ALIAS_2X2: u32 = 2;

impl Targets {
    /// One surface's targets: a single colour target, a single layer.
    pub fn new(color: crate::gpfifo::ClearTarget, format: u32, memory: u32, zeta: Option<Zeta>) -> Targets {
        let mut colors = [Color::none(1); crate::blend::MAX_TARGETS];
        colors[0] = Color::new(color, format, memory);
        Targets { colors, count: 1, zeta, samples: 1 }
    }

    /// SET_ANTI_ALIAS's word for them.
    pub fn anti_alias(&self) -> u32 {
        anti_alias_mode(self.samples)
    }

    /// SET_CT_SELECT: TARGET_COUNT in 3:0, TARGETn (3 bits from bit 4)
    /// naming colour target n for output n - one for a single target,
    /// as it always was.
    pub fn select(&self) -> u32 {
        let n = self.count.clamp(1, crate::blend::MAX_TARGETS as u32);
        (0..n).fold(n, |w, i| w | (i << (4 + 3 * i)))
    }

    /// The words binding them, as a draw binds them: the selection, each
    /// colour target, then the zeta target or none.
    pub fn emit(&self, m: &mut dyn FnMut(u32, &[u32])) {
        use crate::gpfifo::{GR_SET_COLOR_TARGET, GR_SET_CT_SELECT};
        m(GR_SET_CT_SELECT, &[self.select()]);
        let n = self.count.clamp(1, crate::blend::MAX_TARGETS as u32);
        for (i, c) in self.colors.iter().enumerate().take(n as usize) {
            m(GR_SET_COLOR_TARGET + i as u32 * COLOR_TARGET_STRIDE, &c.words());
            // Compressed or not, as NVK says per image: what the target's
            // pages are. NVK says it for every bound target, and since
            // 2026-12-28 so does this: a pitch-linear target 0 used to
            // leave the word at whatever was there, which was right while
            // nothing was compressed and would not be after a pass that is.
            if c.format != 0 {
                m(SET_COLOR_COMPRESSION + 4 * i as u32, &[c.compressed as u32]);
            }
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
    /// CLEAR_SURFACE's RT_ARRAY_INDEX (25:10): the layer, or slice of a
    /// 3D target, cleared.
    pub layer: u32,
    /// CLEAR_SURFACE's MRT_SELECT (9:6): the colour target `rgba` clears.
    /// One colour target a clear; depth and stencil go with any of them.
    pub target: u32,
}

impl Clear {
    /// CLEAR_SURFACE's word: Z (bit 0), STENCIL (1), R, G, B, A (2-5) of
    /// colour target `target` (MRT_SELECT, 9:6), the layer. The colour
    /// write masks do not apply to a clear (nouveau's nvc0_clear: "COLOR_MASK
    /// doesn't affect CLEAR_BUFFERS"), as Vulkan's clears require.
    pub fn word(&self) -> u32 {
        let mut w = 0;
        if self.depth.is_some() {
            w |= CLEAR_Z;
        }
        if self.stencil.is_some() {
            w |= CLEAR_STENCIL;
        }
        if self.rgba.is_some() {
            w |= crate::gpfifo::GR_CLEAR_RGBA | ((self.target & 0xf) << 6);
        }
        w | ((self.layer & 0xffff) << 10)
    }

    /// The state a clear of `clip` (x, y, width, height, in pixels) sets
    /// before its CLEAR_SURFACE: the values, the surface clip that bounds
    /// it with the control word zero (as `gr_clear_as`), the targets,
    /// their sample layout and render-always. Every sample of a pixel in
    /// the clip is cleared.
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
        m(GR_SET_ANTI_ALIAS, &[t.anti_alias()]);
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
    /// The surface's base, its layout, height and depth (a 3D level's
    /// slices, else one), and where in it the rectangle starts - x in
    /// bytes, and z the slice.
    Block { va: u64, layout: BlockLinear, height: u32, depth: u32, x_bytes: u32, y: u32, z: u32 },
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
    if let Side::Block { layout, height, depth, x_bytes, y, z, .. } = src {
        m(CE_SET_SRC_BLOCK_SIZE, &[layout.block_size() | CE_GOB_HEIGHT_8, layout.row_stride, height, depth, z]);
        m(CE_SRC_ORIGIN_X, &[x_bytes, y]);
        launch &= !CE_SRC_PITCH;
    }
    if let Side::Block { layout, height, depth, x_bytes, y, z, .. } = dst {
        m(CE_SET_DST_BLOCK_SIZE, &[layout.block_size() | CE_GOB_HEIGHT_8, layout.row_stride, height, depth, z]);
        m(CE_DST_ORIGIN_X, &[x_bytes, y]);
        launch &= !CE_DST_PITCH;
    }
    m(CE_SEMAPHORE_A, &[((semaphore_va >> 32) & 0x1_ffff) as u32, semaphore_va as u32, payload]);
    m(CE_LAUNCH, &[launch]);
    w
}

/// `SET_REMAP_COMPONENTS` choices for a destination component: from
/// CONST_A (4) or CONST_B (5), or left as it is (NO_WRITE, 6).
const REMAP_CONST_A: u32 = 4;
const REMAP_CONST_B: u32 = 5;
const REMAP_NO_WRITE: u32 = 6;

/// `NVC7B5_SET_REMAP_COMPONENTS`: DST_X (2:0), DST_Y (6:4), DST_Z (10:8),
/// DST_W (14:12) - each a source component, SRC_X 0 to SRC_W 3, or
/// NO_WRITE 6 - then COMPONENT_SIZE (17:16), NUM_SRC_COMPONENTS (21:20)
/// and NUM_DST_COMPONENTS (25:24), each one less than the count.
pub const CE_SET_REMAP_COMPONENTS: u32 = 0x0708;
/// A destination component left as it is.
pub const REMAP_KEEP: u32 = REMAP_NO_WRITE;

/// How a copy makes each destination element from a source element when
/// the two are not the same bytes: both are counted in components of
/// `size` bytes (1, 2 or 4) - `src` of them a source element, `dst` a
/// destination element, one to four - and destination component k is
/// source component `from[k]`, or is left as it is (`REMAP_KEEP`). NVK
/// copies one aspect of a depth-stencil image this way
/// (nvk_remap_insert_aspect, nouveau_copy_rect: `num_src_comps` and
/// `num_dst_comps` from each side's element size).
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Remap {
    pub size: u32,
    pub src: u32,
    pub dst: u32,
    pub from: [u32; 4],
}

impl Remap {
    /// SET_REMAP_COMPONENTS's word.
    pub fn word(&self) -> u32 {
        self.from[0] | (self.from[1] << 4) | (self.from[2] << 8) | (self.from[3] << 12)
            | ((self.size - 1) << 16) | ((self.src - 1) << 20) | ((self.dst - 1) << 24)
    }

    /// Every other element of a row: a source element is two of the
    /// destination's `bytes` (2, 4 or 8) side by side, and the first of
    /// the two is copied. Of an image of four samples, whose samples lie
    /// two across and two down in each pixel (`image::sample_offset`),
    /// that is the samples in the left column - samples 0 and 2.
    pub fn first_of_two(bytes: u32) -> Remap {
        let size = bytes.min(4);
        let dst = bytes / size;
        let mut from = [REMAP_KEEP; 4];
        for (k, f) in from.iter_mut().enumerate().take(dst as usize) {
            *f = k as u32;
        }
        Remap { size, src: 2 * dst, dst, from }
    }

    /// One aspect of a depth-stencil element copied and the other left
    /// as it is, between elements of the same format: S8Z24's depth is
    /// its low three bytes and its stencil the fourth; ZF32_X24S8's
    /// depth its first word and its stencil in the second (NVK's
    /// nvk_remap_insert_aspect names the same components). None for a
    /// format with one aspect.
    pub fn aspect(format: &ZetaFormat, depth: bool) -> Option<Remap> {
        let keep = REMAP_KEEP;
        match (format.zt, depth) {
            (ZT_S8Z24, true) => Some(Remap { size: 1, src: 4, dst: 4, from: [0, 1, 2, keep] }),
            (ZT_S8Z24, false) => Some(Remap { size: 1, src: 4, dst: 4, from: [keep, keep, keep, 3] }),
            (ZT_ZF32_X24S8, true) => Some(Remap { size: 4, src: 2, dst: 2, from: [0, keep, keep, keep] }),
            (ZT_ZF32_X24S8, false) => Some(Remap { size: 4, src: 2, dst: 2, from: [keep, 1, keep, keep] }),
            _ => None,
        }
    }
}

/// `ce_copy` with the elements remapped: a rectangle of `elements` by
/// `lines`, each side counted in its own elements as remapping counts
/// them (NVK's nouveau_copy_rect: "most X/Y dimensions are in units of
/// blocks") - a block-linear side's width its row stride over its
/// element, its x origin its byte origin over its element. The pitches
/// stay bytes.
#[allow(clippy::too_many_arguments)]
pub fn ce_copy_remap(class_engine: u32, src: Side, dst: Side, r: &Remap, elements: u32, lines: u32,
                     semaphore_va: u64, payload: u32) -> alloc::vec::Vec<u32> {
    use crate::gpfifo::{CE_LAUNCH, CE_LAUNCH_BLIT, CE_LAUNCH_REMAP, CE_OFFSET_IN_UPPER, CE_SEMAPHORE_A,
                        COPY_SUBCHANNEL, SET_OBJECT};
    let mut w = alloc::vec::Vec::with_capacity(44);
    let mut m = |method: u32, data: &[u32]| {
        w.push(header(method, data.len() as u32, COPY_SUBCHANNEL));
        w.extend_from_slice(data);
    };
    let (src_el, dst_el) = (r.size * r.src, r.size * r.dst);
    let (src_va, src_pitch) = match src {
        Side::Pitch { va, pitch } => (va, pitch),
        Side::Block { va, layout, .. } => (va, layout.row_stride),
    };
    let (dst_va, dst_pitch) = match dst {
        Side::Pitch { va, pitch } => (va, pitch),
        Side::Block { va, layout, .. } => (va, layout.row_stride),
    };
    m(SET_OBJECT, &[class_engine]);
    m(CE_SET_REMAP_COMPONENTS, &[r.word()]);
    m(CE_OFFSET_IN_UPPER, &[(src_va >> 32) as u32 & 0xff, src_va as u32, (dst_va >> 32) as u32 & 0xff,
                            dst_va as u32, src_pitch, dst_pitch, elements, lines]);
    let mut launch = CE_LAUNCH_BLIT | CE_LAUNCH_REMAP;
    if let Side::Block { layout, height, depth, x_bytes, y, z, .. } = src {
        m(CE_SET_SRC_BLOCK_SIZE, &[layout.block_size() | CE_GOB_HEIGHT_8, layout.row_stride / src_el, height, depth,
                                   z]);
        m(CE_SRC_ORIGIN_X, &[x_bytes / src_el, y]);
        launch &= !CE_SRC_PITCH;
    }
    if let Side::Block { layout, height, depth, x_bytes, y, z, .. } = dst {
        m(CE_SET_DST_BLOCK_SIZE, &[layout.block_size() | CE_GOB_HEIGHT_8, layout.row_stride / dst_el, height, depth,
                                   z]);
        m(CE_DST_ORIGIN_X, &[x_bytes / dst_el, y]);
        launch &= !CE_DST_PITCH;
    }
    m(CE_SEMAPHORE_A, &[((semaphore_va >> 32) & 0x1_ffff) as u32, semaphore_va as u32, payload]);
    m(CE_LAUNCH, &[launch]);
    w
}

/// Every element of a rectangle set to `value`'s first `el_bytes` bytes,
/// by the copy engine writing its two remap constants - the source is
/// never read. Elements of up to eight bytes take one launch (one or two
/// components of up to four bytes); twelve and sixteen take two, the
/// second writing only the components the first left alone. `dst`'s
/// x origin and `elements` count elements, as remapping counts them.
/// Only the last launch releases the semaphore, so a wait for it is a
/// wait for both.
#[allow(clippy::too_many_arguments)]
pub fn ce_fill(class_engine: u32, dst: Side, elements: u32, lines: u32, el_bytes: u32, value: &[u32; 4],
               semaphore_va: u64, payload: u32) -> alloc::vec::Vec<u32> {
    use crate::gpfifo::{CE_LAUNCH, CE_LAUNCH_BLIT, CE_LAUNCH_REMAP, CE_OFFSET_IN_UPPER, CE_SEMAPHORE_A,
                        CE_SET_REMAP_CONST_A, COPY_SUBCHANNEL, SET_OBJECT};
    // Component size and count: 1, 2, 4 bytes as one component; 8 as two
    // words; 12 and 16 as three or four words.
    let (size, comps) = match el_bytes {
        1 | 2 | 4 => (el_bytes, 1),
        8 | 12 | 16 => (4, el_bytes / 4),
        _ => (4, 1),
    };
    let mask = if size == 4 { u32::MAX } else { (1u32 << (8 * size)) - 1 };
    // Passes: (CONST_A, CONST_B, the four choices).
    let mut passes: alloc::vec::Vec<(u32, u32, [u32; 4])> = alloc::vec::Vec::new();
    let n = REMAP_NO_WRITE;
    match comps {
        1 => passes.push((value[0] & mask, 0, [REMAP_CONST_A, n, n, n])),
        2 => passes.push((value[0], value[1], [REMAP_CONST_A, REMAP_CONST_B, n, n])),
        3 => {
            passes.push((value[0], value[1], [REMAP_CONST_A, REMAP_CONST_B, n, n]));
            passes.push((value[2], 0, [n, n, REMAP_CONST_A, n]));
        }
        _ => {
            passes.push((value[0], value[1], [REMAP_CONST_A, REMAP_CONST_B, n, n]));
            passes.push((value[2], value[3], [n, n, REMAP_CONST_A, REMAP_CONST_B]));
        }
    }
    let (va, pitch) = match dst {
        Side::Pitch { va, pitch } => (va, pitch),
        Side::Block { va, layout, .. } => (va, layout.row_stride),
    };
    let mut w = alloc::vec::Vec::with_capacity(64);
    let mut m = |method: u32, data: &[u32]| {
        w.push(header(method, data.len() as u32, COPY_SUBCHANNEL));
        w.extend_from_slice(data);
    };
    m(SET_OBJECT, &[class_engine]);
    let count = passes.len();
    for (k, (a, b, dsts)) in passes.into_iter().enumerate() {
        let components = dsts[0] | (dsts[1] << 4) | (dsts[2] << 8) | (dsts[3] << 12) | ((size - 1) << 16)
            | ((comps - 1) << 20) | ((comps - 1) << 24);
        m(CE_SET_REMAP_CONST_A, &[a, b, components]);
        m(CE_OFFSET_IN_UPPER, &[(va >> 32) as u32 & 0xff, va as u32, (va >> 32) as u32 & 0xff, va as u32,
                                pitch, pitch, elements, lines]);
        let mut launch = CE_LAUNCH_BLIT | CE_LAUNCH_REMAP;
        if let Side::Block { layout, height, depth, x_bytes, y, z, .. } = dst {
            // In elements: remapping counts them, the width included.
            let el = el_bytes.max(1);
            m(CE_SET_DST_BLOCK_SIZE, &[layout.block_size() | CE_GOB_HEIGHT_8, layout.row_stride / el, height,
                                       depth, z]);
            m(CE_DST_ORIGIN_X, &[x_bytes / el, y]);
            launch &= !CE_DST_PITCH;
        }
        if k + 1 == count {
            m(CE_SEMAPHORE_A, &[((semaphore_va >> 32) & 0x1_ffff) as u32, semaphore_va as u32, payload]);
        } else {
            // SEMAPHORE_TYPE (4:3) none: only the last launch releases.
            launch &= !(3 << 3);
        }
        m(CE_LAUNCH, &[launch]);
    }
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
                        BlockLinear { y_log2: 3, z_log2: 0, row_stride: 256, rows: 64, size: 16384, align: 4096 });
        // 640x480: 480 chooses 4; 60 GOBs, log2 ceil 6, so 4 stands;
        // 128-row blocks, 480 -> 512 rows; 2560 * 512 = 1310720, a
        // multiple of the 8 KiB block.
        std::assert_eq!(BlockLinear::new(640, 480, 4),
                        BlockLinear { y_log2: 4, z_log2: 0, row_stride: 2560, rows: 512, size: 1_310_720, align: 8192 });
        // 100x20, two bytes: 20 chooses 1; 3 GOBs, log2 ceil 2; 16-row
        // blocks, 32 rows; 200 bytes -> 256; 8192, 4 KiB aligned.
        std::assert_eq!(BlockLinear::new(100, 20, 2),
                        BlockLinear { y_log2: 1, z_log2: 0, row_stride: 256, rows: 32, size: 8192, align: 4096 });
        // 8x5, eight bytes: one GOB of everything, a page.
        std::assert_eq!(BlockLinear::new(8, 5, 8),
                        BlockLinear { y_log2: 0, z_log2: 0, row_stride: 64, rows: 8, size: 4096, align: 4096 });
        // 1280x800, eight bytes (D32S8 at the laptop panel's size): 800
        // chooses 4, 100 GOBs keeps it; 10240 a row, 800 -> 896 rows.
        std::assert_eq!(BlockLinear::new(1280, 800, 8),
                        BlockLinear { y_log2: 4, z_log2: 0, row_stride: 10240, rows: 896, size: 9_175_040, align: 8192 });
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
        let z = Zeta { va: 0x12_3456_8000, format: ZT_ZF32_X24S8, layout, texel: 8, height: 480, layer: 0, layers: 1,
                       compressed: false };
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
    /// the clear the desktop has always sent, and the word saying the
    /// target is not compressed.
    #[test]
    fn a_colour_clear_is_the_old_clear() {
        use crate::gpfifo::{gr_clear_as, ClearTarget, GR_FORMAT_A8B8G8R8, GR_LAYOUT_PITCH};
        let target = ClearTarget { va: 0x40_0000_1000, pitch: 2560, height: 480 };
        let t = Targets::new(target, GR_FORMAT_A8B8G8R8, GR_LAYOUT_PITCH, None);
        let rgba = [1, 2, 3, 4];
        let c = Clear { rgba: Some(rgba), depth: None, stencil: None, layer: 0, target: 0 };
        let mut new = gr_clear_targets(0xc797, &t, (8, 16, 100, 50), &c, 0x20_0000_0100, 9);
        let i = new.iter().position(|w| *w == header(SET_COLOR_COMPRESSION, 1, 0)).expect("the word");
        std::assert_eq!(new.drain(i..i + 2).nth(1), Some(0));
        std::assert_eq!(new,
                        gr_clear_as(0xc797, &target, GR_FORMAT_A8B8G8R8, (8, 16, 100, 50), rgba,
                                    0x20_0000_0100, 9).to_vec());
    }

    /// What a target's pages are is said for every target of a format,
    /// both ways, so that an uncompressed or pitch-linear target after a
    /// compressed one is not left enabled.
    #[test]
    fn a_compressed_target_says_so_and_the_next_one_does_not() {
        use crate::gpfifo::{ClearTarget, GR_FORMAT_A8B8G8R8, GR_LAYOUT_PITCH};
        let l = BlockLinear::new(256, 256, 4);
        let said = |t: &Targets| {
            let w = words(|m| t.emit(m));
            let of = |m: u32| w.iter().position(|x| *x == header(m, 1, 0)).map(|i| w[i + 1]);
            (of(SET_COLOR_COMPRESSION), of(SET_COLOR_COMPRESSION + 4), of(SET_Z_COMPRESSION),
             of(SET_STENCIL_COMPRESSION))
        };
        let target = ClearTarget { va: 0x10_0000_0000, pitch: 256, height: 256 };
        let zeta = Zeta { va: 0x10_0100_0000, format: ZT_ZF32, layout: l, texel: 4, height: 256, layer: 0,
                          layers: 1, compressed: true };
        let mut t = Targets::new(target, GR_FORMAT_A8B8G8R8, block_linear_memory(&l), Some(zeta));
        t.colors[0].compressed = true;
        t.colors[1] = Color::new(target, GR_FORMAT_A8B8G8R8, block_linear_memory(&l));
        t.count = 2;
        std::assert_eq!(said(&t), (Some(1), Some(0), Some(1), Some(1)));
        t.colors[0].compressed = false;
        t.zeta = Some(Zeta { compressed: false, ..zeta });
        std::assert_eq!(said(&t), (Some(0), Some(0), Some(0), Some(0)));
        let pitch = Targets::new(ClearTarget { pitch: 1024, ..target }, GR_FORMAT_A8B8G8R8, GR_LAYOUT_PITCH, None);
        std::assert_eq!(said(&pitch), (Some(0), None, None, None));
    }

    /// A pass into four samples, as NVK's begin rendering binds it: a
    /// 100x60 RGBA8 colour image and a D24S8 beside it, each laid out as
    /// its samples (`image::Layout::multisampled`). The colour target's
    /// WIDTH is its row stride in samples and its HEIGHT its rows of
    /// samples, 120 - not 60; the zeta target's the same; and a clear of
    /// them says SET_ANTI_ALIAS MODE_2X2 where a clear of one sample says
    /// 1X1, with the surface clip still the pixels asked for.
    #[test]
    fn four_sample_targets_are_bound_in_samples() {
        use crate::gpfifo::{ClearTarget, GR_SET_ANTI_ALIAS, GR_SET_COLOR_TARGET, GR_SET_SURFACE_CLIP};
        use crate::image::{Element, Layout};
        let colour = Layout::multisampled(Element::texel(4), 100, 60, 1, 4).unwrap();
        let zl = Layout::multisampled(Element::texel(4), 100, 60, 1, 4).unwrap();
        let (_, rows, _) = colour.level_extent_sa(0);
        std::assert_eq!(rows, 120);
        let lv = colour.level[0];
        let surface = ClearTarget { va: 0x10_0000_0000, pitch: lv.row_stride / 4, height: rows };
        let zeta = Zeta { va: 0x10_0100_0000, format: ZT_S8Z24, layout: BlockLinear::of_level(&zl, 0), texel: 4,
                          height: rows, layer: 0, layers: 1, compressed: false };
        let mut t = Targets::new(surface, 0xd5, lv.tiling.block_size(), Some(zeta));
        t.samples = 4;
        // 200 samples a row are 800 bytes, thirteen GOBs: 832 bytes, 208
        // samples. Height 60 chooses 3; 120 rows are fifteen GOBs, which
        // keeps it; 64-row tiles, so 128 rows.
        std::assert_eq!((lv.row_stride, lv.tiling.y_log2, BlockLinear::of_level(&zl, 0).rows), (832, 3, 128));
        let c = Clear { rgba: Some([0; 4]), depth: Some(1.0), stencil: Some(0), layer: 0, target: 0 };
        let w = gr_clear_targets(0xc797, &t, (10, 20, 50, 30), &c, 0x20_0000_0100, 1);
        let at = |m: u32, n: u32| w.iter().position(|x| *x == header(m, n, 0)).expect("method") + 1;
        let i = at(GR_SET_COLOR_TARGET, 9);
        std::assert_eq!(&w[i + 2..i + 6], &[208, 120, 0xd5, 3 << 4]);
        let i = at(SET_ZT_SIZE_A, 3);
        std::assert_eq!(&w[i..i + 3], &[208, 120, 1]);
        std::assert_eq!(w[at(GR_SET_ANTI_ALIAS, 1)], ANTI_ALIAS_2X2);
        let i = at(GR_SET_SURFACE_CLIP, 2);
        std::assert_eq!(&w[i..i + 2], &[10 | (50 << 16), 20 | (30 << 16)]);
        t.samples = 1;
        let w = gr_clear_targets(0xc797, &t, (10, 20, 50, 30), &c, 0x20_0000_0100, 1);
        let at = |m: u32, n: u32| w.iter().position(|x| *x == header(m, n, 0)).expect("method") + 1;
        std::assert_eq!(w[at(GR_SET_ANTI_ALIAS, 1)], ANTI_ALIAS_1X1);
        std::assert_eq!(GR_SET_ANTI_ALIAS, number(CLC797, "NVC797_SET_ANTI_ALIAS"));
        std::assert_eq!(ANTI_ALIAS_2X2, number(CLC797, "NVC797_SET_ANTI_ALIAS_SAMPLES_MODE_2X2"));
    }

    /// The kinds against dev_mmu.h's numbers and RM's choice of them.
    #[test]
    fn each_kind_has_the_compressible_one_rm_picks() {
        let of = |f: ZetaFormat| compressible(f.kind, true, true);
        std::assert_eq!((of(D16), of(D24S8), of(D32), of(D32S8)), (Some(0x0b), Some(0x0c), Some(0x09), Some(0x0d)));
        std::assert_eq!(compressible(KIND_GENERIC, false, true), Some(0x08));
        std::assert_eq!(compressible(KIND_GENERIC, false, false), Some(0x09));
        std::assert_eq!(compressible(0, false, true), None);
    }

    /// A depth and stencil clear: the two values, the zeta target bound,
    /// and CLEAR_SURFACE with Z and STENCIL but no colour bits.
    #[test]
    fn a_depth_clear_names_the_zeta_target() {
        use crate::gpfifo::{ClearTarget, GR_CLEAR_SURFACE, GR_FORMAT_A8B8G8R8};
        let layout = BlockLinear::new(64, 64, 8);
        let z = Zeta { va: 0x10_0000_0000, format: ZT_ZF32_X24S8, layout, texel: 8, height: 64, layer: 0, layers: 1,
                       compressed: false };
        let t = Targets::new(ClearTarget { va: 0x10_0100_0000, pitch: 64, height: 64 },
                             GR_FORMAT_A8B8G8R8, block_linear_memory(&BlockLinear::new(64, 64, 4)), Some(z));
        let c = Clear { rgba: None, depth: Some(0.25), stencil: Some(0x15a), layer: 0, target: 0 };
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
                        Side::Block { va: 0x10_0010_0000, layout, height: 480, depth: 1, x_bytes: 32, y: 16, z: 0 },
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

    /// The class headers, as published (MIT), for the method addresses
    /// and fields below.
    const CLC7B5: &str = include_str!("../tests/nvidia/clc7b5.h");
    const CLC797: &str = include_str!("../tests/nvidia/clc797.h");

    fn define(header: &str, name: &str) -> &'static str {
        for line in header.lines() {
            let mut it = line.split_whitespace();
            if it.next() == Some("#define") && it.next() == Some(name) {
                let v = it.next().unwrap();
                return std::boxed::Box::leak(v.trim_start_matches('(').trim_end_matches(')').into());
            }
        }
        std::panic!("{name} is not in the header");
    }

    fn number(header: &str, name: &str) -> u32 {
        u32::from_str_radix(define(header, name).trim_start_matches("0x").trim_start_matches("0X"), 16).unwrap()
    }

    fn lo(header: &str, name: &str) -> u32 {
        define(header, name).split_once(':').unwrap().1.parse().unwrap()
    }

    /// A slice of a 3D level, block-linear both sides: each side's
    /// depth and layer (the slice) at SET_*_DEPTH and SET_*_LAYER, its
    /// block depth in BLOCK_SIZE's DEPTH field - every method address and
    /// field position from clc7b5.h.
    #[test]
    fn a_copy_of_a_3d_slice_names_depth_and_layer() {
        let mut layout = BlockLinear::new(64, 64, 4);
        layout.z_log2 = 2;
        let src = Side::Block { va: 0x10_0000_0000, layout, height: 64, depth: 16, x_bytes: 8, y: 4, z: 9 };
        let dst = Side::Block { va: 0x10_0100_0000, layout, height: 64, depth: 16, x_bytes: 0, y: 0, z: 3 };
        let w = ce_copy(0xc7b5, src, dst, 64, 8, 0x20_0000_0200, 1);
        let h = |m: u32, n: u32| header(m, n, COPY_SUBCHANNEL);
        std::assert_eq!(CE_SET_SRC_BLOCK_SIZE, number(CLC7B5, "NVC7B5_SET_SRC_BLOCK_SIZE"));
        std::assert_eq!(CE_SET_DST_BLOCK_SIZE, number(CLC7B5, "NVC7B5_SET_DST_BLOCK_SIZE"));
        std::assert_eq!(CE_SRC_ORIGIN_X, number(CLC7B5, "NVC7B5_SRC_ORIGIN_X"));
        std::assert_eq!(CE_DST_ORIGIN_X, number(CLC7B5, "NVC7B5_DST_ORIGIN_X"));
        // The four words after BLOCK_SIZE are WIDTH, HEIGHT, DEPTH, LAYER.
        std::assert_eq!(number(CLC7B5, "NVC7B5_SET_SRC_LAYER") - CE_SET_SRC_BLOCK_SIZE, 16);
        std::assert_eq!(number(CLC7B5, "NVC7B5_SET_SRC_DEPTH") - CE_SET_SRC_BLOCK_SIZE, 12);
        std::assert_eq!(number(CLC7B5, "NVC7B5_SET_DST_LAYER") - CE_SET_DST_BLOCK_SIZE, 16);
        let i = w.iter().position(|x| *x == h(CE_SET_SRC_BLOCK_SIZE, 5)).unwrap();
        let block = w[i + 1];
        std::assert_eq!((block >> lo(CLC7B5, "NVC7B5_SET_SRC_BLOCK_SIZE_DEPTH")) & 0xf, 2);
        std::assert_eq!((block >> lo(CLC7B5, "NVC7B5_SET_SRC_BLOCK_SIZE_HEIGHT")) & 0xf, 3);
        std::assert_eq!((block >> lo(CLC7B5, "NVC7B5_SET_SRC_BLOCK_SIZE_GOB_HEIGHT")) & 0xf,
                        number(CLC7B5, "NVC7B5_SET_SRC_BLOCK_SIZE_GOB_HEIGHT_GOB_HEIGHT_FERMI_8"));
        std::assert_eq!(&w[i + 2..i + 6], &[256, 64, 16, 9]);
        let i = w.iter().position(|x| *x == h(CE_SET_DST_BLOCK_SIZE, 5)).unwrap();
        std::assert_eq!(&w[i + 2..i + 6], &[256, 64, 16, 3]);
        std::assert_eq!(*w.last().unwrap(), CE_LAUNCH_BLIT & !CE_SRC_PITCH & !CE_DST_PITCH);
    }

    /// A clear of layer 5: RT_ARRAY_INDEX, where clc797.h puts it; a
    /// layered colour target's THIRD_DIMENSION and ARRAY_PITCH (in
    /// words) after MEMORY; a zeta target's layer and third dimension.
    #[test]
    fn a_layered_clear_names_its_layer() {
        use crate::gpfifo::{ClearTarget, GR_CLEAR_SURFACE, GR_SET_COLOR_TARGET};
        std::assert_eq!(GR_CLEAR_SURFACE, number(CLC797, "NVC797_CLEAR_SURFACE"));
        std::assert_eq!(lo(CLC797, "NVC797_CLEAR_SURFACE_RT_ARRAY_INDEX"), 10);
        let c = Clear { rgba: Some([0; 4]), depth: None, stencil: None, layer: 5, target: 0 };
        std::assert_eq!(c.word() >> 10, 5);
        let mut t = Targets::new(ClearTarget { va: 0x10_0000_0000, pitch: 64, height: 64 }, 0xd5, 0, None);
        t.colors[0].third = 6;
        t.colors[0].array_pitch = 0x4000;
        let w = words(|m| t.emit(m));
        let i = w.iter().position(|x| *x == header(GR_SET_COLOR_TARGET, 9, 0)).unwrap();
        // Target 0's method of an indexed family: `(0x0818+(j)*64)`.
        let at = |name: &str| {
            let v = define(CLC797, name).split('+').next().unwrap();
            u32::from_str_radix(v.trim_start_matches("0x"), 16).unwrap()
        };
        let word = |name: &str| i + 1 + ((at(name) - at("NVC797_SET_COLOR_TARGET_A(j)")) / 4) as usize;
        std::assert_eq!(w[word("NVC797_SET_COLOR_TARGET_THIRD_DIMENSION(j)")], 6);
        std::assert_eq!(w[word("NVC797_SET_COLOR_TARGET_ARRAY_PITCH(j)")], 0x1000);
        std::assert_eq!(w[word("NVC797_SET_COLOR_TARGET_LAYER(j)")], 0);
        let z = Zeta { va: 0, format: ZT_ZF32, layout: BlockLinear::new(64, 64, 4), texel: 4, height: 64, layer: 3,
                       layers: 1, compressed: false };
        let w = words(|m| z.emit(m));
        let i = w.iter().position(|x| *x == header(SET_ZT_SIZE_A, 3, 0)).unwrap();
        std::assert_eq!(w[i + 3], 4);
        let i = w.iter().position(|x| *x == header(SET_ZT_LAYER, 1, 0)).unwrap();
        std::assert_eq!(w[i + 1], 3);
    }

    /// Three colour targets, the second NVK's unused one: SET_CT_SELECT's
    /// count and TARGETn fields where clc797.h puts them (output n to
    /// target n), each target's nine words at its own stride, the
    /// compression word for the block-linear ones only; and a clear of
    /// target 2 naming it in MRT_SELECT.
    #[test]
    fn several_colour_targets_bind_in_order() {
        use crate::gpfifo::{ClearTarget, GR_SET_COLOR_TARGET, GR_SET_CT_SELECT};
        std::assert_eq!(GR_SET_CT_SELECT, number(CLC797, "NVC797_SET_CT_SELECT"));
        let at = |name: &str| {
            let v = define(CLC797, name).split('+').next().unwrap();
            u32::from_str_radix(v.trim_start_matches("0x"), 16).unwrap()
        };
        std::assert_eq!(GR_SET_COLOR_TARGET, at("NVC797_SET_COLOR_TARGET_A(j)"));
        std::assert!(define(CLC797, "NVC797_SET_COLOR_TARGET_A(j)").ends_with("*64"));
        std::assert_eq!(SET_COLOR_COMPRESSION, at("NVC797_SET_COLOR_COMPRESSION(i)"));
        let l = BlockLinear::new(64, 64, 8);
        let mut t = Targets::new(ClearTarget { va: 0x10_0000_0000, pitch: 64, height: 64 }, 0xd5, 0x20, None);
        t.colors[1] = Color::none(1);
        t.colors[2] = Color::new(ClearTarget { va: 0x10_0100_0000, pitch: l.row_stride / 8, height: 64 }, 0xca,
                                 block_linear_memory(&l));
        t.count = 3;
        let w = words(|m| t.emit(m));
        let sel = w[w.iter().position(|x| *x == header(GR_SET_CT_SELECT, 1, 0)).unwrap() + 1];
        std::assert_eq!(sel & 0xf, 3);
        for n in 0..3u32 {
            let lo = lo(CLC797, &std::format!("NVC797_SET_CT_SELECT_TARGET{n}"));
            std::assert_eq!((sel >> lo) & 7, n, "TARGET{n}");
        }
        let i = w.iter().position(|x| *x == header(GR_SET_COLOR_TARGET + 128, 9, 0)).unwrap();
        std::assert_eq!(&w[i + 1..i + 10], &[0x10, 0x0100_0000, l.row_stride / 8, 64, 0xca, l.block_size(), 1, 0, 0]);
        let i = w.iter().position(|x| *x == header(GR_SET_COLOR_TARGET + 64, 9, 0)).unwrap();
        std::assert_eq!(&w[i + 1..i + 10], &[0, 0, 64, 0, 0, 0, 1, 0, 0]);
        std::assert!(w.contains(&header(SET_COLOR_COMPRESSION, 1, 0)));
        std::assert!(!w.contains(&header(SET_COLOR_COMPRESSION + 4, 1, 0)));
        std::assert!(w.contains(&header(SET_COLOR_COMPRESSION + 8, 1, 0)));
        std::assert!(!w.contains(&header(GR_SET_COLOR_TARGET + 192, 9, 0)));
        let c = Clear { rgba: Some([0; 4]), target: 2, ..Clear::default() };
        std::assert_eq!((c.word() >> lo(CLC797, "NVC797_CLEAR_SURFACE_MRT_SELECT")) & 0xf, 2);
        std::assert_eq!(c.word() & 0x3c, 0x3c);
        // One target selects as it always did: count 1, TARGET0 0.
        std::assert_eq!(Targets::new(ClearTarget { va: 0, pitch: 64, height: 64 }, 0xd5, 0, None).select(), 1);
    }

    /// A fill of twelve-byte elements is two launches: X and Y from
    /// the constants with Z left, then Z alone - only the second
    /// releasing; a block-linear destination counted in elements.
    #[test]
    fn a_twelve_byte_fill_is_two_launches() {
        use crate::gpfifo::{CE_LAUNCH, CE_SET_REMAP_CONST_A};
        let layout = BlockLinear::new(64, 64, 12);
        let dst = Side::Block { va: 0x10_0000_0000, layout, height: 64, depth: 1, x_bytes: 24, y: 2, z: 0 };
        let w = ce_fill(0xc7b5, dst, 10, 4, 12, &[1, 2, 3, 4], 0x20_0000_0200, 1);
        let h = |m: u32, n: u32| header(m, n, COPY_SUBCHANNEL);
        let remaps: std::vec::Vec<usize> = (0..w.len()).filter(|i| w[*i] == h(CE_SET_REMAP_CONST_A, 3)).collect();
        std::assert_eq!(remaps.len(), 2);
        // COMPONENT_SIZE four (3), three source and destination components (2).
        std::assert_eq!(&w[remaps[0] + 1..remaps[0] + 4], &[1, 2, 4 | (5 << 4) | (6 << 8) | (6 << 12) | (3 << 16) | (2 << 20) | (2 << 24)]);
        std::assert_eq!(&w[remaps[1] + 1..remaps[1] + 4], &[3, 0, 6 | (6 << 4) | (4 << 8) | (6 << 12) | (3 << 16) | (2 << 20) | (2 << 24)]);
        let launches: std::vec::Vec<u32> = (0..w.len()).filter(|i| w[*i] == h(CE_LAUNCH, 1)).map(|i| w[i + 1]).collect();
        std::assert_eq!(launches.len(), 2);
        std::assert_eq!(launches[0] & (3 << 3), 0);
        std::assert_eq!(launches[1] & (3 << 3), 1 << 3);
        let i = w.iter().position(|x| *x == h(CE_SET_DST_BLOCK_SIZE, 5)).unwrap();
        std::assert_eq!(w[i + 2], layout.row_stride / 12);
        let i = w.iter().position(|x| *x == h(CE_DST_ORIGIN_X, 2)).unwrap();
        std::assert_eq!(&w[i + 1..i + 3], &[2, 2]);
        // And the old one-word fill is a one-launch fill of 4-byte elements.
        let old = crate::gpfifo::ce_fill_rect(0xc7b5, 0x40_0000_0000, 1024, 256, 8, 0xdead, 0x20_0000_0200, 1);
        let new = ce_fill(0xc7b5, Side::Pitch { va: 0x40_0000_0000, pitch: 1024 }, 256, 8, 4, &[0xdead, 0, 0, 0],
                          0x20_0000_0200, 1);
        std::assert_eq!(old.to_vec(), new);
    }

    /// The remap word's fields, each by clc7b5.h's name, and the two
    /// remaps a depth resolve is made of. Every other element of a row of
    /// S8Z24: four-byte components, two to a source element, one to a
    /// destination element, which takes the first. One aspect of S8Z24:
    /// byte components, the depth its first three, the stencil its
    /// fourth, the others left.
    #[test]
    fn a_remap_is_the_class_headers_fields() {
        let at = |n: &str| lo(CLC7B5, &std::format!("NVC7B5_SET_REMAP_COMPONENTS_{n}"));
        let value = |n: &str| number(CLC7B5, &std::format!("NVC7B5_SET_REMAP_COMPONENTS_{n}"));
        std::assert_eq!(CE_SET_REMAP_COMPONENTS, number(CLC7B5, "NVC7B5_SET_REMAP_COMPONENTS"));
        std::assert_eq!(REMAP_KEEP, value("DST_X_NO_WRITE"));
        for (k, c) in ["X", "Y", "Z", "W"].iter().enumerate() {
            std::assert_eq!(value(&std::format!("DST_{c}_NO_WRITE")), REMAP_KEEP);
            std::assert_eq!(value(&std::format!("DST_X_SRC_{c}")), k as u32);
        }
        let field = |w: u32, n: &str| (w >> at(n)) & 7;
        let r = Remap::first_of_two(4);
        std::assert_eq!(r, Remap { size: 4, src: 2, dst: 1, from: [0, REMAP_KEEP, REMAP_KEEP, REMAP_KEEP] });
        let w = r.word();
        std::assert_eq!(field(w, "DST_X"), value("DST_X_SRC_X"));
        for c in ["DST_Y", "DST_Z", "DST_W"] {
            std::assert_eq!(field(w, c), REMAP_KEEP, "{c}");
        }
        std::assert_eq!(field(w, "COMPONENT_SIZE") & 3, value("COMPONENT_SIZE_FOUR"));
        std::assert_eq!(field(w, "NUM_SRC_COMPONENTS") & 3, value("NUM_SRC_COMPONENTS_TWO"));
        std::assert_eq!(field(w, "NUM_DST_COMPONENTS") & 3, value("NUM_DST_COMPONENTS_ONE"));
        // Sixteen bits (D16) and sixteen bytes (two of D32S8): the
        // component the element's size, or four bytes of it.
        std::assert_eq!(Remap::first_of_two(2), Remap { size: 2, src: 2, dst: 1, from: [0, 6, 6, 6] });
        std::assert_eq!(Remap::first_of_two(8), Remap { size: 4, src: 4, dst: 2, from: [0, 1, 6, 6] });
        let w = Remap::first_of_two(8).word();
        std::assert_eq!((field(w, "NUM_SRC_COMPONENTS") & 3, field(w, "NUM_DST_COMPONENTS") & 3),
                        (value("NUM_SRC_COMPONENTS_FOUR"), value("NUM_DST_COMPONENTS_TWO")));
        std::assert_eq!(field(w, "DST_Y"), value("DST_Y_SRC_Y"));
        // One aspect.
        let d = Remap::aspect(&D24S8, true).unwrap().word();
        std::assert_eq!((field(d, "DST_X"), field(d, "DST_Y"), field(d, "DST_Z"), field(d, "DST_W")),
                        (value("DST_X_SRC_X"), value("DST_Y_SRC_Y"), value("DST_Z_SRC_Z"), REMAP_KEEP));
        std::assert_eq!(field(d, "COMPONENT_SIZE") & 3, value("COMPONENT_SIZE_ONE"));
        std::assert_eq!((field(d, "NUM_SRC_COMPONENTS") & 3, field(d, "NUM_DST_COMPONENTS") & 3), (3, 3));
        let st = Remap::aspect(&D24S8, false).unwrap().word();
        std::assert_eq!((field(st, "DST_X"), field(st, "DST_W")), (REMAP_KEEP, value("DST_W_SRC_W")));
        std::assert_eq!(Remap::aspect(&D32S8, true).unwrap().from, [0, 6, 6, 6]);
        std::assert_eq!(Remap::aspect(&D32S8, false).unwrap().from, [6, 1, 6, 6]);
        std::assert_eq!(Remap::aspect(&D32, true), None);
        std::assert_eq!(Remap::aspect(&D16, true), None);
        std::assert_eq!(crate::gpfifo::CE_LAUNCH_REMAP,
                        number(CLC7B5, "NVC7B5_LAUNCH_DMA_REMAP_ENABLE_TRUE") << lo(CLC7B5, "NVC7B5_LAUNCH_DMA_REMAP_ENABLE"));
    }

    /// Sample zero's column of a four-sample D24S8 image into linear
    /// memory, the first half of a depth resolve: the source block-linear
    /// and counted in elements of two samples - its width its row stride
    /// over eight bytes, its origin the pixel's x - the line the pixels
    /// across, the remap first-of-two, the launch with REMAP_ENABLE and
    /// the source's layout bit cleared.
    #[test]
    fn a_remapped_copy_counts_each_side_in_its_own_elements() {
        use crate::gpfifo::{CE_LAUNCH_REMAP, CE_OFFSET_IN_UPPER};
        use crate::image::{Element, Layout};
        let l = Layout::multisampled(Element::texel(4), 100, 60, 1, 4).unwrap();
        let level = BlockLinear::of_level(&l, 0);
        // Pixel (10, 20) on: sample column 20 is byte 80, sample row 40.
        let src = Side::Block { va: 0x10_0000_0000, layout: level, height: 120, depth: 1, x_bytes: 80, y: 40, z: 0 };
        let dst = Side::Pitch { va: 0x30_0000_0000, pitch: 256 };
        let w = ce_copy_remap(0xc7b5, src, dst, &Remap::first_of_two(4), 50, 60, 0x20_0000_0200, 1);
        let h = |m: u32, n: u32| header(m, n, COPY_SUBCHANNEL);
        let i = w.iter().position(|x| *x == h(CE_SET_REMAP_COMPONENTS, 1)).unwrap();
        std::assert_eq!(w[i + 1], Remap::first_of_two(4).word());
        let i = w.iter().position(|x| *x == h(CE_SET_SRC_BLOCK_SIZE, 5)).unwrap();
        std::assert_eq!(&w[i + 1..i + 6], &[level.block_size() | CE_GOB_HEIGHT_8, 832 / 8, 120, 1, 0]);
        let i = w.iter().position(|x| *x == h(CE_SRC_ORIGIN_X, 2)).unwrap();
        std::assert_eq!(&w[i + 1..i + 3], &[10, 40]);
        let i = w.iter().position(|x| *x == h(CE_OFFSET_IN_UPPER, 8)).unwrap();
        std::assert_eq!(&w[i + 5..i + 9], &[832, 256, 50, 60]);
        std::assert!(!w.contains(&h(CE_SET_DST_BLOCK_SIZE, 5)));
        std::assert_eq!(*w.last().unwrap(), (CE_LAUNCH_BLIT | CE_LAUNCH_REMAP) & !CE_SRC_PITCH);
        // The second half: every other row of that memory (twice its
        // pitch) into the image of one sample, one aspect, both sides in
        // elements of four bytes.
        let one = BlockLinear::new(100, 60, 4);
        let src = Side::Pitch { va: 0x30_0000_0000, pitch: 512 };
        let dst = Side::Block { va: 0x11_0000_0000, layout: one, height: 60, depth: 1, x_bytes: 40, y: 20, z: 0 };
        let w = ce_copy_remap(0xc7b5, src, dst, &Remap::aspect(&D24S8, true).unwrap(), 50, 30, 0x20_0000_0200, 1);
        let i = w.iter().position(|x| *x == h(CE_SET_DST_BLOCK_SIZE, 5)).unwrap();
        std::assert_eq!(&w[i + 2..i + 6], &[one.row_stride / 4, 60, 1, 0]);
        let i = w.iter().position(|x| *x == h(CE_DST_ORIGIN_X, 2)).unwrap();
        std::assert_eq!(&w[i + 1..i + 3], &[10, 20]);
        let i = w.iter().position(|x| *x == h(CE_OFFSET_IN_UPPER, 8)).unwrap();
        std::assert_eq!(&w[i + 5..i + 9], &[512, one.row_stride, 50, 30]);
        std::assert_eq!(*w.last().unwrap(), (CE_LAUNCH_BLIT | CE_LAUNCH_REMAP) & !CE_DST_PITCH);
    }

    /// And back: SRC_MEMORY_LAYOUT cleared, the source's block words.
    #[test]
    fn a_copy_out_of_a_block_linear_surface() {
        let layout = BlockLinear::new(64, 64, 4);
        let w = ce_copy(0xc7b5, Side::Block { va: 0x10_0000_0000, layout, height: 64, depth: 1, x_bytes: 0, y: 0, z: 0 },
                        Side::Pitch { va: 0x40_0000_0000, pitch: 256 }, 256, 64, 0x20_0000_0200, 1);
        let h = |m: u32, n: u32| header(m, n, COPY_SUBCHANNEL);
        let i = w.iter().position(|x| *x == h(CE_SET_SRC_BLOCK_SIZE, 5)).unwrap();
        std::assert_eq!(&w[i + 1..i + 6], &[(3 << 4) | (1 << 12), 256, 64, 1, 0]);
        std::assert_eq!(*w.last().unwrap(), CE_LAUNCH_BLIT & !CE_SRC_PITCH);
        // CE_LAUNCH_BLIT itself names both sides pitch.
        std::assert_eq!(CE_LAUNCH_BLIT & (CE_SRC_PITCH | CE_DST_PITCH), CE_SRC_PITCH | CE_DST_PITCH);
    }
}
