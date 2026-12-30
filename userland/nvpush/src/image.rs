//! Images: where every level, layer and slice of an image lives in
//! memory, and the texture header that tells the sampler so.
//!
//! ## The layout
//!
//! This is nil's (Mesa's NVIDIA image layout library, MIT; src/nouveau/
//! nil/image.rs and tiling.rs) for the cases a Vulkan driver for Ampere
//! needs: one sample or four, no sparse residency, no modifiers. Written
//! again here, not copied, from those files.
//!
//! An image is an array of layers; each layer holds every mip level, one
//! after another, level 0 first. A level is block-linear: memory is an
//! array of tiles ("blocks"), each a stack of GOBs - 64 bytes by 8 rows -
//! one GOB wide, `2^y_log2` GOBs tall and `2^z_log2` deep. The tile size
//! is chosen once for the image from level 0's size, the way NVIDIA's
//! own driver chooses it (nil's `Tiling::choose`, from reverse
//! engineering), and every level clamps it to less than twice its own
//! extent (`Tiling::clamp`) - which the hardware does too, at each LOD,
//! so the two must agree. Each level is padded to whole tiles. The layer
//! stride is the levels' total rounded up to level 0's tile size.
//!
//! A compressed format's element is its block: BC1 is 8 bytes for 4x4
//! texels, and every extent here in bytes or rows counts blocks.
//!
//! A linear image is one 2D level of one layer, rows at a pitch - the
//! only linear shape the hardware samples or renders (nil's
//! `new_linear` asserts the same).
//!
//! An image of four samples is laid out as the image of its samples: a
//! pixel is a 2x2 square of them (nil's `SampleLayout::_2x2`, which is
//! what `choose_sample_layout` gives four), sample `s` of pixel (x, y)
//! the element at (2x + (s & 1), 2y + (s >> 1)) - so the memory is that
//! of an image twice as wide and twice as tall. The tile height is still
//! chosen from the height in pixels and then clamped to the rows there
//! are, which are rows of samples (`Tiling::choose` takes `extent_px`
//! and clamps with `extent_px.to_B(format, sample_layout)`). One level,
//! 2D, block-linear: nil asserts as much of what it makes (`new_linear`:
//! one sample; `level_extent_px`: level 0 unless 1x1).
//!
//! ## The texture header
//!
//! Ampere reads the Maxwell header format, `TEXHEAD_BL` and
//! `TEXHEAD_PITCH` in clb097tex.h, with Pascal's extra height and depth
//! bits (clc097tex.h). Every field set here is set the way nil's
//! `nvb097_fill_image_view_desc` sets it; the tests decode the words
//! against those headers by field name.

/// Levels an image may have: 16384 is 2^14, so fifteen; nil keeps room
/// for sixteen.
pub const MAX_LEVELS: usize = 16;

/// What a format is to the layout: the bytes of one element (a texel,
/// or a compressed block) and the texels one element covers.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Element {
    pub bytes: u32,
    pub block_w: u32,
    pub block_h: u32,
}

impl Element {
    pub const fn texel(bytes: u32) -> Element {
        Element { bytes, block_w: 1, block_h: 1 }
    }

    pub const fn block(bytes: u32, w: u32, h: u32) -> Element {
        Element { bytes, block_w: w, block_h: h }
    }

    pub fn compressed(&self) -> bool {
        self.block_w > 1 || self.block_h > 1
    }
}

/// An image's dimensionality.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Dim {
    One,
    Two,
    Three,
}

/// The square a pixel's samples are laid out in, across and down, for a
/// sample count images are made with: one sample is itself, four are
/// nil's `_2x2` (`px_extent_sa`). None for any other count - two and
/// eight have layouts on the card (2X1_D3D, 4X2_D3D) that nothing here
/// makes.
pub const fn sample_grid(samples: u32) -> Option<(u32, u32)> {
    match samples {
        1 => Some((1, 1)),
        4 => Some((2, 2)),
        _ => None,
    }
}

/// Where sample `s` of a pixel is in that square, across and down
/// (nil's `sa_offset` for `_2x2`: `(s & 1, s >> 1)`; one sample is at
/// the origin).
pub const fn sample_offset(samples: u32, s: u32) -> (u32, u32) {
    if samples == 4 { (s & 1, (s >> 1) & 1) } else { (0, 0) }
}

/// GOB size: 64 bytes by 8 rows on every generation since Fermi.
pub const GOB_BYTES: u32 = 64;
pub const GOB_ROWS: u32 = 8;

/// A tile's shape in GOBs, log 2: one GOB wide always (nil's x_log2 is
/// only ever non-zero for sparse images).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Tiling {
    pub y_log2: u32,
    pub z_log2: u32,
}

/// ceil(log2(n)) for n >= 1.
fn ceil_log2(n: u32) -> u32 {
    if n <= 1 { 0 } else { 32 - (n - 1).leading_zeros() }
}

impl Tiling {
    /// A tile's extent: bytes across, rows down, slices deep.
    pub fn extent(&self) -> (u32, u32, u32) {
        (GOB_BYTES, GOB_ROWS << self.y_log2, 1 << self.z_log2)
    }

    /// Bytes a tile takes.
    pub fn bytes(&self) -> u32 {
        (GOB_BYTES * GOB_ROWS) << (self.y_log2 + self.z_log2)
    }

    /// nil's `Tiling::clamp`: no taller or deeper than the extent's
    /// GOBs, rounded up to a power of two. `rows` and `depth` are the
    /// extent in element rows and slices.
    pub fn clamp(&self, rows: u32, depth: u32) -> Tiling {
        Tiling {
            y_log2: self.y_log2.min(ceil_log2(rows.div_ceil(GOB_ROWS).max(1))),
            z_log2: self.z_log2.min(ceil_log2(depth.max(1))),
        }
    }

    /// The BLOCK_SIZE word the colour target, the zeta target and the
    /// copy engine share: width one GOB (3:0), height (7:4), depth
    /// (11:8), in GOBs, log 2.
    pub fn block_size(&self) -> u32 {
        (self.y_log2 << 4) | (self.z_log2 << 8)
    }
}

/// One level of an image: where it starts in a layer, its tiling, and
/// its row stride in bytes (whole tiles across, for a tiled level).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Level {
    pub offset: u64,
    pub tiling: Tiling,
    pub row_stride: u32,
}

/// Where everything in an image is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Layout {
    pub dim: Dim,
    pub el: Element,
    /// Level 0's extent in texels, and the layer count.
    pub width: u32,
    pub height: u32,
    pub depth: u32,
    pub layers: u32,
    pub levels: u32,
    /// Samples a pixel: one, or four (a 2D image of one level, laid out
    /// as its samples - see the top).
    pub samples: u32,
    /// Pitch-linear (one 2D level, one layer) rather than block-linear.
    pub linear: bool,
    pub level: [Level; MAX_LEVELS],
    /// Bytes from one layer to the next.
    pub array_stride: u64,
    /// Bytes the image takes, a multiple of `align`.
    pub size: u64,
    pub align: u32,
}

/// `v` at mip level `l`: halved per level, never below one.
pub fn minify(v: u32, l: u32) -> u32 {
    (v >> l).max(1)
}

impl Layout {
    /// A block-linear image, as nil lays it out (`new_tiled`). `view_2d`:
    /// the image may be viewed or drawn as 2D slices (a 3D image created
    /// 2D_ARRAY_COMPATIBLE) - its tiles are then one slice deep, which
    /// makes each slice of a level a plain 2D surface (nil's
    /// IMAGE_USAGE_2D_VIEW_BIT).
    #[allow(clippy::too_many_arguments)]
    pub fn tiled(dim: Dim, el: Element, width: u32, height: u32, depth: u32, layers: u32, levels: u32,
                 view_2d: bool) -> Layout {
        Layout::tiled_of(dim, el, width, height, depth, layers, levels, view_2d, 1)
    }

    /// A block-linear 2D image of `samples` samples a pixel (one or
    /// four), one level: nil's `new_tiled` with the sample layout
    /// `choose_sample_layout` gives. None for a count with no layout
    /// here, or a compressed format (a block is not a sample).
    pub fn multisampled(el: Element, width: u32, height: u32, layers: u32, samples: u32) -> Option<Layout> {
        if sample_grid(samples).is_none() || (samples > 1 && el.compressed()) {
            return None;
        }
        Some(Layout::tiled_of(Dim::Two, el, width, height, 1, layers, 1, false, samples))
    }

