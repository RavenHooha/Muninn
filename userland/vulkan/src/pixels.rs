//! The frame capture's arithmetic (capture.rs is the rest): where each
//! byte of a block-linear level is, what a texel of each format is as
//! numbers and as a pixel someone can look at, and the BMP a picture is
//! written as. Nothing here touches the card, the kernel or a handle, so
//! all of it runs on the build machine (nvpush's tests/vulkan_pixels.rs),
//! where it can be checked against the driver's own layout code.
//!
//! ## Block-linear, read by a processor
//!
//! nvpush's `image` says where every level and layer of an image starts
//! and how its tiles are shaped: a level is rows of tiles ("blocks"),
//! each tile one GOB wide (64 bytes), `2^y_log2` GOBs tall and `2^z_log2`
//! deep, and a GOB is 64 bytes by 8 rows, 512 bytes. The card and the
//! copy engine never needed to know where a byte sits inside a GOB, so
//! nothing in the driver said it until now. It is the layout NVIDIA's
//! Tegra manuals describe and every emulator of those chips implements:
//! sixteen-byte runs, two rows to a 32-byte sector, sectors two across
//! and four down in each 32-byte-wide half, the two halves one after the
//! other - `gob` below. Inside a tile the GOBs of slice 0 come first, top
//! to bottom (nil's `level_z_offset`: GOB planes of a deeper tile follow
//! whole), and tiles go across the row of tiles, then down.

use alloc::string::String;
use ash::vk;
use nvpush::image::{Layout, GOB_BYTES, GOB_ROWS};

// ---- block-linear --------------------------------------------------------

/// Where byte `x` of row `y` of a GOB is, from the GOB's start: x and y
/// inside one GOB (0..64, 0..8).
pub fn gob(x: u32, y: u32) -> u32 {
    ((x % 64) / 32) * 256 + ((y % 8) / 2) * 64 + ((x % 32) / 16) * 32 + (y % 2) * 16 + (x % 16)
}

/// One block-linear 2D surface - a level of one layer, or slice 0 of a
/// 3D level - as a reader needs it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Tiled {
    /// Bytes across a row of tiles: a whole number of GOBs.
    pub row_stride: u32,
    pub y_log2: u32,
    pub z_log2: u32,
}

impl Tiled {
    /// Level `level` of an image, as the driver laid it out.
    pub fn of_level(layout: &Layout, level: u32) -> Tiled {
        let lv = layout.level[level as usize];
        Tiled { row_stride: lv.row_stride, y_log2: lv.tiling.y_log2, z_log2: lv.tiling.z_log2 }
    }

    /// Rows a row of tiles covers.
    pub fn band_rows(&self) -> u32 {
        GOB_ROWS << self.y_log2
    }

    /// Bytes one tile takes, every slice of it.
    pub fn tile_bytes(&self) -> u64 {
        ((GOB_BYTES * GOB_ROWS) as u64) << (self.y_log2 + self.z_log2)
    }

    /// Bytes from one row of tiles to the next: everything rows
    /// `k * band_rows()` to `(k + 1) * band_rows() - 1` are in.
    pub fn band_bytes(&self) -> u64 {
        (self.row_stride / GOB_BYTES) as u64 * self.tile_bytes()
    }

    /// Where byte `x` of row `y` is, from the start of its row of tiles.
    pub fn in_band(&self, x: u32, y: u32) -> u64 {
        let y = y % self.band_rows();
        (x / GOB_BYTES) as u64 * self.tile_bytes()
            + (y / GOB_ROWS) as u64 * (GOB_BYTES * GOB_ROWS) as u64
            + gob(x % GOB_BYTES, y % GOB_ROWS) as u64
    }

    /// Where byte `x` of row `y` is, from the surface's start: the
    /// addressing in one piece, which the tests check the layout with
    /// (the driver reads a row of tiles at a time, `in_band`).
    #[allow(dead_code)]
    pub fn offset(&self, x: u32, y: u32) -> u64 {
        (y / self.band_rows()) as u64 * self.band_bytes() + self.in_band(x, y)
    }
}