    #[allow(clippy::too_many_arguments)]
    fn tiled_of(dim: Dim, el: Element, width: u32, height: u32, depth: u32, layers: u32, levels: u32,
                view_2d: bool, samples: u32) -> Layout {
        let levels = levels.clamp(1, MAX_LEVELS as u32);
        let mut chosen = Tiling::default();
        match dim {
            Dim::One => {}
            Dim::Two => {
                chosen.y_log2 = match height {
                    86.. => 4,
                    43.. => 3,
                    22.. => 2,
                    11.. => 1,
                    _ => 0,
                };
            }
            Dim::Three => {
                chosen.z_log2 = match depth {
                    11.. => 4,
                    6.. => 3,
                    3.. => 2,
                    2.. => 1,
                    _ => 0,
                };
            }
        }
        if view_2d {
            chosen.z_log2 = 0;
        }
        let mut layout = Layout {
            dim, el, width, height, depth: depth.max(1), layers: layers.max(1), levels, samples, linear: false,
            level: [Level::default(); MAX_LEVELS], array_stride: 0, size: 0, align: 0,
        };
        let (_, rows0, d0) = layout.level_extent_bytes(0);
        let chosen = chosen.clamp(rows0, d0);
        let mut layer_size = 0u64;
        for l in 0..levels {
            let (w, rows, d) = layout.level_extent_bytes(l);
            let tiling = chosen.clamp(rows, d);
            let (tw, th, td) = tiling.extent();
            let (w, rows, d) = (w.next_multiple_of(tw), rows.next_multiple_of(th), d.next_multiple_of(td));
            layout.level[l as usize] = Level { offset: layer_size, tiling, row_stride: w };
            layer_size += w as u64 * rows as u64 * d as u64;
        }
        let tile0 = layout.level[0].tiling.bytes();
        layout.array_stride = layer_size.next_multiple_of(tile0 as u64);
        layout.align = tile0.max(4096);
        layout.size = (layout.array_stride * layout.layers as u64).next_multiple_of(layout.align as u64);
        layout
    }

    /// A pitch-linear 2D image of one level and one layer, rows at a
    /// multiple of `row_align` bytes (the sampler needs 32, the colour
    /// target 128; this driver has always used 256).
    pub fn linear(el: Element, width: u32, height: u32, row_align: u32) -> Layout {
        let (w_el, h_el) = (width.div_ceil(el.block_w), height.div_ceil(el.block_h));
        let row_stride = (w_el * el.bytes).next_multiple_of(row_align);
        let size = (row_stride as u64 * h_el as u64).next_multiple_of(row_align as u64);
        let mut level = [Level::default(); MAX_LEVELS];
        level[0] = Level { offset: 0, tiling: Tiling::default(), row_stride };
        Layout {
            dim: Dim::Two, el, width, height, depth: 1, layers: 1, levels: 1, samples: 1, linear: true, level,
            array_stride: size, size, align: row_align,
        }
    }

    /// Level `l`'s extent in texels (pixels, whatever the sample count).
    pub fn level_extent(&self, l: u32) -> (u32, u32, u32) {
        (minify(self.width, l), minify(self.height, l), minify(self.depth, l))
    }

    /// The square a pixel's samples take, across and down: (1, 1) for
    /// one sample, (2, 2) for four.
    pub fn px_sa(&self) -> (u32, u32) {
        match sample_grid(self.samples) {
            Some(g) => g,
            None => (1, 1),
        }
    }

    /// Level `l`'s extent in samples (nil's `level_extent_sa`): what a
    /// render target's height and a copy's rectangle count in.
    pub fn level_extent_sa(&self, l: u32) -> (u32, u32, u32) {
        let (w, h, d) = self.level_extent(l);
        let (sx, sy) = self.px_sa();
        (w * sx, h * sy, d)
    }

    /// Level `l`'s extent in elements (compressed blocks count as one;
    /// each sample of a multisampled image is one).
    pub fn level_extent_el(&self, l: u32) -> (u32, u32, u32) {
        let (w, h, d) = self.level_extent_sa(l);
        (w.div_ceil(self.el.block_w), h.div_ceil(self.el.block_h), d)
    }

    /// A multisampled image as the image of its samples: the same
    /// memory, tiling and strides, one sample, twice the width and
    /// height (nil's `msaa_as_samples`) - what a copy between two
    /// multisampled images copies, a rectangle of samples. An image of
    /// one sample is itself.
    pub fn as_samples(&self) -> Layout {
        let (w, h, _) = self.level_extent_sa(0);
        Layout { width: w, height: h, samples: 1, ..*self }
    }

    /// Level `l`'s extent in bytes across, element rows, and slices.
    pub fn level_extent_bytes(&self, l: u32) -> (u32, u32, u32) {
        let (w, h, d) = self.level_extent_el(l);
        (w * self.el.bytes, h, d)
    }

    /// Where level `l` of layer `layer` starts.
    pub fn level_layer_offset(&self, l: u32, layer: u32) -> u64 {
        self.level[l as usize].offset + layer as u64 * self.array_stride
    }

    /// Bytes from one slice of a 3D level to the next, when its tiles
    /// are one slice deep: the level's padded rows (nil's
    /// `level_depth_stride_B`).
    pub fn depth_stride(&self, l: u32) -> u64 {
        let lv = &self.level[l as usize];
        let (_, rows, _) = self.level_extent_bytes(l);
        let (_, th, _) = lv.tiling.extent();
        lv.row_stride as u64 * rows.next_multiple_of(th) as u64
    }

    /// Where slice `z` of 3D level `l` starts, within the level: whole
    /// tiles of slices before it, then whole GOB planes inside its tile
    /// (nil's `level_z_offset_B`).
    pub fn level_z_offset(&self, l: u32, z: u32) -> u64 {
        let lv = &self.level[l as usize];
        let t = lv.tiling;
        let (w, rows, _) = self.level_extent_bytes(l);
        let (tw, th, _) = t.extent();
        let tiles = w.div_ceil(tw) as u64 * rows.div_ceil(th) as u64;
        let z_tile = (z >> t.z_log2) as u64;
        let z_gob = (z & ((1 << t.z_log2) - 1)) as u64;
        tiles * z_tile * t.bytes() as u64 + (tw * th) as u64 * z_gob
    }

    /// Bytes one layer of level `l` covers, from its start.
    pub fn level_layer_size(&self, l: u32) -> u64 {
        let lv = &self.level[l as usize];
        let (w, rows, d) = self.level_extent_bytes(l);
        if self.linear {
            return lv.row_stride as u64 * (rows as u64 - 1) + w as u64;
        }
        let (_, th, td) = lv.tiling.extent();
        lv.row_stride as u64 * rows.next_multiple_of(th) as u64 * d.next_multiple_of(td) as u64
    }

    /// Level `l` of a 3D image whose tiles are one slice deep, as a 2D
    /// array image of one level with a layer per slice: the layout, and
    /// where its level starts (nil's `_3d_level_as_2d_array`). For a 2D
    /// view of a 3D image, and for drawing into one of its slices.
    pub fn level_as_2d_array(&self, l: u32) -> Option<(Layout, u64)> {
        let lv = self.level[l as usize];
        if self.dim != Dim::Three || self.linear || lv.tiling.z_log2 != 0 {
            return None;
        }
        let (w, h, d) = self.level_extent(l);
        let mut level = [Level::default(); MAX_LEVELS];
        level[0] = Level { offset: 0, ..lv };
        let stride = self.depth_stride(l);
        Some((Layout {
            dim: Dim::Two, el: self.el, width: w, height: h, depth: 1, layers: d, levels: 1, samples: 1,
            linear: false, level, array_stride: stride, size: stride * d as u64, align: lv.tiling.bytes(),
        }, lv.offset))
    }

    /// Level `l` alone, as an image of one level of its own extent and
    /// tiling: the layout, and where the level starts (nil's
    /// `image_level_as_single_level` as NVK's `image_single_level_view`
    /// uses it - for a storage view of a 3D image, whose header cannot
    /// name a base level the surface unit honours). Only for an image of
    /// one layer: the header's layer stride would be the one level's.
    pub fn single_level(&self, l: u32) -> Option<(Layout, u64)> {
        if l >= self.levels || self.layers != 1 || self.linear {
            return None;
        }
        let lv = self.level[l as usize];
        let (w, h, d) = self.level_extent(l);
        let mut level = [Level::default(); MAX_LEVELS];
        level[0] = Level { offset: 0, ..lv };
        let size = self.level_layer_size(l);
        Some((Layout {
            dim: self.dim, el: self.el, width: w, height: h, depth: d, layers: 1, levels: 1,
            samples: self.samples, linear: false, level, array_stride: size, size, align: lv.tiling.bytes(),
        }, lv.offset))
    }
}

// ---- the texture header -----------------------------------------------------

/// How the sampler reads a format: COMPONENTS (component sizes), each
/// component's data type (NUM_SNORM 1, UNORM 2, SINT 3, UINT 4, FLOAT 7)
/// and the sources X, Y, Z, W take - IN_ZERO 0, IN_R 2, IN_G 3, IN_B 4,
/// IN_A 5, IN_ONE_INT 6, IN_ONE_FLOAT 7 (clb097tex.h) - after a view's
/// swizzle has been applied.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct TicFormat {
    pub comps: u32,
    pub types: [u32; 4],
    pub sources: [u32; 4],
    pub srgb: bool,
}

/// TEXTURE_TYPE.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ViewType {
    One = 0,
    Two = 1,
    Three = 2,
    Cube = 3,
    OneArray = 4,
    TwoArray = 5,
    CubeArray = 8,
}

/// What a view sees of an image.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct View {
    pub ty: ViewType,
    pub base_level: u32,
    pub levels: u32,
    pub base_layer: u32,
    pub layers: u32,
    /// VK_EXT_image_view_min_lod's clamp, in levels from the image's 0.
    pub min_lod: f32,
}

/// MULTI_SAMPLE_COUNT (TEXHEAD_BL, 235:232): MODE_1X1 for one sample,
/// MODE_2X2 for four - the layout an image of four is made in, as nil's
/// `nil_rs_to_nvb097_multi_sample_count` names it. With it the header's
/// width and height stay the image's in pixels (nil's `normalize_extent`
/// widens them only for a storage view), and a fetch names the sample.
pub const MULTI_SAMPLE_COUNT_1X1: u32 = 0;
pub const MULTI_SAMPLE_COUNT_2X2: u32 = 2;

/// HEADER_VERSION.
const SELECT_PITCH: u32 = 2;
const SELECT_BLOCKLINEAR: u32 = 3;
/// TEXTURE_TYPE for a pitch image.
const TWO_D_NO_MIPMAP: u32 = 7;
/// BORDER_SIZE: the colour comes from the sampler.
const BORDER_SAMPLER_COLOR: u32 = 7;

/// An unsigned fixed point value of `bits` bits, eight of them
/// fractional, clamped and rounded (nil's `set_ufixed`).
pub fn ufixed(v: f32, bits: u32) -> u32 {
    let max = ((1u32 << bits) - 1) as f32;
    let scaled = (v * 256.0).clamp(0.0, max);
    (scaled + 0.5) as u32
}

/// The texture header for `view` of the image laid out as `layout`,
/// whose memory starts at card address `va`. None for what the header
/// cannot say: a view past the image, a block-linear address not on a
/// 512-byte boundary, a pitch image that is not one 2D level, a
/// multisampled image seen as anything but 2D or a 2D array.
pub fn tic(layout: &Layout, va: u64, format: &TicFormat, view: &View) -> Option<[u32; 8]> {
    if view.levels == 0 || view.base_level + view.levels > layout.levels || view.layers == 0 {
        return None;
    }
    let msc = match layout.samples {
        1 => MULTI_SAMPLE_COUNT_1X1,
        4 if !layout.linear && matches!(view.ty, ViewType::Two | ViewType::TwoArray) => MULTI_SAMPLE_COUNT_2X2,
        _ => return None,
    };
    let three = view.ty == ViewType::Three;
    let layer_va = va + if three { 0 } else { view.base_layer as u64 * layout.array_stride };
    if !three && view.base_layer + view.layers > layout.layers {
        return None;
    }
    // The extent: level 0's, in texels; the third dimension a 3D image's
    // depth, a cube array's cube count, an array's layers.
    let depth = match view.ty {
        ViewType::Three => layout.depth,
        ViewType::Cube | ViewType::CubeArray => {
            if view.layers % 6 != 0 {
                return None;
            }
            view.layers / 6
        }
        _ => view.layers,
    };
    let (width, height) = (layout.width, layout.height);
    let mut w = [0u32; 8];
    w[0] = format.comps | (format.types[0] << 7) | (format.types[1] << 10) | (format.types[2] << 13)
        | (format.types[3] << 16) | (format.sources[0] << 19) | (format.sources[1] << 22)
        | (format.sources[2] << 25) | (format.sources[3] << 28);
    // Quality: LOD_ANISO_QUALITY2, LOD_ANISO_QUALITY and LOD_ISO_QUALITY
    // high (bits 112, 113, 114).
    let quality = 0b111 << 16;
    if layout.linear {
        if view.ty != ViewType::Two && view.ty != ViewType::TwoArray || view.levels != 1 || view.layers != 1 {
            return None;
        }
        let pitch = layout.level[0].row_stride;
        if layer_va % 32 != 0 || pitch % 32 != 0 {
            return None;
        }
        w[1] = layer_va as u32 & 0xffff_ffe0;
        w[2] = ((layer_va >> 32) as u32 & 0xffff) | (SELECT_PITCH << 21);
        w[3] = ((pitch >> 5) & 0xffff) | quality;
        w[4] = ((width - 1) & 0xffff) | (TWO_D_NO_MIPMAP << 23);
    } else {
        if layer_va % 512 != 0 {
            return None;
        }
        let t = layout.level[0].tiling;
        w[1] = layer_va as u32 & 0xffff_fe00;
        w[2] = ((layer_va >> 32) as u32 & 0xffff) | (SELECT_BLOCKLINEAR << 21);
        // MAX_MIP_LEVEL: the image's last level - but zero for a view of
        // level 0 alone of one layer, as nil does, since the sampler's
        // unnormalized-coordinates bit is ignored for a header with more.
        let max_mip = if !three && view.layers == 1 && view.base_level == 0 && view.levels == 1 {
            0
        } else {
            layout.levels - 1
        };
        w[3] = (t.y_log2 << 3) | (t.z_log2 << 6) | quality | (max_mip << 28);
        w[4] = ((width - 1) & 0xffff) | ((view.ty as u32) << 23);
    }
    // Pascal's HEIGHT_MINUS_ONE_BIT16 (146) and DEPTH_MINUS_ONE_BIT14
    // (145), then sRGB (150) and the border from the sampler (159:157).
    let (h1, d1) = (height - 1, depth - 1);
    w[4] |= (((h1 >> 16) & 1) << 18) | (((d1 >> 14) & 1) << 17) | ((format.srgb as u32) << 22)
        | (BORDER_SAMPLER_COLOR << 29);
    // HEIGHT_MINUS_ONE, DEPTH_MINUS_ONE, NORMALIZED_COORDS - the sampler
    // forces unnormalized coordinates when it wants them.
    w[5] = (h1 & 0xffff) | ((d1 & 0x3fff) << 16) | (1 << 31);
    // ANISO_FINE_SPREAD_FUNC TWO (216:215 = 2), ANISO_COARSE_SPREAD_FUNC
    // ONE (218:217 = 1).
    w[6] = (2 << 23) | (1 << 25);
    // The view's levels, the sample layout, and the minimum LOD clamp
    // relative to its base.
    let max_view = view.base_level + view.levels - 1;
    w[7] = view.base_level | (max_view << 4) | (msc << 8)
        | (ufixed(view.min_lod - view.base_level as f32, 12) << 12);
    Some(w)
}

/// HEADER_VERSION SELECT_ONE_D_BUFFER and TEXTURE_TYPE ONE_D_BUFFER
/// (clb097tex.h, TEXHEAD_1D).
const SELECT_ONE_D_BUFFER: u32 = 0;
const ONE_D_BUFFER: u32 = 6;

/// The texture header for a texel buffer: `elements` elements of
/// `format` from card address `va` - the one header both a uniform and
/// a storage texel buffer are read and written through (TLD for the
/// first, the surface instructions for the second), as nil's
/// `nvb097_nil_fill_buffer_desc` fills it: the format and identity
/// sources, the 48-bit address, ONE_D_BUFFER, the width minus one in
/// two halves, sRGB, no sector promotion. None for no elements or more
/// than the 32-bit width holds.
pub fn buffer_tic(va: u64, format: &TicFormat, elements: u64) -> Option<[u32; 8]> {
    if elements == 0 || elements > 1 << 32 || va >> 48 != 0 {
        return None;
    }
    let n = (elements - 1) as u32;
    let mut w = [0u32; 8];
    w[0] = format.comps | (format.types[0] << 7) | (format.types[1] << 10) | (format.types[2] << 13)
        | (format.types[3] << 16) | (format.sources[0] << 19) | (format.sources[1] << 22)
        | (format.sources[2] << 25) | (format.sources[3] << 28);
    // ADDRESS_BITS31TO0 (63:32), ADDRESS_BITS47TO32 (79:64),
    // HEADER_VERSION (87:85).
    w[1] = va as u32;
    w[2] = ((va >> 32) as u32 & 0xffff) | (SELECT_ONE_D_BUFFER << 21);
    // WIDTH_MINUS_ONE_BITS31TO16 (111:96).
    w[3] = n >> 16;
    // WIDTH_MINUS_ONE_BITS15TO0 (143:128), S_R_G_B_CONVERSION (150),
    // TEXTURE_TYPE (154:151), SECTOR_PROMOTION NO_PROMOTION (0).
    w[4] = (n & 0xffff) | ((format.srgb as u32) << 22) | (ONE_D_BUFFER << 23);
    Some(w)
}