/// Row `y` of a surface, `out.len()` bytes of it from the left, out of
/// the row of tiles it lies in (`band`, `band_bytes()` long, copied out
/// whole: reading card memory in long runs is far faster than byte by
/// byte). A GOB keeps sixteen bytes of a row together, so it goes in
/// sixteen-byte runs.
pub fn detile_row(band: &[u8], t: &Tiled, y: u32, out: &mut [u8]) {
    let mut x = 0usize;
    while x < out.len() {
        let n = (out.len() - x).min(16);
        let at = t.in_band(x as u32, y) as usize;
        out[x..x + n].copy_from_slice(&band[at..at + n]);
        x += n;
    }
}

// ---- formats -------------------------------------------------------------

/// How one channel of a plain format is stored.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Enc {
    Unorm8,
    Snorm8,
    Uint8,
    Sint8,
    Unorm16,
    Snorm16,
    Uint16,
    Sint16,
    Half,
    Uint32,
    Sint32,
    Float,
}

impl Enc {
    fn bytes(self) -> u32 {
        match self {
            Enc::Unorm8 | Enc::Snorm8 | Enc::Uint8 | Enc::Sint8 => 1,
            Enc::Unorm16 | Enc::Snorm16 | Enc::Uint16 | Enc::Sint16 | Enc::Half => 2,
            Enc::Uint32 | Enc::Sint32 | Enc::Float => 4,
        }
    }

    /// Integers, counted as integers (an 8-bit UNORM is too: its bytes
    /// are the picture as they are).
    fn integer(self) -> bool {
        matches!(self, Enc::Unorm8 | Enc::Uint8 | Enc::Sint8 | Enc::Uint16 | Enc::Sint16 | Enc::Uint32 | Enc::Sint32)
    }
}

/// What a format's texel is made of.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Shape {
    /// `n` channels of one encoding in memory order, R first - B first
    /// with `bgr`.
    Plain { enc: Enc, n: u32, bgr: bool },
    /// R at bit 0, ten bits each, A the top two.
    A2B10G10R10 { int: bool },
    /// R11 G11 B10, unsigned floats, R at bit 0.
    B10G11R11,
    /// Nine-bit mantissas over a shared five-bit exponent, R at bit 0.
    E5B9G9R9,
    /// B at bit 0 (Vulkan's names put the high bits first).
    R5G6B5,
    A1R5G5B5,
    A4R4G4B4,
    /// One UNORM byte, the alpha.
    A8,
    D16,
    /// Depth in the low 24 bits, stencil the top byte (the card's S8Z24).
    D24S8,
    D32,
    /// A float's depth, then the stencil in the low byte of the next
    /// word (Z32_FLOAT_S8X24).
    D32S8,
}

/// How to read a format's texels.
#[derive(Clone, Copy)]
pub struct Decoder {
    /// Bytes a texel takes.
    pub bytes: u32,
    shape: Shape,
}

/// A channel's value: a float (normalized formats included) or an
/// integer.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Val {
    F(f32),
    I(i64),
}

/// The decoder for a format, or None for one the capture does not read
/// (block-compressed, twelve-byte RGB).
pub fn decoder(format: vk::Format) -> Option<Decoder> {
    use vk::Format as F;
    let plain = |enc: Enc, n: u32| Shape::Plain { enc, n, bgr: false };
    let shape = match format {
        F::R8G8B8A8_UNORM | F::R8G8B8A8_SRGB => plain(Enc::Unorm8, 4),
        F::B8G8R8A8_UNORM | F::B8G8R8A8_SRGB => Shape::Plain { enc: Enc::Unorm8, n: 4, bgr: true },
        F::R8G8B8A8_SNORM => plain(Enc::Snorm8, 4),
        F::R8G8B8A8_UINT => plain(Enc::Uint8, 4),
        F::R8G8B8A8_SINT => plain(Enc::Sint8, 4),
        F::R8G8_UNORM => plain(Enc::Unorm8, 2),
        F::R8G8_SNORM => plain(Enc::Snorm8, 2),
        F::R8G8_UINT => plain(Enc::Uint8, 2),
        F::R8G8_SINT => plain(Enc::Sint8, 2),
        F::R8_UNORM => plain(Enc::Unorm8, 1),
        F::R8_SNORM => plain(Enc::Snorm8, 1),
        F::R8_UINT => plain(Enc::Uint8, 1),
        F::R8_SINT => plain(Enc::Sint8, 1),
        F::A8_UNORM_KHR => Shape::A8,
        F::R16G16B16A16_SFLOAT => plain(Enc::Half, 4),
        F::R16G16B16A16_UNORM => plain(Enc::Unorm16, 4),
        F::R16G16B16A16_SNORM => plain(Enc::Snorm16, 4),
        F::R16G16B16A16_UINT => plain(Enc::Uint16, 4),
        F::R16G16B16A16_SINT => plain(Enc::Sint16, 4),
        F::R16G16_SFLOAT => plain(Enc::Half, 2),
        F::R16G16_UNORM => plain(Enc::Unorm16, 2),
        F::R16G16_SNORM => plain(Enc::Snorm16, 2),
        F::R16G16_UINT => plain(Enc::Uint16, 2),
        F::R16G16_SINT => plain(Enc::Sint16, 2),
        F::R16_SFLOAT => plain(Enc::Half, 1),
        F::R16_UNORM => plain(Enc::Unorm16, 1),
        F::R16_SNORM => plain(Enc::Snorm16, 1),
        F::R16_UINT => plain(Enc::Uint16, 1),
        F::R16_SINT => plain(Enc::Sint16, 1),
        F::R32G32B32A32_SFLOAT => plain(Enc::Float, 4),
        F::R32G32B32A32_UINT => plain(Enc::Uint32, 4),
        F::R32G32B32A32_SINT => plain(Enc::Sint32, 4),
        F::R32G32_SFLOAT => plain(Enc::Float, 2),
        F::R32G32_UINT => plain(Enc::Uint32, 2),
        F::R32G32_SINT => plain(Enc::Sint32, 2),
        F::R32_SFLOAT => plain(Enc::Float, 1),
        F::R32_UINT => plain(Enc::Uint32, 1),
        F::R32_SINT => plain(Enc::Sint32, 1),
        F::A2B10G10R10_UNORM_PACK32 => Shape::A2B10G10R10 { int: false },
        F::A2B10G10R10_UINT_PACK32 => Shape::A2B10G10R10 { int: true },
        F::B10G11R11_UFLOAT_PACK32 => Shape::B10G11R11,
        F::E5B9G9R9_UFLOAT_PACK32 => Shape::E5B9G9R9,
        F::R5G6B5_UNORM_PACK16 => Shape::R5G6B5,
        F::A1R5G5B5_UNORM_PACK16 => Shape::A1R5G5B5,
        F::A4R4G4B4_UNORM_PACK16 => Shape::A4R4G4B4,
        F::D16_UNORM => Shape::D16,
        F::D24_UNORM_S8_UINT => Shape::D24S8,
        F::D32_SFLOAT => Shape::D32,
        F::D32_SFLOAT_S8_UINT => Shape::D32S8,
        _ => return None,
    };
    let bytes = match shape {
        Shape::Plain { enc, n, .. } => enc.bytes() * n,
        Shape::R5G6B5 | Shape::A1R5G5B5 | Shape::A4R4G4B4 | Shape::D16 => 2,
        Shape::A8 => 1,
        Shape::D32S8 => 8,
        _ => 4,
    };
    Some(Decoder { bytes, shape })
}

/// IEEE half to float, every case: zero, subnormals, infinities, NaNs.
pub fn half(h: u16) -> f32 {
    let sign = ((h >> 15) as u32) << 31;
    let e = ((h >> 10) & 0x1f) as u32;
    let m = (h & 0x3ff) as u32;
    match e {
        0 => {
            // m * 2^-24, exactly representable.
            let v = m as f32 * f32::from_bits(0x3380_0000);
            if sign != 0 { -v } else { v }
        }
        31 => f32::from_bits(sign | 0x7f80_0000 | (m << 13)),
        _ => f32::from_bits(sign | ((e + 112) << 23) | (m << 13)),
    }
}

/// An unsigned float of a five-bit exponent (bias 15) and an `mbits`
/// mantissa: B10G11R11's eleven-bit (six) and ten-bit (five) channels.
pub fn ufloat(v: u32, mbits: u32) -> f32 {
    let m = v & ((1 << mbits) - 1);
    let e = (v >> mbits) & 0x1f;
    match e {
        // m / 2^mbits * 2^-14.
        0 => m as f32 * f32::from_bits((127 - 14 - mbits) << 23),
        31 => f32::from_bits(0x7f80_0000 | (m << (23 - mbits))),
        _ => f32::from_bits(((e + 112) << 23) | (m << (23 - mbits))),
    }
}

/// B10G11R11_UFLOAT_PACK32's three channels, R first.
pub fn b10g11r11(w: u32) -> [f32; 3] {
    [ufloat(w & 0x7ff, 6), ufloat((w >> 11) & 0x7ff, 6), ufloat(w >> 22, 5)]
}