/// The null descriptor, nil's `nvb097_fill_null_desc`: an R8_UNORM
/// block-linear 2D array whose sources are all ZERO, over the page at
/// `zero_va`, with RES_VIEW_MIN_MIP_LEVEL 1 above RES_VIEW_MAX_MIP_LEVEL
/// 0 - no level in view, so a sample or a surface load reads zeros and a
/// surface store or atomic lands nowhere, whatever shape the instruction
/// names. RESERVED4A = 4 and RESERVED7Y = 0x80 as nil sets them ("copied
/// from the D3D12 driver"). None for a page off a 512-byte boundary.
pub fn null_tic(zero_va: u64) -> Option<[u32; 8]> {
    if zero_va % 512 != 0 || zero_va >> 48 != 0 {
        return None;
    }
    // COMPONENTS R8 (0x1d), the four types UNORM (2), sources IN_ZERO.
    let mut w = [0u32; 8];
    w[0] = 0x1d | (2 << 7) | (2 << 10) | (2 << 13) | (2 << 16);
    w[1] = zero_va as u32 & 0xffff_fe00;
    w[2] = ((zero_va >> 32) as u32 & 0xffff) | (SELECT_BLOCKLINEAR << 21);
    // TEXTURE_TYPE TWO_D_ARRAY (154:151), BORDER_SIZE sampler colour
    // (159:157), RESERVED4A (146:144) = 4.
    w[4] = ((ViewType::TwoArray as u32) << 23) | (BORDER_SAMPLER_COLOR << 29) | (4 << 16);
    // NORMALIZED_COORDS (191).
    w[5] = 1 << 31;
    // RES_VIEW_MIN_MIP_LEVEL (227:224) 1, MAX (231:228) 0, RESERVED7Y
    // (255:248) 0x80.
    w[7] = 1 | (0x80 << 24);
    Some(w)
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;

    const RGBA8: Element = Element::texel(4);
    const BC1: Element = Element::block(8, 4, 4);

    /// nil's layout worked by hand: a 256x256 RGBA8 image with every
    /// level. Height 256 chooses 4 (16 GOBs tall); level 0's 32 GOB rows
    /// leave it at 4. Level by level the clamp follows ceil(log2(rows /
    /// 8)): 128 rows -> 16 GOBs -> 4; 64 -> 8 GOBs -> 3; 32 -> 2; 16 ->
    /// 1; 8, 4, 2, 1 -> 0. Rows pad to the tile, width to 64 bytes.
    #[test]
    fn a_full_mip_chain_is_nils() {
        let l = Layout::tiled(Dim::Two, RGBA8, 256, 256, 1, 1, 9, false);
        let want: [(u64, u32, u32); 9] = [
            (0, 4, 1024),
            (1024 * 256, 4, 512),
            (1024 * 256 + 512 * 128, 3, 256),
            (1024 * 256 + 512 * 128 + 256 * 64, 2, 128),
            (1024 * 256 + 512 * 128 + 256 * 64 + 128 * 32, 1, 64),
            (1024 * 256 + 512 * 128 + 256 * 64 + 128 * 32 + 64 * 16, 0, 64),
            (1024 * 256 + 512 * 128 + 256 * 64 + 128 * 32 + 64 * 16 + 64 * 8, 0, 64),
            (1024 * 256 + 512 * 128 + 256 * 64 + 128 * 32 + 64 * 16 + 64 * 16, 0, 64),
            (1024 * 256 + 512 * 128 + 256 * 64 + 128 * 32 + 64 * 16 + 64 * 24, 0, 64),
        ];
        for (i, (off, y, stride)) in want.iter().enumerate() {
            let lv = l.level[i];
            std::assert_eq!((lv.offset, lv.tiling.y_log2, lv.row_stride), (*off, *y, *stride), "level {i}");
        }
        // The layer: everything, rounded to level 0's 8 KiB tile.
        let total = want[8].0 + 64 * 8;
        std::assert_eq!(l.array_stride, total.next_multiple_of(8192));
        std::assert_eq!(l.align, 8192);
        std::assert_eq!(l.size, l.array_stride);
    }

    /// Unity's default texture, id 15 in the crash log: 4x4, three
    /// levels, RGBA8. Height 4 chooses one GOB; each level is one GOB
    /// (512 bytes); the layer rounds to the 512-byte tile, the image to
    /// a page.
    #[test]
    fn unitys_small_default_texture() {
        let l = Layout::tiled(Dim::Two, RGBA8, 4, 4, 1, 1, 3, false);
        std::assert_eq!(l.level.map(|x| x.offset)[..3], [0, 512, 1024]);
        std::assert_eq!(l.array_stride, 1536);
        std::assert_eq!((l.align, l.size), (4096, 4096));
    }

    /// A cube: six layers of a 1x1 image, each one GOB, laid end to end.
    #[test]
    fn a_cube_is_six_layers() {
        let l = Layout::tiled(Dim::Two, RGBA8, 1, 1, 1, 6, 1, false);
        std::assert_eq!(l.array_stride, 512);
        std::assert_eq!(l.level_layer_offset(0, 5), 5 * 512);
        std::assert_eq!(l.size, 4096);
    }

    /// A 3D image chooses its tile depth from its depth and leaves the
    /// height at one GOB: 4x4x16 (Unity's id 29) takes z_log2 4 (16
    /// slices >= 11), clamped to ceil(log2(16)) = 4 - one tile of 16
    /// GOBs, 8 KiB. Slice 5 is GOB plane 5 of it.
    #[test]
    fn a_3d_image_tiles_in_depth() {
        let l = Layout::tiled(Dim::Three, RGBA8, 4, 4, 16, 1, 1, false);
        std::assert_eq!(l.level[0].tiling, Tiling { y_log2: 0, z_log2: 4 });
        std::assert_eq!(l.array_stride, 8192);
        std::assert_eq!(l.level_z_offset(0, 5), 5 * 512);
        // Created 2D_ARRAY_COMPATIBLE, its slices are separate planes.
        let v = Layout::tiled(Dim::Three, RGBA8, 4, 4, 16, 1, 1, true);
        std::assert_eq!(v.level[0].tiling, Tiling { y_log2: 0, z_log2: 0 });
        std::assert_eq!(v.depth_stride(0), 512);
        std::assert_eq!(v.level_z_offset(0, 5), 5 * 512);
        let (a, off) = v.level_as_2d_array(0).unwrap();
        std::assert_eq!((a.layers, a.array_stride, off), (16, 512, 0));
        // Depth 5 chooses 2 (3..6), level 1's depth 2 clamps it to 1.
        let m = Layout::tiled(Dim::Three, RGBA8, 64, 64, 5, 1, 2, false);
        std::assert_eq!(m.level[0].tiling.z_log2, 2);
        std::assert_eq!(m.level[1].tiling.z_log2, 1);
        // Level 0: 256 bytes x 64 rows x 8 slices - 5 padded to whole
        // tiles of 4.
        std::assert_eq!(m.level[1].offset, 256 * 64 * 8);
    }

    /// A compressed image counts blocks: 64x64 BC1 is 16x16 blocks of 8
    /// bytes - 128 bytes across, 16 rows. Height 64 (texels) chooses 3,
    /// the 16 rows (two GOBs) clamp it to 1.
    #[test]
    fn a_compressed_image_counts_blocks() {
        let l = Layout::tiled(Dim::Two, BC1, 64, 64, 1, 1, 3, false);
        std::assert_eq!(l.level_extent_el(0), (16, 16, 1));
        std::assert_eq!((l.level[0].tiling.y_log2, l.level[0].row_stride), (1, 128));
        std::assert_eq!(l.level[1].offset, 128 * 16);
        // Level 1: 32x32 texels, 8x8 blocks, 64 bytes x 8 rows.
        std::assert_eq!((l.level[1].tiling.y_log2, l.level[1].row_stride), (0, 64));
        // Level 2: 16x16, 4x4 blocks: still a whole GOB.
        std::assert_eq!(l.level[2].offset, 128 * 16 + 64 * 8);
        // A level smaller than a block is one block.
        std::assert_eq!(Layout::tiled(Dim::Two, BC1, 2, 2, 1, 1, 1, false).level_extent_el(0), (1, 1, 1));
    }

    /// Four samples, nil's way, worked by hand: 64x64 RGBA8 is 128x128
    /// samples - 512 bytes by 128 rows. `Tiling::choose` takes the height
    /// in pixels, 64, which chooses 3 (eight GOBs, 64 rows); the clamp
    /// takes the rows there are, 128 of samples, sixteen GOBs, which
    /// leaves 3. A one-sample image of 128x128 chooses 4: the two are the
    /// same bytes and rows and differ in the tile, which is why the layout
    /// is told the samples and not handed an image twice the size.
    #[test]
    fn four_samples_are_laid_out_as_nil_lays_them() {
        let l = Layout::multisampled(RGBA8, 64, 64, 1, 4).unwrap();
        std::assert_eq!((l.width, l.height, l.samples), (64, 64, 4));
        std::assert_eq!(l.level_extent(0), (64, 64, 1));
        std::assert_eq!(l.level_extent_sa(0), (128, 128, 1));
        std::assert_eq!(l.level_extent_el(0), (128, 128, 1));
        std::assert_eq!(l.level_extent_bytes(0), (512, 128, 1));
        std::assert_eq!((l.level[0].tiling.y_log2, l.level[0].row_stride), (3, 512));
        std::assert_eq!((l.array_stride, l.align, l.size), (512 * 128, 4096, 512 * 128));
        let twice = Layout::tiled(Dim::Two, RGBA8, 128, 128, 1, 1, 1, false);
        std::assert_eq!((twice.level[0].tiling.y_log2, twice.array_stride), (4, 512 * 128));
        // 5x5: ten samples a row are 40 bytes, one GOB across; height 5
        // chooses one GOB, the ten rows pad to sixteen. Two layers, each
        // a kibibyte; the image a page.
        let s = Layout::multisampled(RGBA8, 5, 5, 2, 4).unwrap();
        std::assert_eq!((s.level[0].tiling.y_log2, s.level[0].row_stride), (0, 64));
        std::assert_eq!((s.array_stride, s.level_layer_offset(0, 1), s.size), (1024, 1024, 4096));
        std::assert_eq!(s.level_layer_size(0), 1024);
        // 1080p, the size a game draws at: 3840x2160 samples, 15360 bytes
        // by 2160 rows; sixteen GOBs to a tile (the clamp allows 270
        // GOBs), 128 rows, so 2176 rows; 8 KiB tiles.
        let hd = Layout::multisampled(RGBA8, 1920, 1080, 1, 4).unwrap();
        std::assert_eq!((hd.level[0].tiling.y_log2, hd.level[0].row_stride), (4, 15360));
        std::assert_eq!((hd.array_stride, hd.align), (15360 * 2176, 8192));
        // One sample through the same door is `tiled`'s image.
        std::assert_eq!(Layout::multisampled(RGBA8, 64, 64, 3, 1).unwrap(),
                        Layout::tiled(Dim::Two, RGBA8, 64, 64, 1, 3, 1, false));
        // Two and eight have no layout here; a block is not a sample.
        std::assert!(Layout::multisampled(RGBA8, 64, 64, 1, 2).is_none());
        std::assert!(Layout::multisampled(RGBA8, 64, 64, 1, 8).is_none());
        std::assert!(Layout::multisampled(BC1, 64, 64, 1, 4).is_none());
    }

    /// Where a pixel's samples are (nil's `sa_offset` for `_2x2`: x is
    /// `s & 1`, y is `s >> 1`), and the image of samples (nil's
    /// `msaa_as_samples`): the same memory read as one sample, twice the
    /// width and height, the tiling and strides untouched.
    #[test]
    fn a_pixel_is_a_square_of_its_samples() {
        std::assert_eq!(sample_grid(4), Some((2, 2)));
        std::assert_eq!(sample_grid(1), Some((1, 1)));
        std::assert_eq!([0, 1, 2, 3].map(|s| sample_offset(4, s)), [(0, 0), (1, 0), (0, 1), (1, 1)]);
        std::assert_eq!(sample_offset(1, 0), (0, 0));
        let l = Layout::multisampled(RGBA8, 64, 64, 2, 4).unwrap();
        let sa = l.as_samples();
        std::assert_eq!((sa.width, sa.height, sa.samples), (128, 128, 1));
        std::assert_eq!((sa.level, sa.array_stride, sa.size, sa.align), (l.level, l.array_stride, l.size, l.align));
        std::assert_eq!(sa.level_extent_bytes(0), l.level_extent_bytes(0));
        let one = Layout::tiled(Dim::Two, RGBA8, 64, 64, 1, 1, 1, false);
        std::assert_eq!(one.as_samples(), one);
    }

    // ---- the header, decoded by the class header's own field names ----

    /// clb097tex.h and clc097tex.h, as NVIDIA publishes them (MIT): the
    /// field positions the words are checked against come from there,
    /// not from the code that built the words.
    const CLB097TEX: &str = include_str!("../tests/nvidia/clb097tex.h");
    const CLC097TEX: &str = include_str!("../tests/nvidia/clc097tex.h");

    /// A `#define NAME MW(hi:lo)` (or `hi:lo`) field: (hi, lo).
    fn field(header: &str, name: &str) -> (u32, u32) {
        for line in header.lines() {
            let mut it = line.split_whitespace();
            if it.next() != Some("#define") || it.next() != Some(name) {
                continue;
            }
            let v = it.next().unwrap().trim_start_matches("MW(").trim_end_matches(')');
            let (hi, lo) = v.split_once(':').unwrap();
            return (hi.parse().unwrap(), lo.parse().unwrap());
        }
        std::panic!("{name} is not in the header");
    }

    /// A `#define NAME 0x...` value.
    fn value(header: &str, name: &str) -> u32 {
        for line in header.lines() {
            let mut it = line.split_whitespace();
            if it.next() == Some("#define") && it.next() == Some(name) {
                let v = it.next().unwrap().trim_start_matches('(').trim_end_matches(')');
                return u32::from_str_radix(v.trim_start_matches("0x"), 16).unwrap();
            }
        }
        std::panic!("{name} is not in the header");
    }

    /// Bits hi..lo of a header's 256 bits.
    fn get(w: &[u32; 8], (hi, lo): (u32, u32)) -> u32 {
        let mut v = 0u64;
        for b in (lo..=hi).rev() {
            v = (v << 1) | ((w[(b / 32) as usize] >> (b % 32)) & 1) as u64;
        }
        v as u32
    }

    fn bl(name: &str) -> (u32, u32) {
        field(CLB097TEX, &std::format!("NVB097_TEXHEAD_BL_{name}"))
    }

    fn bl_value(name: &str) -> u32 {
        value(CLB097TEX, &std::format!("NVB097_TEXHEAD_BL_{name}"))
    }

    fn rgba8() -> TicFormat {
        TicFormat { comps: 8, types: [2; 4], sources: [2, 3, 4, 5], srgb: false }
    }

    /// Every field nil sets, for a cube array view of levels 1..3 of a
    /// mipped 64x64 image with 12 layers, read back by name.
    #[test]
    fn a_block_linear_header_reads_back_by_field_name() {
        let l = Layout::tiled(Dim::Two, RGBA8, 64, 64, 1, 12, 7, false);
        let va = 0x12_3456_0000;
        let view = View { ty: ViewType::CubeArray, base_level: 1, levels: 3, base_layer: 6, layers: 6,
                          min_lod: 1.5 };
        let f = TicFormat { comps: 8, types: [2; 4], sources: [4, 3, 2, 5], srgb: true };
        let w = tic(&l, va, &f, &view).unwrap();
        let layer_va = va + 6 * l.array_stride;
        std::assert_eq!(get(&w, bl("COMPONENTS")), bl_value("COMPONENTS_SIZES_A8B8G8R8"));
        for (c, n) in ["R", "G", "B", "A"].iter().enumerate() {
            std::assert_eq!(get(&w, bl(&std::format!("{n}_DATA_TYPE"))), bl_value("R_DATA_TYPE_NUM_UNORM"), "{c}");
        }
        std::assert_eq!(get(&w, bl("X_SOURCE")), bl_value("X_SOURCE_IN_B"));
        std::assert_eq!(get(&w, bl("Y_SOURCE")), bl_value("Y_SOURCE_IN_G"));
        std::assert_eq!(get(&w, bl("Z_SOURCE")), bl_value("Z_SOURCE_IN_R"));
        std::assert_eq!(get(&w, bl("W_SOURCE")), bl_value("W_SOURCE_IN_A"));
        std::assert_eq!(get(&w, bl("ADDRESS_BITS31TO9")), (layer_va as u32) >> 9);
        std::assert_eq!(get(&w, bl("ADDRESS_BITS47TO32")), (layer_va >> 32) as u32);
        std::assert_eq!(get(&w, bl("HEADER_VERSION")), bl_value("HEADER_VERSION_SELECT_BLOCKLINEAR"));
        std::assert_eq!(get(&w, bl("GOBS_PER_BLOCK_WIDTH")), 0);
        std::assert_eq!(get(&w, bl("GOBS_PER_BLOCK_HEIGHT")), l.level[0].tiling.y_log2);
        std::assert_eq!(get(&w, bl("GOBS_PER_BLOCK_DEPTH")), 0);
        std::assert_eq!(get(&w, bl("TILE_WIDTH_IN_GOBS")), 0);
        std::assert_eq!(get(&w, bl("LOD_ANISO_QUALITY2")), 1);
        std::assert_eq!(get(&w, bl("LOD_ANISO_QUALITY")), bl_value("LOD_ANISO_QUALITY_LOD_QUALITY_HIGH"));
        std::assert_eq!(get(&w, bl("LOD_ISO_QUALITY")), bl_value("LOD_ISO_QUALITY_LOD_QUALITY_HIGH"));
        std::assert_eq!(get(&w, bl("ANISO_COARSE_SPREAD_MODIFIER")), 0);
        std::assert_eq!(get(&w, bl("MAX_MIP_LEVEL")), 6);
        std::assert_eq!(get(&w, bl("WIDTH_MINUS_ONE")), 63);
        std::assert_eq!(get(&w, bl("S_R_G_B_CONVERSION")), 1);
        std::assert_eq!(get(&w, bl("TEXTURE_TYPE")), bl_value("TEXTURE_TYPE_CUBEMAP_ARRAY"));
        std::assert_eq!(get(&w, bl("SECTOR_PROMOTION")), bl_value("SECTOR_PROMOTION_NO_PROMOTION"));
        std::assert_eq!(get(&w, bl("BORDER_SIZE")), bl_value("BORDER_SIZE_BORDER_SAMPLER_COLOR"));
        std::assert_eq!(get(&w, bl("HEIGHT_MINUS_ONE")), 63);
        // One cube: depth minus one is zero.
        std::assert_eq!(get(&w, bl("DEPTH_MINUS_ONE")), 0);
        std::assert_eq!(get(&w, bl("NORMALIZED_COORDS")), 1);
        std::assert_eq!(get(&w, bl("ANISO_FINE_SPREAD_FUNC")), bl_value("ANISO_FINE_SPREAD_FUNC_SPREAD_FUNC_TWO"));
        std::assert_eq!(get(&w, bl("ANISO_COARSE_SPREAD_FUNC")), bl_value("ANISO_COARSE_SPREAD_FUNC_SPREAD_FUNC_ONE"));
        std::assert_eq!(get(&w, bl("RES_VIEW_MIN_MIP_LEVEL")), 1);
        std::assert_eq!(get(&w, bl("RES_VIEW_MAX_MIP_LEVEL")), 3);
        std::assert_eq!(get(&w, bl("MULTI_SAMPLE_COUNT")), bl_value("MULTI_SAMPLE_COUNT_MODE_1X1"));
        // 1.5 - 1 = 0.5 in 4.8 fixed point.
        std::assert_eq!(get(&w, bl("MIN_LOD_CLAMP")), 128);
    }

    /// A four-sample image's header: MULTI_SAMPLE_COUNT says MODE_2X2 by
    /// the class header's name, and the width and height are the image's
    /// in pixels, not in samples (nil widens them for a storage view
    /// only). Seen as a 2D array of two layers, the third dimension is
    /// the layers; seen as a cube, or from linear memory, there is no
    /// such header.
    #[test]
    fn a_multisampled_header_names_its_sample_layout() {
        let l = Layout::multisampled(RGBA8, 200, 100, 2, 4).unwrap();
        let view = View { ty: ViewType::TwoArray, base_level: 0, levels: 1, base_layer: 0, layers: 2, min_lod: 0.0 };
        let w = tic(&l, 0x4000_0000, &rgba8(), &view).unwrap();
        std::assert_eq!(get(&w, bl("MULTI_SAMPLE_COUNT")), bl_value("MULTI_SAMPLE_COUNT_MODE_2X2"));
        std::assert_eq!(MULTI_SAMPLE_COUNT_2X2, bl_value("MULTI_SAMPLE_COUNT_MODE_2X2"));
        std::assert_eq!(MULTI_SAMPLE_COUNT_1X1, bl_value("MULTI_SAMPLE_COUNT_MODE_1X1"));
        std::assert_eq!(get(&w, bl("WIDTH_MINUS_ONE")), 199);
        std::assert_eq!(get(&w, bl("HEIGHT_MINUS_ONE")), 99);
        std::assert_eq!(get(&w, bl("DEPTH_MINUS_ONE")), 1);
        std::assert_eq!(get(&w, bl("TEXTURE_TYPE")), bl_value("TEXTURE_TYPE_TWO_D_ARRAY"));
        std::assert_eq!(get(&w, bl("GOBS_PER_BLOCK_HEIGHT")), l.level[0].tiling.y_log2);
        std::assert_eq!((get(&w, bl("RES_VIEW_MIN_MIP_LEVEL")), get(&w, bl("RES_VIEW_MAX_MIP_LEVEL"))), (0, 0));
        std::assert_eq!(get(&w, bl("MIN_LOD_CLAMP")), 0);
        // Its second layer alone starts a layer stride on, and is 2D.
        let second = View { ty: ViewType::Two, base_layer: 1, layers: 1, ..view };
        let w = tic(&l, 0x4000_0000, &rgba8(), &second).unwrap();
        std::assert_eq!(get(&w, bl("ADDRESS_BITS31TO9")) << 9, 0x4000_0000 + l.array_stride as u32);
        std::assert_eq!(get(&w, bl("MULTI_SAMPLE_COUNT")), bl_value("MULTI_SAMPLE_COUNT_MODE_2X2"));
        std::assert_eq!(get(&w, bl("MAX_MIP_LEVEL")), 0);
        // The image of its samples is a plain texture twice the size.
        let w = tic(&l.as_samples(), 0x4000_0000, &rgba8(), &second).unwrap();
        std::assert_eq!(get(&w, bl("MULTI_SAMPLE_COUNT")), bl_value("MULTI_SAMPLE_COUNT_MODE_1X1"));
        std::assert_eq!((get(&w, bl("WIDTH_MINUS_ONE")), get(&w, bl("HEIGHT_MINUS_ONE"))), (399, 199));
        std::assert!(tic(&l, 0x4000_0000, &rgba8(), &View { ty: ViewType::Cube, layers: 6, ..view }).is_none());
        std::assert!(tic(&Layout { samples: 4, ..Layout::linear(RGBA8, 4, 4, 256) }, 0x1000, &rgba8(), &second).is_none());
    }

    /// Pascal's extra height and depth bits, by their names in clc097tex.h.
    #[test]
    fn tall_and_deep_images_use_pascals_extra_bits() {
        let l = Layout::tiled(Dim::Three, RGBA8, 4, 70000, 16384 + 1, 1, 1, false);
        let view = View { ty: ViewType::Three, base_level: 0, levels: 1, base_layer: 0, layers: 1, min_lod: 0.0 };
        let w = tic(&l, 0x10_0000_0000, &rgba8(), &view).unwrap();
        let h16 = field(CLC097TEX, "NVC097_TEXHEAD_BL_HEIGHT_MINUS_ONE_BIT16");
        let d14 = field(CLC097TEX, "NVC097_TEXHEAD_BL_DEPTH_MINUS_ONE_BIT14");
        std::assert_eq!(get(&w, h16), 1);
        std::assert_eq!(get(&w, d14), 1);
        std::assert_eq!(get(&w, bl("HEIGHT_MINUS_ONE")), 69999 & 0xffff);
        std::assert_eq!(get(&w, bl("DEPTH_MINUS_ONE")), 0);
        std::assert_eq!(get(&w, bl("TEXTURE_TYPE")), bl_value("TEXTURE_TYPE_THREE_D"));
        // A 3D view always names the image's last level.
        std::assert_eq!(get(&w, bl("GOBS_PER_BLOCK_DEPTH")), l.level[0].tiling.z_log2);
    }

    /// A one-level, one-layer 2D view says MAX_MIP_LEVEL 0 even of a
    /// mipped image (nil: the unnormalized-coordinates rule).
    #[test]
    fn a_single_level_view_has_no_mips() {
        let l = Layout::tiled(Dim::Two, RGBA8, 16, 16, 1, 1, 5, false);
        let one = View { ty: ViewType::Two, base_level: 0, levels: 1, base_layer: 0, layers: 1, min_lod: 0.0 };
        std::assert_eq!(get(&tic(&l, 0x1000_0000, &rgba8(), &one).unwrap(), bl("MAX_MIP_LEVEL")), 0);
        let two = View { base_level: 2, ..one };
        let w = tic(&l, 0x1000_0000, &rgba8(), &two).unwrap();
        std::assert_eq!(get(&w, bl("MAX_MIP_LEVEL")), 4);
        std::assert_eq!((get(&w, bl("RES_VIEW_MIN_MIP_LEVEL")), get(&w, bl("RES_VIEW_MAX_MIP_LEVEL"))), (2, 2));
        // A base level's LOD clamp of 0 is clamped up to 0, not negative.
        std::assert_eq!(get(&w, bl("MIN_LOD_CLAMP")), 0);
    }

    /// The pitch header, by TEXHEAD_PITCH's names - and word for word
    /// what the driver's linear 2D header has always been.
    #[test]
    fn a_pitch_header_reads_back_and_matches_the_old_one() {
        let l = Layout::linear(RGBA8, 4, 4, 256);
        let view = View { ty: ViewType::Two, base_level: 0, levels: 1, base_layer: 0, layers: 1, min_lod: 0.0 };
        let w = tic(&l, 0x1000, &rgba8(), &view).unwrap();
        let p = |n: &str| field(CLB097TEX, &std::format!("NVB097_TEXHEAD_PITCH_{n}"));
        std::assert_eq!(get(&w, p("ADDRESS_BITS31TO5")), 0x1000 >> 5);
        std::assert_eq!(get(&w, p("PITCH_BITS20TO5")), 256 >> 5);
        std::assert_eq!(get(&w, p("HEADER_VERSION")), value(CLB097TEX, "NVB097_TEXHEAD_PITCH_HEADER_VERSION_SELECT_PITCH"));
        std::assert_eq!(get(&w, p("TEXTURE_TYPE")), value(CLB097TEX, "NVB097_TEXHEAD_PITCH_TEXTURE_TYPE_TWO_D_NO_MIPMAP"));
        std::assert_eq!(w, crate::gpfifo::tex::tic_2d_linear(0x1000, 4, 4, 256));
        // A pitch image has no mips, layers or other shapes.
        std::assert!(tic(&l, 0x1000, &rgba8(), &View { ty: ViewType::Cube, layers: 6, ..view }).is_none());
    }

    /// A view's layer moves the address; the hardware has no base-layer
    /// field. An address off a 512-byte boundary is refused.
    #[test]
    fn a_view_of_later_layers_starts_further_on() {
        let l = Layout::tiled(Dim::Two, RGBA8, 32, 32, 1, 4, 1, false);
        let view = View { ty: ViewType::TwoArray, base_level: 0, levels: 1, base_layer: 2, layers: 2, min_lod: 0.0 };
        let w = tic(&l, 0x2000_0000, &rgba8(), &view).unwrap();
        std::assert_eq!(get(&w, bl("ADDRESS_BITS31TO9")) << 9, 0x2000_0000 + 2 * l.array_stride as u32);
        std::assert_eq!(get(&w, bl("DEPTH_MINUS_ONE")), 1);
        std::assert!(tic(&l, 0x2000_0100, &rgba8(), &view).is_none());
        std::assert!(tic(&l, 0x2000_0000, &rgba8(), &View { base_layer: 3, ..view }).is_none());
    }

    /// TEXSAMPn field of a sampler's words, by name.
    fn samp(w: &[u32; 8], word: usize, name: &str) -> u32 {
        let (hi, lo) = field(CLB097TEX, &std::format!("NVB097_TEXSAMP{word}_{name}"));
        let mut words = [0u32; 8];
        words[0] = w[word];
        get(&words, (hi, lo))
    }

    fn samp_value(word: usize, name: &str) -> u32 {
        value(CLB097TEX, &std::format!("NVB097_TEXSAMP{word}_{name}"))
    }

    /// A shadow sampler with trilinear anisotropic filtering, LOD bias
    /// and clamps, decoded by TEXSAMP's names.
    #[test]
    fn a_sampler_reads_back_by_field_name() {
        use crate::gpfifo::tex::*;
        let w = tsc(&Sampler {
            mag_linear: true, min_linear: true, mip_linear: true,
            address: [ADDRESS_WRAP, ADDRESS_CLAMP_TO_EDGE, ADDRESS_BORDER],
            lod_bias: -1.25, min_lod: 0.5, max_lod: 12.0,
            border: [0, 0, 0, 1.0f32.to_bits()],
            compare: Some(3), anisotropy: Some(8.0), unnormalized: false, seamless: true,
        });
        std::assert_eq!(samp(&w, 0, "ADDRESS_U"), samp_value(0, "ADDRESS_U_WRAP"));
        std::assert_eq!(samp(&w, 0, "ADDRESS_V"), samp_value(0, "ADDRESS_V_CLAMP_TO_EDGE"));
        std::assert_eq!(samp(&w, 0, "ADDRESS_P"), samp_value(0, "ADDRESS_P_BORDER"));
        std::assert_eq!(samp(&w, 0, "DEPTH_COMPARE"), 1);
        std::assert_eq!(samp(&w, 0, "DEPTH_COMPARE_FUNC"), samp_value(0, "DEPTH_COMPARE_FUNC_ZC_LEQUAL"));
        std::assert_eq!(samp(&w, 0, "S_R_G_B_CONVERSION"), 1);
        std::assert_eq!(samp(&w, 0, "MAX_ANISOTROPY"), samp_value(0, "MAX_ANISOTROPY_ANISO_8_TO_1"));
        std::assert_eq!(samp(&w, 1, "MAG_FILTER"), samp_value(1, "MAG_FILTER_MAG_LINEAR"));
        std::assert_eq!(samp(&w, 1, "MIN_FILTER"), samp_value(1, "MIN_FILTER_MIN_ANISO"));
        std::assert_eq!(samp(&w, 1, "MIP_FILTER"), samp_value(1, "MIP_FILTER_MIP_LINEAR"));
        std::assert_eq!(samp(&w, 1, "CUBEMAP_INTERFACE_FILTERING"),
                        samp_value(1, "CUBEMAP_INTERFACE_FILTERING_AUTO_SPAN_SEAM"));
        // -1.25 * 256 = -320, thirteen bits of two's complement.
        std::assert_eq!(samp(&w, 1, "MIP_LOD_BIAS"), (-320i32 as u32) & 0x1fff);
        std::assert_eq!(samp(&w, 1, "FLOAT_COORD_NORMALIZATION"),
                        samp_value(1, "FLOAT_COORD_NORMALIZATION_USE_HEADER_SETTING"));
        std::assert_eq!(samp(&w, 1, "TRILIN_OPT"), 6);
        std::assert_eq!(samp(&w, 2, "MIN_LOD_CLAMP"), 128);
        std::assert_eq!(samp(&w, 2, "MAX_LOD_CLAMP"), 12 * 256);
        std::assert_eq!(samp(&w, 7, "BORDER_COLOR_A"), 1.0f32.to_bits());
        std::assert_eq!(samp(&w, 2, "S_R_G_B_BORDER_COLOR_R"), 0);
        // The 4:1 and 16:1 ratios by name, and unnormalized coordinates.
        let w = tsc(&Sampler { anisotropy: Some(4.0), unnormalized: true, ..Sampler::default() });
        std::assert_eq!(samp(&w, 0, "MAX_ANISOTROPY"), samp_value(0, "MAX_ANISOTROPY_ANISO_4_TO_1"));
        std::assert_eq!(samp(&w, 1, "MIN_FILTER"), samp_value(1, "MIN_FILTER_MIN_POINT"));
        std::assert_eq!(samp(&w, 1, "FLOAT_COORD_NORMALIZATION"),
                        samp_value(1, "FLOAT_COORD_NORMALIZATION_FORCE_UNNORMALIZED_COORDS"));
        let w = tsc(&Sampler { anisotropy: Some(16.0), ..Sampler::default() });
        std::assert_eq!(samp(&w, 0, "MAX_ANISOTROPY"), samp_value(0, "MAX_ANISOTROPY_ANISO_16_TO_1"));
        std::assert_eq!(samp(&w, 0, "DEPTH_COMPARE"), 0);
    }

    #[test]
    fn a_linear_image_is_one_pitched_level() {
        let l = Layout::linear(RGBA8, 100, 10, 256);
        std::assert_eq!((l.level[0].row_stride, l.size), (512, 5120));
        std::assert_eq!(l.level_layer_size(0), 512 * 9 + 400);
    }

    // ---- texel buffers, the null descriptor, single-level views ----

    fn one_d(name: &str) -> (u32, u32) {
        field(CLB097TEX, &std::format!("NVB097_TEXHEAD_1D_{name}"))
    }

    fn one_d_value(name: &str) -> u32 {
        value(CLB097TEX, &std::format!("NVB097_TEXHEAD_1D_{name}"))
    }

    /// A texel buffer's header, every field nil's nvb097 buffer fill
    /// sets, read back by TEXHEAD_1D's names: an R32_UINT view of 70000
    /// elements (wider than 16 bits, so both halves of the width are
    /// used) at an address with bits set in both address words and not
    /// on any boundary but the element's.
    #[test]
    fn a_buffer_header_reads_back_by_field_name() {
        let r32ui = TicFormat { comps: 0x0f, types: [4; 4], sources: [2, 0, 0, 6], srgb: false };
        let va = 0x7f_8765_4324u64;
        let w = buffer_tic(va, &r32ui, 70000).unwrap();
        std::assert_eq!(get(&w, one_d("COMPONENTS")), one_d_value("COMPONENTS_SIZES_R32"));
        for n in ["R", "G", "B", "A"] {
            std::assert_eq!(get(&w, one_d(&std::format!("{n}_DATA_TYPE"))), one_d_value("R_DATA_TYPE_NUM_UINT"));
        }
        std::assert_eq!(get(&w, one_d("X_SOURCE")), one_d_value("X_SOURCE_IN_R"));
        std::assert_eq!(get(&w, one_d("Y_SOURCE")), one_d_value("Y_SOURCE_IN_ZERO"));
        std::assert_eq!(get(&w, one_d("Z_SOURCE")), one_d_value("Z_SOURCE_IN_ZERO"));
        std::assert_eq!(get(&w, one_d("W_SOURCE")), one_d_value("W_SOURCE_IN_ONE_INT"));
        std::assert_eq!(get(&w, one_d("PACK_COMPONENTS")), 0);
        std::assert_eq!(get(&w, one_d("ADDRESS_BITS31TO0")), va as u32);
        std::assert_eq!(get(&w, one_d("ADDRESS_BITS47TO32")), (va >> 32) as u32);
        std::assert_eq!(get(&w, one_d("HEADER_VERSION")), one_d_value("HEADER_VERSION_SELECT_ONE_D_BUFFER"));
        let width = get(&w, one_d("WIDTH_MINUS_ONE_BITS15TO0")) | get(&w, one_d("WIDTH_MINUS_ONE_BITS31TO16")) << 16;
        std::assert_eq!(width, 69999);
        std::assert_eq!(get(&w, one_d("TEXTURE_TYPE")), one_d_value("TEXTURE_TYPE_ONE_D_BUFFER"));
        std::assert_eq!(get(&w, one_d("SECTOR_PROMOTION")), one_d_value("SECTOR_PROMOTION_NO_PROMOTION"));
        std::assert_eq!(get(&w, one_d("S_R_G_B_CONVERSION")), 0);
        // Nothing else: every reserved field zero.
        for r in ["RESERVED_ADDRESS", "RESERVED_HEADER_VERSION", "RESOURCE_VIEW_COHERENCY_HASH", "RESERVED2A",
                  "RESERVED3X", "RESERVED4A", "RESERVED4X", "RESERVED4Y", "RESERVED5X", "RESERVED5A",
                  "RESERVED5Y", "RESERVED6X", "RESERVED7X"] {
            std::assert_eq!(get(&w, one_d(r)), 0, "{r}");
        }
        // The largest width the two halves hold, and what they cannot.
        let w = buffer_tic(0x1000, &r32ui, 1 << 32).unwrap();
        std::assert_eq!(get(&w, one_d("WIDTH_MINUS_ONE_BITS31TO16")), 0xffff);
        std::assert!(buffer_tic(0x1000, &r32ui, 0).is_none());
        std::assert!(buffer_tic(0x1000, &r32ui, (1 << 32) + 1).is_none());
    }

    /// The null descriptor, by TEXHEAD_BL's names, as nil fills it: no
    /// level in view (min 1, max 0), every source ZERO, a 2D array.
    #[test]
    fn the_null_header_has_no_level_in_view() {
        let va = 0x12_0000_0200u64;
        let w = null_tic(va).unwrap();
        std::assert_eq!(get(&w, bl("COMPONENTS")), bl_value("COMPONENTS_SIZES_R8"));
        for n in ["R", "G", "B", "A"] {
            std::assert_eq!(get(&w, bl(&std::format!("{n}_DATA_TYPE"))), bl_value("R_DATA_TYPE_NUM_UNORM"));
        }
        for n in ["X", "Y", "Z", "W"] {
            std::assert_eq!(get(&w, bl(&std::format!("{n}_SOURCE"))), bl_value("X_SOURCE_IN_ZERO"), "{n}");
        }
        std::assert_eq!(get(&w, bl("HEADER_VERSION")), bl_value("HEADER_VERSION_SELECT_BLOCKLINEAR"));
        std::assert_eq!(get(&w, bl("ADDRESS_BITS31TO9")), (va as u32) >> 9);
        std::assert_eq!(get(&w, bl("ADDRESS_BITS47TO32")), (va >> 32) as u32);
        std::assert_eq!(get(&w, bl("TEXTURE_TYPE")), bl_value("TEXTURE_TYPE_TWO_D_ARRAY"));
        std::assert_eq!(get(&w, bl("BORDER_SIZE")), bl_value("BORDER_SIZE_BORDER_SAMPLER_COLOR"));
        std::assert_eq!(get(&w, bl("NORMALIZED_COORDS")), 1);
        std::assert_eq!(get(&w, bl("RES_VIEW_MIN_MIP_LEVEL")), 1);
        std::assert_eq!(get(&w, bl("RES_VIEW_MAX_MIP_LEVEL")), 0);
        std::assert_eq!(get(&w, bl("RESERVED4A")), 4);
        std::assert_eq!(get(&w, bl("RESERVED7Y")), 0x80);
        std::assert_eq!((get(&w, bl("WIDTH_MINUS_ONE")), get(&w, bl("HEIGHT_MINUS_ONE")), get(&w, bl("DEPTH_MINUS_ONE"))),
                        (0, 0, 0));
        std::assert!(null_tic(0x1100).is_none());
    }

    /// Level 1 of an 8x8x8 3D R32 image alone: 4x4x4 at the level's
    /// offset, with the level's own (clamped) tiling, as one level - and
    /// its header names that level's address and depth tiling, level 0
    /// of a 4x4x4 3D texture.
    #[test]
    fn a_single_level_of_a_3d_image() {
        let l = Layout::tiled(Dim::Three, Element::texel(4), 8, 8, 8, 1, 2, false);
        let (one, offset) = l.single_level(1).unwrap();
        std::assert_eq!(offset, l.level[1].offset);
        std::assert_eq!((one.width, one.height, one.depth, one.levels), (4, 4, 4, 1));
        std::assert_eq!(one.level[0].tiling, l.level[1].tiling);
        std::assert_eq!(one.level[0].row_stride, l.level[1].row_stride);
        let view = View { ty: ViewType::Three, base_level: 0, levels: 1, base_layer: 0, layers: 1, min_lod: 0.0 };
        let va = 0x4000_0000 + offset;
        let w = tic(&one, va, &rgba8(), &view).unwrap();
        std::assert_eq!(get(&w, bl("ADDRESS_BITS31TO9")) << 9, va as u32);
        std::assert_eq!(get(&w, bl("GOBS_PER_BLOCK_DEPTH")), l.level[1].tiling.z_log2);
        std::assert_eq!(get(&w, bl("DEPTH_MINUS_ONE")), 3);
        std::assert_eq!(get(&w, bl("MAX_MIP_LEVEL")), 0);
        // An arrayed image's layer stride is not one level's: refused.
        std::assert!(Layout::tiled(Dim::Two, RGBA8, 8, 8, 1, 2, 2, false).single_level(1).is_none());
    }
}