/// E5B9G9R9's three channels: each mantissa times 2^(E - 15 - 9).
pub fn e5b9g9r9(w: u32) -> [f32; 3] {
    let e = (w >> 27) as i32 - 24;
    let scale = if e >= -126 { f32::from_bits(((e + 127) as u32) << 23) } else { 0.0 };
    [(w & 0x1ff) as f32 * scale, ((w >> 9) & 0x1ff) as f32 * scale, ((w >> 18) & 0x1ff) as f32 * scale]
}

fn le16(t: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([t[at], t[at + 1]])
}

fn le32(t: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([t[at], t[at + 1], t[at + 2], t[at + 3]])
}

impl Decoder {
    /// Channels a texel has, and what they are called.
    pub fn channels(&self) -> &'static [&'static str] {
        match self.shape {
            Shape::Plain { n: 1, .. } => &["R"],
            Shape::Plain { n: 2, .. } => &["R", "G"],
            Shape::Plain { n: 3, .. } | Shape::B10G11R11 | Shape::E5B9G9R9 | Shape::R5G6B5 => &["R", "G", "B"],
            Shape::A8 => &["A"],
            Shape::D16 | Shape::D32 => &["depth"],
            Shape::D24S8 | Shape::D32S8 => &["depth", "stencil"],
            _ => &["R", "G", "B", "A"],
        }
    }

    /// Whether channel `c` is counted as an integer.
    pub fn integer(&self, c: usize) -> bool {
        match self.shape {
            Shape::Plain { enc, .. } => enc.integer(),
            Shape::A2B10G10R10 { int } => int,
            Shape::D24S8 | Shape::D32S8 => c == 1,
            _ => false,
        }
    }

    pub fn is_depth(&self) -> bool {
        matches!(self.shape, Shape::D16 | Shape::D24S8 | Shape::D32 | Shape::D32S8)
    }

    /// A texel's channels, in the order `channels` names them.
    pub fn decode(&self, t: &[u8]) -> [Val; 4] {
        let mut v = [Val::I(0); 4];
        let unorm = |x: u32, bits: u32| Val::F(x as f32 / ((1u32 << bits) - 1) as f32);
        match self.shape {
            Shape::Plain { enc, n, bgr } => {
                let b = enc.bytes() as usize;
                for c in 0..n as usize {
                    let at = c * b;
                    v[c] = match enc {
                        Enc::Unorm8 | Enc::Uint8 => Val::I(t[at] as i64),
                        Enc::Sint8 => Val::I(t[at] as i8 as i64),
                        Enc::Snorm8 => Val::F((t[at] as i8 as f32 / 127.0).max(-1.0)),
                        Enc::Unorm16 => unorm(le16(t, at) as u32, 16),
                        Enc::Snorm16 => Val::F((le16(t, at) as i16 as f32 / 32767.0).max(-1.0)),
                        Enc::Uint16 => Val::I(le16(t, at) as i64),
                        Enc::Sint16 => Val::I(le16(t, at) as i16 as i64),
                        Enc::Half => Val::F(half(le16(t, at))),
                        Enc::Uint32 => Val::I(le32(t, at) as i64),
                        Enc::Sint32 => Val::I(le32(t, at) as i32 as i64),
                        Enc::Float => Val::F(f32::from_bits(le32(t, at))),
                    };
                }
                if bgr {
                    v.swap(0, 2);
                }
            }
            Shape::A2B10G10R10 { int } => {
                let w = le32(t, 0);
                let parts = [w & 0x3ff, (w >> 10) & 0x3ff, (w >> 20) & 0x3ff, w >> 30];
                for c in 0..4 {
                    v[c] = if int { Val::I(parts[c] as i64) } else { unorm(parts[c], if c == 3 { 2 } else { 10 }) };
                }
            }
            Shape::B10G11R11 => {
                let f = b10g11r11(le32(t, 0));
                v[..3].copy_from_slice(&[Val::F(f[0]), Val::F(f[1]), Val::F(f[2])]);
            }
            Shape::E5B9G9R9 => {
                let f = e5b9g9r9(le32(t, 0));
                v[..3].copy_from_slice(&[Val::F(f[0]), Val::F(f[1]), Val::F(f[2])]);
            }
            Shape::R5G6B5 => {
                let w = le16(t, 0) as u32;
                v[..3].copy_from_slice(&[unorm(w >> 11, 5), unorm((w >> 5) & 0x3f, 6), unorm(w & 0x1f, 5)]);
            }
            Shape::A1R5G5B5 => {
                let w = le16(t, 0) as u32;
                v = [unorm((w >> 10) & 0x1f, 5), unorm((w >> 5) & 0x1f, 5), unorm(w & 0x1f, 5), unorm(w >> 15, 1)];
            }
            Shape::A4R4G4B4 => {
                let w = le16(t, 0) as u32;
                v = [unorm((w >> 8) & 0xf, 4), unorm((w >> 4) & 0xf, 4), unorm(w & 0xf, 4), unorm(w >> 12, 4)];
            }
            Shape::A8 => v[0] = unorm(t[0] as u32, 8),
            Shape::D16 => v[0] = unorm(le16(t, 0) as u32, 16),
            Shape::D24S8 => {
                let w = le32(t, 0);
                v[0] = unorm(w & 0xff_ffff, 24);
                v[1] = Val::I((w >> 24) as i64);
            }
            Shape::D32 => v[0] = Val::F(f32::from_bits(le32(t, 0))),
            Shape::D32S8 => {
                v[0] = Val::F(f32::from_bits(le32(t, 0)));
                v[1] = Val::I(t[4] as i64);
            }
        }
        v
    }

    /// A texel as a pixel someone can look at, in BMP's order (blue,
    /// green, red, alpha): 8-bit UNORM and sRGB bytes as they are, every
    /// other number clamped to 0..1 and scaled to 255, integers their
    /// low eight bits. One channel is grey (depth's included), two are
    /// red and green. Alpha is 255 - a target's alpha is often zero, and
    /// is in the numbers. A NaN in a shown channel is magenta, so where
    /// NaNs are is seen at a glance.
    pub fn preview(&self, v: &[Val; 4]) -> [u8; 4] {
        let shown = match self.channels().len() {
            _ if self.is_depth() => [0, 0, 0],
            1 => [0, 0, 0],
            2 => [0, 1, 4],
            _ => [0, 1, 2],
        };
        let mut rgb = [0u8; 3];
        for (k, &c) in shown.iter().enumerate() {
            if c == 4 {
                continue;
            }
            rgb[k] = match v[c] {
                Val::I(i) => i as u8,
                Val::F(f) if f.is_nan() => return [255, 0, 255, 255],
                Val::F(f) => (f.clamp(0.0, 1.0) * 255.0 + 0.5) as u8,
            };
        }
        [rgb[2], rgb[1], rgb[0], 255]
    }
}

// ---- the numbers ---------------------------------------------------------

/// One channel's numbers over a picture.
#[derive(Clone, Copy, Debug)]
pub struct Channel {
    pub fmin: f32,
    pub fmax: f32,
    pub imin: i64,
    pub imax: i64,
    pub nan: u64,
    pub inf: u64,
    pub zero: u64,
}

/// Every channel's numbers, and how many texels they are over: the
/// evidence a black picture needs - zeros, NaNs, or values too small to
/// show.
#[derive(Clone, Copy, Debug)]
pub struct Stats {
    pub texels: u64,
    pub ch: [Channel; 4],
}

impl Default for Stats {
    fn default() -> Stats {
        let c = Channel { fmin: f32::INFINITY, fmax: f32::NEG_INFINITY, imin: i64::MAX, imax: i64::MIN,
                          nan: 0, inf: 0, zero: 0 };
        Stats { texels: 0, ch: [c; 4] }
    }
}

impl Stats {
    pub fn add(&mut self, v: &[Val; 4], channels: usize) {
        self.texels += 1;
        for (c, val) in v.iter().take(channels).enumerate() {
            let s = &mut self.ch[c];
            match *val {
                Val::I(i) => {
                    s.imin = s.imin.min(i);
                    s.imax = s.imax.max(i);
                    s.zero += (i == 0) as u64;
                }
                Val::F(f) if f.is_nan() => s.nan += 1,
                Val::F(f) => {
                    if f.is_infinite() {
                        s.inf += 1;
                    }
                    s.zero += (f == 0.0) as u64;
                    s.fmin = s.fmin.min(f);
                    s.fmax = s.fmax.max(f);
                }
            }
        }
    }

    /// One line's worth: each channel's range, and its NaNs, infinities
    /// and zeros out of the texels.
    pub fn summary(&self, d: &Decoder) -> String {
        let mut out = alloc::format!("{} texels", self.texels);
        for (c, name) in d.channels().iter().enumerate() {
            let s = &self.ch[c];
            if d.integer(c) {
                if s.imin > s.imax {
                    out.push_str(&alloc::format!("; {name} none"));
                } else {
                    out.push_str(&alloc::format!("; {name} {}..{} zero {}", s.imin, s.imax, s.zero));
                }
            } else if s.fmin > s.fmax {
                out.push_str(&alloc::format!("; {name} all NaN ({})", s.nan));
            } else {
                out.push_str(&alloc::format!("; {name} {}..{} nan {} inf {} zero {}", sci(s.fmin), sci(s.fmax),
                                             s.nan, s.inf, s.zero));
            }
        }
        out
    }
}

/// A float as four significant digits and an exponent ("1.500e-3"),
/// written by hand: the DLL formats no floats (core's float formatting
/// wants more stack than it may take without __chkstk).
pub fn sci(v: f32) -> String {
    if v.is_nan() {
        return String::from("nan");
    }
    if v.is_infinite() {
        return String::from(if v < 0.0 { "-inf" } else { "inf" });
    }
    if v == 0.0 {
        return String::from(if v.is_sign_negative() { "-0" } else { "0" });
    }
    let neg = v < 0.0;
    let mut a = if neg { -(v as f64) } else { v as f64 };
    let mut e = 0i32;
    while a >= 10.0 {
        a /= 10.0;
        e += 1;
    }
    while a < 1.0 {
        a *= 10.0;
        e -= 1;
    }
    let mut m = (a * 1000.0 + 0.5) as u32;
    if m >= 10000 {
        m /= 10;
        e += 1;
    }
    alloc::format!("{}{}.{:03}e{}", if neg { "-" } else { "" }, m / 1000, m % 1000, e)
}

// ---- names and files ----------------------------------------------------

/// A format's Vulkan name without the prefix, for the formats the driver
/// makes images of (format.rs); None for any other.
pub fn format_name(f: vk::Format) -> Option<&'static str> {
    use vk::Format as F;
    Some(match f {
        F::R8G8B8A8_UNORM => "R8G8B8A8_UNORM",
        F::R8G8B8A8_SNORM => "R8G8B8A8_SNORM",
        F::R8G8B8A8_UINT => "R8G8B8A8_UINT",
        F::R8G8B8A8_SINT => "R8G8B8A8_SINT",
        F::R8G8B8A8_SRGB => "R8G8B8A8_SRGB",
        F::B8G8R8A8_UNORM => "B8G8R8A8_UNORM",
        F::B8G8R8A8_SRGB => "B8G8R8A8_SRGB",
        F::A2B10G10R10_UNORM_PACK32 => "A2B10G10R10_UNORM",
        F::A2B10G10R10_UINT_PACK32 => "A2B10G10R10_UINT",
        F::B10G11R11_UFLOAT_PACK32 => "B10G11R11_UFLOAT",
        F::E5B9G9R9_UFLOAT_PACK32 => "E5B9G9R9_UFLOAT",
        F::R16G16B16A16_SFLOAT => "R16G16B16A16_SFLOAT",
        F::R16G16B16A16_UNORM => "R16G16B16A16_UNORM",
        F::R16G16B16A16_SNORM => "R16G16B16A16_SNORM",
        F::R16G16B16A16_UINT => "R16G16B16A16_UINT",
        F::R16G16B16A16_SINT => "R16G16B16A16_SINT",
        F::R16G16_SFLOAT => "R16G16_SFLOAT",
        F::R16G16_UNORM => "R16G16_UNORM",
        F::R16G16_SNORM => "R16G16_SNORM",
        F::R16G16_UINT => "R16G16_UINT",
        F::R16G16_SINT => "R16G16_SINT",
        F::R16_SFLOAT => "R16_SFLOAT",
        F::R16_UNORM => "R16_UNORM",
        F::R16_SNORM => "R16_SNORM",
        F::R16_UINT => "R16_UINT",
        F::R16_SINT => "R16_SINT",
        F::R32G32B32A32_SFLOAT => "R32G32B32A32_SFLOAT",
        F::R32G32B32A32_UINT => "R32G32B32A32_UINT",
        F::R32G32B32A32_SINT => "R32G32B32A32_SINT",
        F::R32G32B32_SFLOAT => "R32G32B32_SFLOAT",
        F::R32G32B32_UINT => "R32G32B32_UINT",
        F::R32G32B32_SINT => "R32G32B32_SINT",
        F::R32G32_SFLOAT => "R32G32_SFLOAT",
        F::R32G32_UINT => "R32G32_UINT",
        F::R32G32_SINT => "R32G32_SINT",
        F::R32_SFLOAT => "R32_SFLOAT",
        F::R32_UINT => "R32_UINT",
        F::R32_SINT => "R32_SINT",
        F::R8G8_UNORM => "R8G8_UNORM",
        F::R8G8_SNORM => "R8G8_SNORM",
        F::R8G8_UINT => "R8G8_UINT",
        F::R8G8_SINT => "R8G8_SINT",
        F::R8_UNORM => "R8_UNORM",
        F::R8_SNORM => "R8_SNORM",
        F::R8_UINT => "R8_UINT",
        F::R8_SINT => "R8_SINT",
        F::A8_UNORM_KHR => "A8_UNORM",
        F::R5G6B5_UNORM_PACK16 => "R5G6B5_UNORM",
        F::A1R5G5B5_UNORM_PACK16 => "A1R5G5B5_UNORM",
        F::A4R4G4B4_UNORM_PACK16 => "A4R4G4B4_UNORM",
        F::BC1_RGB_UNORM_BLOCK => "BC1_RGB_UNORM",
        F::BC1_RGB_SRGB_BLOCK => "BC1_RGB_SRGB",
        F::BC1_RGBA_UNORM_BLOCK => "BC1_RGBA_UNORM",
        F::BC1_RGBA_SRGB_BLOCK => "BC1_RGBA_SRGB",
        F::BC2_UNORM_BLOCK => "BC2_UNORM",
        F::BC2_SRGB_BLOCK => "BC2_SRGB",
        F::BC3_UNORM_BLOCK => "BC3_UNORM",
        F::BC3_SRGB_BLOCK => "BC3_SRGB",
        F::BC4_UNORM_BLOCK => "BC4_UNORM",
        F::BC4_SNORM_BLOCK => "BC4_SNORM",
        F::BC5_UNORM_BLOCK => "BC5_UNORM",
        F::BC5_SNORM_BLOCK => "BC5_SNORM",
        F::BC6H_UFLOAT_BLOCK => "BC6H_UFLOAT",
        F::BC6H_SFLOAT_BLOCK => "BC6H_SFLOAT",
        F::BC7_UNORM_BLOCK => "BC7_UNORM",
        F::BC7_SRGB_BLOCK => "BC7_SRGB",
        F::D16_UNORM => "D16_UNORM",
        F::D24_UNORM_S8_UINT => "D24_UNORM_S8_UINT",
        F::D32_SFLOAT => "D32_SFLOAT",
        F::D32_SFLOAT_S8_UINT => "D32_SFLOAT_S8_UINT",
        _ => return None,
    })
}

/// A format's name, or its number for one `format_name` has not got.
pub fn name_of(f: vk::Format) -> String {
    match format_name(f) {
        Some(n) => String::from(n),
        None => alloc::format!("FORMAT{}", f.as_raw()),
    }
}

/// The 54 bytes in front of a 32-bit top-down BMP of `width` x `height`:
/// the same header as the kernel's pictures of the screen (shots.rs
/// `header`), so tools/collect.py's `bmp_to_png` reads both.
pub fn bmp_header(width: u32, height: u32) -> [u8; 54] {
    let data = width * height * 4;
    let mut h = [0u8; 54];
    let mut put = |at: usize, bytes: &[u8]| h[at..at + bytes.len()].copy_from_slice(bytes);
    put(0, b"BM");
    put(2, &(54 + data).to_le_bytes());
    put(10, &54u32.to_le_bytes());
    put(14, &40u32.to_le_bytes());
    put(18, &(width as i32).to_le_bytes());
    put(22, &(-(height as i32)).to_le_bytes());
    put(26, &1u16.to_le_bytes());
    put(28, &32u16.to_le_bytes());
    // BI_RGB (30) and the reserved words stay zero.
    put(34, &data.to_le_bytes());
    put(38, &2835u32.to_le_bytes());
    put(42, &2835u32.to_le_bytes());
    h
}
