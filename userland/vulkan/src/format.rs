//! Formats: the one table of what each format can be used for here.
//!
//! Every answer the driver gives about a format - the properties a
//! program asks for, whether an image of it can be made, what the
//! sampler and the colour target and the vertex fetch call it - comes
//! from `info`, so what is advertised and what is done cannot drift
//! apart. A format not in the table is refused everywhere, by name.
//!
//! The rows are nil's (Mesa's nil_formats.csv, MIT) for the Vulkan
//! formats DXVK's D3D11 path uses (dxgi_format.cpp): the texture header's
//! component sizes, data types and sources, and the colour or zeta
//! target format, with the class headers' numbers. A Vulkan format is
//! named lowest bits first for a packed format (A2B10G10R10 has R at bit
//! 0) and in memory order otherwise, which is how nil's pipe formats are
//! named; the row says which pipe format it is.

use ash::vk;
use nvpush::depth::{self, ZetaFormat};
use nvpush::gpfifo::draw;
use nvpush::image::{Element, TicFormat};

/// What the driver knows about a format.
#[derive(Clone, Copy)]
pub struct Info {
    /// Bytes an element and the texels it covers (4x4 for BC).
    pub el: Element,
    /// How the sampler reads it, with the format's own swizzle: None
    /// for a format the sampler cannot read.
    pub tic: Option<TicFormat>,
    /// SET_COLOR_TARGET_FORMAT's value - the format can be drawn into.
    pub target: Option<u32>,
    /// What a depth format is to the zeta target: an image of it is
    /// block-linear, its pages carry the format's kind, and it can be a
    /// depth (and stencil) attachment - optimal tiling only, as on every
    /// NVIDIA driver (see nvpush's `depth`).
    pub zeta: Option<ZetaFormat>,
    /// The stencil aspect alone, as the sampler reads it (NVK views a
    /// stencil aspect as util_format_stencil_only of the image's format).
    pub stencil_tic: Option<TicFormat>,
    /// Integer data: a clear value is integers, a swizzle's ONE is the
    /// integer one, and nothing filters it.
    pub integer: bool,
}

impl Info {
    /// Whether an image of it may be block-linear: the element a power
    /// of two (nvk_get_image_plane_format_features: "You can't tile a
    /// non-power-of-two").
    pub fn tileable(&self) -> bool {
        self.el.bytes.is_power_of_two()
    }

    pub fn compressed(&self) -> bool {
        self.el.compressed()
    }
}

/// COMPONENTS values (clb097tex.h, TEXHEAD_BL_COMPONENTS_SIZES_*).
mod comps {
    pub const R32_G32_B32_A32: u32 = 0x01;
    pub const R32_G32_B32: u32 = 0x02;
    pub const R16_G16_B16_A16: u32 = 0x03;
    pub const R32_G32: u32 = 0x04;
    pub const R32_B24G8: u32 = 0x05;
    pub const A8B8G8R8: u32 = 0x08;
    pub const A2B10G10R10: u32 = 0x09;
    pub const R16_G16: u32 = 0x0c;
    pub const G8R24: u32 = 0x0d;
    pub const R32: u32 = 0x0f;
    pub const BC6H_SF16: u32 = 0x10;
    pub const BC6H_UF16: u32 = 0x11;
    pub const A4B4G4R4: u32 = 0x12;
    pub const A1B5G5R5: u32 = 0x14;
    pub const B5G6R5: u32 = 0x15;
    pub const BC7U: u32 = 0x17;
    pub const G8R8: u32 = 0x18;
    pub const R16: u32 = 0x1b;
    pub const R8: u32 = 0x1d;
    pub const E5B9G9R9_SHAREDEXP: u32 = 0x20;
    pub const BF10GF11RF11: u32 = 0x21;
    pub const DXT1: u32 = 0x24;
    pub const DXT23: u32 = 0x25;
    pub const DXT45: u32 = 0x26;
    pub const DXN1: u32 = 0x27;
    pub const DXN2: u32 = 0x28;
    pub const S8Z24: u32 = 0x2b;
    pub const ZF32: u32 = 0x2f;
    pub const ZF32_X24S8: u32 = 0x30;
    pub const Z16: u32 = 0x3a;
}

/// SET_COLOR_TARGET_FORMAT values (clc797.h).
mod ct {
    pub const RF32_GF32_BF32_AF32: u32 = 0xc0;
    pub const RS32_GS32_BS32_AS32: u32 = 0xc1;
    pub const RU32_GU32_BU32_AU32: u32 = 0xc2;
    pub const R16_G16_B16_A16: u32 = 0xc6;
    pub const RN16_GN16_BN16_AN16: u32 = 0xc7;
    pub const RS16_GS16_BS16_AS16: u32 = 0xc8;
    pub const RU16_GU16_BU16_AU16: u32 = 0xc9;
    pub const RF16_GF16_BF16_AF16: u32 = 0xca;
    pub const RF32_GF32: u32 = 0xcb;
    pub const RS32_GS32: u32 = 0xcc;
    pub const RU32_GU32: u32 = 0xcd;
    pub const A8R8G8B8: u32 = 0xcf;
    pub const A8RL8GL8BL8: u32 = 0xd0;
    pub const A2B10G10R10: u32 = 0xd1;
    pub const AU2BU10GU10RU10: u32 = 0xd2;
    pub const A8B8G8R8: u32 = 0xd5;
    pub const A8BL8GL8RL8: u32 = 0xd6;
    pub const AN8BN8GN8RN8: u32 = 0xd7;
    pub const AS8BS8GS8RS8: u32 = 0xd8;
    pub const AU8BU8GU8RU8: u32 = 0xd9;
    pub const R16_G16: u32 = 0xda;
    pub const RN16_GN16: u32 = 0xdb;
    pub const RS16_GS16: u32 = 0xdc;
    pub const RU16_GU16: u32 = 0xdd;
    pub const RF16_GF16: u32 = 0xde;
    pub const BF10GF11RF11: u32 = 0xe0;
    pub const RS32: u32 = 0xe3;
    pub const RU32: u32 = 0xe4;
    pub const RF32: u32 = 0xe5;
    pub const R5G6B5: u32 = 0xe8;
    pub const A1R5G5B5: u32 = 0xe9;
    pub const G8R8: u32 = 0xea;
    pub const GN8RN8: u32 = 0xeb;
    pub const GS8RS8: u32 = 0xec;
    pub const GU8RU8: u32 = 0xed;
    pub const R16: u32 = 0xee;
    pub const RN16: u32 = 0xef;
    pub const RS16: u32 = 0xf0;
    pub const RU16: u32 = 0xf1;
    pub const RF16: u32 = 0xf2;
    pub const R8: u32 = 0xf3;
    pub const RN8: u32 = 0xf4;
    pub const RS8: u32 = 0xf5;
    pub const RU8: u32 = 0xf6;
    pub const A8: u32 = 0xf7;
}

/// Data type letters as nil's table writes them: S SNORM 1, N UNORM 2,
/// I SINT 3, U UINT 4, F FLOAT 7 (TEXHEAD_BL_*_DATA_TYPE_NUM_*). A row
/// with fewer letters than components gives the rest the first's.
fn data_type(c: u8) -> u32 {
    match c {
        b'S' => 1,
        b'N' => 2,
        b'I' => 3,
        b'U' => 4,
        _ => 7,
    }
}

/// A texture header format from nil's columns: component sizes, data
/// types and sources ("RGBA", "BGR1", "R001": IN_R 2 .. IN_A 5, IN_ZERO
/// 0, and the integer or float one by the data type of the first real
/// component - nil_format_table_gen.py's rule).
fn tic(sizes: u32, types: &[u8], src: &[u8; 4], srgb: bool) -> TicFormat {
    let t = |i: usize| data_type(*types.get(i).unwrap_or(&types[0]));
    let integer = src.iter().find_map(|s| b"RGBA".iter().position(|c| c == s))
        .is_some_and(|i| matches!(types.get(i).unwrap_or(&types[0]), b'I' | b'U'));
    let source = |s: u8| match s {
        b'R' => 2,
        b'G' => 3,
        b'B' => 4,
        b'A' => 5,
        b'0' => 0,
        _ if integer => 6,
        _ => 7,
    };
    TicFormat {
        comps: sizes,
        types: [t(0), t(1), t(2), t(3)],
        sources: [source(src[0]), source(src[1]), source(src[2]), source(src[3])],
        srgb,
    }
}

/// A colour format's row.
fn color(bytes: u32, sizes: u32, types: &[u8], src: &[u8; 4], target: Option<u32>) -> Info {
    Info {
        el: Element::texel(bytes), tic: Some(tic(sizes, types, src, false)), target, zeta: None,
        stencil_tic: None, integer: matches!(types[0], b'I' | b'U'),
    }
}

/// An sRGB one: the header converts, the target is the L variant.
fn srgb(bytes: u32, sizes: u32, src: &[u8; 4], target: Option<u32>) -> Info {
    Info { tic: Some(tic(sizes, b"NNNN", src, true)), ..color(bytes, sizes, b"NNNN", src, target) }
}

/// A block-compressed one: 4x4 texels an element.
fn bc(bytes: u32, sizes: u32, types: &[u8], src: &[u8; 4], is_srgb: bool) -> Info {
    Info {
        el: Element::block(bytes, 4, 4), tic: Some(tic(sizes, types, src, is_srgb)), target: None, zeta: None,
        stencil_tic: None, integer: false,
    }
}

/// A depth one: the zeta format, the depth aspect's header, and the
/// stencil aspect's if it has one.
fn zeta(z: ZetaFormat, sizes: u32, types: &[u8], stencil: Option<TicFormat>) -> Info {
    Info {
        el: Element::texel(z.texel), tic: Some(tic(sizes, types, b"R001", false)), target: None, zeta: Some(z),
        stencil_tic: stencil, integer: false,
    }
}

pub fn info(format: vk::Format) -> Option<Info> {
    use comps as c;
    use vk::Format as F;
    Some(match format {
        F::R8G8B8A8_UNORM => color(4, c::A8B8G8R8, b"NNNN", b"RGBA", Some(ct::A8B8G8R8)),
        F::R8G8B8A8_SNORM => color(4, c::A8B8G8R8, b"SSSS", b"RGBA", Some(ct::AN8BN8GN8RN8)),
        F::R8G8B8A8_UINT => color(4, c::A8B8G8R8, b"UUUU", b"RGBA", Some(ct::AU8BU8GU8RU8)),
        F::R8G8B8A8_SINT => color(4, c::A8B8G8R8, b"IIII", b"RGBA", Some(ct::AS8BS8GS8RS8)),
        F::R8G8B8A8_SRGB => srgb(4, c::A8B8G8R8, b"RGBA", Some(ct::A8BL8GL8RL8)),
        F::B8G8R8A8_UNORM => color(4, c::A8B8G8R8, b"NNNN", b"BGRA", Some(ct::A8R8G8B8)),
        F::B8G8R8A8_SRGB => srgb(4, c::A8B8G8R8, b"BGRA", Some(ct::A8RL8GL8BL8)),
        // R10G10B10A2_UNORM / _UINT.
        F::A2B10G10R10_UNORM_PACK32 => color(4, c::A2B10G10R10, b"NNNN", b"RGBA", Some(ct::A2B10G10R10)),
        F::A2B10G10R10_UINT_PACK32 => color(4, c::A2B10G10R10, b"UUUU", b"RGBA", Some(ct::AU2BU10GU10RU10)),
        // R11G11B10_FLOAT, R9G9B9E5_FLOAT.
        F::B10G11R11_UFLOAT_PACK32 => color(4, c::BF10GF11RF11, b"FFF", b"RGB1", Some(ct::BF10GF11RF11)),
        F::E5B9G9R9_UFLOAT_PACK32 => color(4, c::E5B9G9R9_SHAREDEXP, b"FFFF", b"RGB1", None),
        F::R16G16B16A16_SFLOAT => color(8, c::R16_G16_B16_A16, b"FFFF", b"RGBA", Some(ct::RF16_GF16_BF16_AF16)),
        F::R16G16B16A16_UNORM => color(8, c::R16_G16_B16_A16, b"NNNN", b"RGBA", Some(ct::R16_G16_B16_A16)),
        F::R16G16B16A16_SNORM => color(8, c::R16_G16_B16_A16, b"SSSS", b"RGBA", Some(ct::RN16_GN16_BN16_AN16)),
        F::R16G16B16A16_UINT => color(8, c::R16_G16_B16_A16, b"UUUU", b"RGBA", Some(ct::RU16_GU16_BU16_AU16)),
        F::R16G16B16A16_SINT => color(8, c::R16_G16_B16_A16, b"IIII", b"RGBA", Some(ct::RS16_GS16_BS16_AS16)),
        F::R16G16_SFLOAT => color(4, c::R16_G16, b"FF", b"RG01", Some(ct::RF16_GF16)),
        F::R16G16_UNORM => color(4, c::R16_G16, b"NN", b"RG01", Some(ct::R16_G16)),
        F::R16G16_SNORM => color(4, c::R16_G16, b"SS", b"RG01", Some(ct::RN16_GN16)),
        F::R16G16_UINT => color(4, c::R16_G16, b"UU", b"RG01", Some(ct::RU16_GU16)),
        F::R16G16_SINT => color(4, c::R16_G16, b"II", b"RG01", Some(ct::RS16_GS16)),
        F::R16_SFLOAT => color(2, c::R16, b"F", b"R001", Some(ct::RF16)),
        F::R16_UNORM => color(2, c::R16, b"N", b"R001", Some(ct::R16)),
        F::R16_SNORM => color(2, c::R16, b"S", b"R001", Some(ct::RN16)),
        F::R16_UINT => color(2, c::R16, b"U", b"R001", Some(ct::RU16)),
        F::R16_SINT => color(2, c::R16, b"I", b"R001", Some(ct::RS16)),
        F::R32G32B32A32_SFLOAT => color(16, c::R32_G32_B32_A32, b"FFFF", b"RGBA", Some(ct::RF32_GF32_BF32_AF32)),
        F::R32G32B32A32_UINT => color(16, c::R32_G32_B32_A32, b"UUUU", b"RGBA", Some(ct::RU32_GU32_BU32_AU32)),
        F::R32G32B32A32_SINT => color(16, c::R32_G32_B32_A32, b"IIII", b"RGBA", Some(ct::RS32_GS32_BS32_AS32)),
        // Twelve bytes: sampled, never a target, linear only.
        F::R32G32B32_SFLOAT => color(12, c::R32_G32_B32, b"FFF", b"RGB1", None),
        F::R32G32B32_UINT => color(12, c::R32_G32_B32, b"UUU", b"RGB1", None),
        F::R32G32B32_SINT => color(12, c::R32_G32_B32, b"III", b"RGB1", None),
        F::R32G32_SFLOAT => color(8, c::R32_G32, b"FF", b"RG01", Some(ct::RF32_GF32)),
        F::R32G32_UINT => color(8, c::R32_G32, b"UU", b"RG01", Some(ct::RU32_GU32)),
        F::R32G32_SINT => color(8, c::R32_G32, b"II", b"RG01", Some(ct::RS32_GS32)),
        F::R32_SFLOAT => color(4, c::R32, b"F", b"R001", Some(ct::RF32)),
        F::R32_UINT => color(4, c::R32, b"U", b"R001", Some(ct::RU32)),
        F::R32_SINT => color(4, c::R32, b"I", b"R001", Some(ct::RS32)),
        F::R8G8_UNORM => color(2, c::G8R8, b"NN", b"RG01", Some(ct::G8R8)),
        F::R8G8_SNORM => color(2, c::G8R8, b"SS", b"RG01", Some(ct::GN8RN8)),
        F::R8G8_UINT => color(2, c::G8R8, b"UU", b"RG01", Some(ct::GU8RU8)),
        F::R8G8_SINT => color(2, c::G8R8, b"II", b"RG01", Some(ct::GS8RS8)),
        F::R8_UNORM => color(1, c::R8, b"N", b"R001", Some(ct::R8)),
        F::R8_SNORM => color(1, c::R8, b"S", b"R001", Some(ct::RN8)),
        F::R8_UINT => color(1, c::R8, b"U", b"R001", Some(ct::RU8)),
        F::R8_SINT => color(1, c::R8, b"I", b"R001", Some(ct::RS8)),
        F::A8_UNORM_KHR => color(1, c::R8, b"N", b"000R", Some(ct::A8)),
        // B5G6R5_UNORM (B at bit 0), B5G5R5A1_UNORM, B4G4R4A4_UNORM.
        F::R5G6B5_UNORM_PACK16 => color(2, c::B5G6R5, b"NNN", b"BGR1", Some(ct::R5G6B5)),
        F::A1R5G5B5_UNORM_PACK16 => color(2, c::A1B5G5R5, b"NNNN", b"BGRA", Some(ct::A1R5G5B5)),
        F::A4R4G4B4_UNORM_PACK16 => color(2, c::A4B4G4R4, b"NNNN", b"BGRA", None),
        // DXT1 RGB/RGBA, DXT3, DXT5, RGTC1/2, BPTC.
        F::BC1_RGB_UNORM_BLOCK => bc(8, c::DXT1, b"NNNN", b"RGB1", false),
        F::BC1_RGB_SRGB_BLOCK => bc(8, c::DXT1, b"NNNN", b"RGB1", true),
        F::BC1_RGBA_UNORM_BLOCK => bc(8, c::DXT1, b"NNNN", b"RGBA", false),
        F::BC1_RGBA_SRGB_BLOCK => bc(8, c::DXT1, b"NNNN", b"RGBA", true),
        F::BC2_UNORM_BLOCK => bc(16, c::DXT23, b"NNNN", b"RGBA", false),
        F::BC2_SRGB_BLOCK => bc(16, c::DXT23, b"NNNN", b"RGBA", true),
        F::BC3_UNORM_BLOCK => bc(16, c::DXT45, b"NNNN", b"RGBA", false),
        F::BC3_SRGB_BLOCK => bc(16, c::DXT45, b"NNNN", b"RGBA", true),
        F::BC4_UNORM_BLOCK => bc(8, c::DXN1, b"NNNN", b"R001", false),
        F::BC4_SNORM_BLOCK => bc(8, c::DXN1, b"SSSS", b"R001", false),
        F::BC5_UNORM_BLOCK => bc(16, c::DXN2, b"NNNN", b"RG01", false),
        F::BC5_SNORM_BLOCK => bc(16, c::DXN2, b"SSSS", b"RG01", false),
        F::BC6H_UFLOAT_BLOCK => bc(16, c::BC6H_UF16, b"FFFF", b"RGB1", false),
        F::BC6H_SFLOAT_BLOCK => bc(16, c::BC6H_SF16, b"FFFF", b"RGB1", false),
        F::BC7_UNORM_BLOCK => bc(16, c::BC7U, b"NNNN", b"RGBA", false),
        F::BC7_SRGB_BLOCK => bc(16, c::BC7U, b"NNNN", b"RGBA", true),
        // Z16_UNORM, Z24_UNORM_S8_UINT (stencil: X24S8_UINT), Z32_FLOAT,
        // Z32_FLOAT_S8X24_UINT (stencil: X32_S8X24_UINT).
        F::D16_UNORM => zeta(depth::D16, c::Z16, b"N", None),
        F::D24_UNORM_S8_UINT => zeta(depth::D24S8, c::S8Z24, b"NU", Some(tic(c::G8R24, b"UU", b"G001", false))),
        F::D32_SFLOAT => zeta(depth::D32, c::ZF32, b"F", None),
        F::D32_SFLOAT_S8_UINT => zeta(depth::D32S8, c::ZF32_X24S8, b"FU", Some(tic(c::R32_B24G8, b"UU", b"G001", false))),
        _ => return None,
    })
}

/// The 3D class's component widths and numerical type for a vertex
/// attribute format, or None for a format the vertex fetch does not
/// speak yet.
pub fn vertex(format: vk::Format) -> Option<(u32, u32)> {
    Some(match format {
        vk::Format::R32G32B32A32_SFLOAT => (draw::WIDTHS_R32_G32_B32_A32, draw::NUM_FLOAT),
        vk::Format::R32G32B32_SFLOAT => (draw::WIDTHS_R32_G32_B32, draw::NUM_FLOAT),
        vk::Format::R32G32_SFLOAT => (draw::WIDTHS_R32_G32, draw::NUM_FLOAT),
        vk::Format::R32_SFLOAT => (draw::WIDTHS_R32, draw::NUM_FLOAT),
        vk::Format::R32G32B32A32_UINT => (draw::WIDTHS_R32_G32_B32_A32, draw::NUM_UINT),
        vk::Format::R32G32B32_UINT => (draw::WIDTHS_R32_G32_B32, draw::NUM_UINT),
        vk::Format::R32G32_UINT => (draw::WIDTHS_R32_G32, draw::NUM_UINT),
        vk::Format::R32_UINT => (draw::WIDTHS_R32, draw::NUM_UINT),
        vk::Format::R32G32B32A32_SINT => (draw::WIDTHS_R32_G32_B32_A32, draw::NUM_SINT),
        vk::Format::R32G32B32_SINT => (draw::WIDTHS_R32_G32_B32, draw::NUM_SINT),
        vk::Format::R32G32_SINT => (draw::WIDTHS_R32_G32, draw::NUM_SINT),
        vk::Format::R32_SINT => (draw::WIDTHS_R32, draw::NUM_SINT),
        vk::Format::R8G8B8A8_UNORM => (draw::WIDTHS_A8B8G8R8, draw::NUM_UNORM),
        _ => return None,
    })
}

/// The features of a format, as VkFormatProperties3 states them:
/// (linear tiling, optimal tiling, buffer).
///
/// - Optimal tiling is block-linear (`image`): copies, sampling (with
///   linear filtering unless the data is integer), drawing into it for a
///   format the colour target speaks, depth and stencil for a zeta format
///   (and depth comparison when sampled). A format whose element is not a
///   power of two cannot be tiled, so has no optimal features.
/// - Linear tiling is one pitched 2D level: the same, but never depth and
///   never compressed - neither is sampled from pitch memory here.
/// - Texel buffers: every colour format the sampler reads that is not
///   block-compressed can be a uniform texel buffer (nil's B column);
///   the `storage` ones a storage texel buffer, read and written with or
///   without a format in the shader, and R32_UINT and R32_SINT with
///   atomics. One texture header serves both (nvpush's `buffer_tic`).
/// - Storage images: the `storage` formats, optimal tiling only (a
///   storage view of a pitch image is not made here), with the same
///   without-format reads and writes and the same atomics.
/// - Blending (COLOR_ATTACHMENT_BLEND) on every colour target format
///   that is not integer: nil's A column, which is exactly those rows
///   (nil_formats.csv; NVK reports it from nil_format_supports_blending).
/// - Not reported, because not done: storage on linear images, and blits
///   - DXVK draws its blits and its mip generation instead when BLIT_SRC
///   and BLIT_DST are absent.
pub fn features(format: vk::Format) -> (vk::FormatFeatureFlags2, vk::FormatFeatureFlags2, vk::FormatFeatureFlags2) {
    use vk::FormatFeatureFlags2 as F;
    let mut buffer = if vertex(format).is_some() { F::VERTEX_BUFFER } else { F::empty() };
    let Some(i) = info(format) else { return (F::empty(), F::empty(), buffer) };
    let (store, atomic) = (storage(format), atomics(format));
    let store_flags = F::STORAGE_READ_WITHOUT_FORMAT | F::STORAGE_WRITE_WITHOUT_FORMAT;
    if i.tic.is_some() && !i.compressed() && i.zeta.is_none() {
        buffer |= F::UNIFORM_TEXEL_BUFFER;
        if store {
            buffer |= F::STORAGE_TEXEL_BUFFER | store_flags;
        }
        if atomic {
            buffer |= F::STORAGE_TEXEL_BUFFER_ATOMIC;
        }
    }
    let mut common = F::TRANSFER_SRC | F::TRANSFER_DST;
    if i.tic.is_some() {
        common |= F::SAMPLED_IMAGE;
        if !i.integer {
            common |= F::SAMPLED_IMAGE_FILTER_LINEAR;
        }
    }
    if i.target.is_some() {
        common |= F::COLOR_ATTACHMENT;
        if !i.integer {
            common |= F::COLOR_ATTACHMENT_BLEND;
        }
    }
    if i.zeta.is_some() {
        let optimal = common | F::DEPTH_STENCIL_ATTACHMENT | F::SAMPLED_IMAGE_DEPTH_COMPARISON;
        return (F::empty(), optimal, buffer);
    }
    let mut optimal = if i.tileable() { common } else { F::empty() };
    if store && i.tileable() {
        optimal |= F::STORAGE_IMAGE | store_flags;
        if atomic {
            optimal |= F::STORAGE_IMAGE_ATOMIC;
        }
    }
    let linear = if i.compressed() { F::empty() } else { common };
    (linear, optimal, buffer)
}

/// The sample counts an image may be made with: one, and for a 2D image
/// of optimal tiling in a format that is drawn into - a colour target or
/// a depth format - four, unless it is cube compatible or a storage
/// image. NVK's rule for the same question
/// (nvk_GetPhysicalDeviceImageFormatProperties2), less storage, which no
/// multisampled image is made for here, and less two and eight samples,
/// whose layouts on the card nothing here makes. What `image::shape`
/// makes and what vkGetPhysicalDeviceImageFormatProperties says are both
/// this.
pub fn sample_counts(format: vk::Format, ty: vk::ImageType, tiling: vk::ImageTiling, usage: vk::ImageUsageFlags,
                     flags: vk::ImageCreateFlags) -> vk::SampleCountFlags {
    use vk::FormatFeatureFlags2 as F;
    let one = vk::SampleCountFlags::TYPE_1;
    let drawn = features(format).1.intersects(F::COLOR_ATTACHMENT | F::DEPTH_STENCIL_ATTACHMENT);
    if ty != vk::ImageType::TYPE_2D || tiling != vk::ImageTiling::OPTIMAL || !drawn
        || flags.contains(vk::ImageCreateFlags::CUBE_COMPATIBLE) || usage.contains(vk::ImageUsageFlags::STORAGE)
    {
        return one;
    }
    one | vk::SampleCountFlags::TYPE_4
}

/// The formats a shader may read and write as a storage image or a
/// storage texel buffer: nil's S column for the rows above, less two
/// whose texture header carries sources the surface unit is not known to
/// apply - B8G8R8A8_UNORM (BGRA) and A8_UNORM (000R). No sRGB format is
/// marked S by nil, nor here.
pub fn storage(format: vk::Format) -> bool {
    use vk::Format as F;
    matches!(format,
        F::R8G8B8A8_UNORM | F::R8G8B8A8_SNORM | F::R8G8B8A8_UINT | F::R8G8B8A8_SINT
        | F::A2B10G10R10_UNORM_PACK32 | F::A2B10G10R10_UINT_PACK32 | F::B10G11R11_UFLOAT_PACK32
        | F::R16G16B16A16_SFLOAT | F::R16G16B16A16_UNORM | F::R16G16B16A16_SNORM | F::R16G16B16A16_UINT
        | F::R16G16B16A16_SINT
        | F::R16G16_SFLOAT | F::R16G16_UNORM | F::R16G16_SNORM | F::R16G16_UINT | F::R16G16_SINT
        | F::R16_SFLOAT | F::R16_UNORM | F::R16_SNORM | F::R16_UINT | F::R16_SINT
        | F::R32G32B32A32_SFLOAT | F::R32G32B32A32_UINT | F::R32G32B32A32_SINT
        | F::R32G32_SFLOAT | F::R32G32_UINT | F::R32G32_SINT
        | F::R32_SFLOAT | F::R32_UINT | F::R32_SINT
        | F::R8G8_UNORM | F::R8G8_SNORM | F::R8G8_UINT | F::R8G8_SINT
        | F::R8_UNORM | F::R8_SNORM | F::R8_UINT | F::R8_SINT)
}

/// The formats image and texel buffer atomics work on: 32-bit integers
/// (SUATOM's U32 and S32; nvk_format_supports_atomics also has R32_FLOAT,
/// for which no float atomic is offered here).
pub fn atomics(format: vk::Format) -> bool {
    matches!(format, vk::Format::R32_UINT | vk::Format::R32_SINT)
}

/// The same in VkFormatProperties' 32-bit flags: the bits below 32 are
/// the same bits.
pub fn features1(format: vk::Format) -> vk::FormatProperties {
    let (l, o, b) = features(format);
    let narrow = |f: vk::FormatFeatureFlags2| vk::FormatFeatureFlags::from_raw(f.as_raw() as u32);
    vk::FormatProperties {
        linear_tiling_features: narrow(l),
        optimal_tiling_features: narrow(o),
        buffer_features: narrow(b),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The rows the driver's old two-format table had, word for word:
    /// R8G8B8A8 IN_R..IN_A, B8G8R8A8 IN_B, IN_G, IN_R, IN_A, over
    /// A8B8G8R8 with four UNORMs.
    #[test]
    fn the_old_rows_are_unchanged() {
        let r = info(vk::Format::R8G8B8A8_UNORM).unwrap();
        assert_eq!(r.tic.unwrap().sources, [2, 3, 4, 5]);
        assert_eq!(r.target, Some(nvpush::gpfifo::GR_FORMAT_A8B8G8R8));
        let b = info(vk::Format::B8G8R8A8_UNORM).unwrap();
        assert_eq!(b.tic.unwrap().sources, [4, 3, 2, 5]);
        assert_eq!(b.target, Some(nvpush::gpfifo::GR_FORMAT_A8R8G8B8));
    }

    /// One, float or integer, by the data type of the first real
    /// component: RG01 of UU is ONE_INT (6), of FF ONE_FLOAT (7); a
    /// stencil view's G001 of UU is ONE_INT too.
    #[test]
    fn the_one_follows_the_data_type() {
        assert_eq!(info(vk::Format::R16G16_UINT).unwrap().tic.unwrap().sources, [2, 3, 0, 6]);
        assert_eq!(info(vk::Format::R16G16_SFLOAT).unwrap().tic.unwrap().sources, [2, 3, 0, 7]);
        let s = info(vk::Format::D24_UNORM_S8_UINT).unwrap().stencil_tic.unwrap();
        assert_eq!((s.comps, s.sources), (0x0d, [3, 0, 0, 6]));
        // Z24S8's depth: S8Z24, UNORM then UINT, the rest the first's.
        assert_eq!(info(vk::Format::D24_UNORM_S8_UINT).unwrap().tic.unwrap().types, [2, 4, 2, 2]);
    }

    /// BC is 4x4 blocks, never a target, never linear; twelve-byte
    /// formats are linear only.
    #[test]
    fn shapes_decide_tilings() {
        use vk::FormatFeatureFlags2 as F;
        let (l, o, _) = features(vk::Format::BC7_SRGB_BLOCK);
        assert!(l.is_empty() && o.contains(F::SAMPLED_IMAGE | F::SAMPLED_IMAGE_FILTER_LINEAR));
        assert!(!o.contains(F::COLOR_ATTACHMENT));
        let (l, o, _) = features(vk::Format::R32G32B32_SFLOAT);
        assert!(o.is_empty() && l.contains(F::SAMPLED_IMAGE));
        let (l, o, _) = features(vk::Format::D24_UNORM_S8_UINT);
        assert!(l.is_empty() && o.contains(F::DEPTH_STENCIL_ATTACHMENT | F::SAMPLED_IMAGE_DEPTH_COMPARISON));
        let (_, o, _) = features(vk::Format::R32_UINT);
        assert!(!o.contains(F::SAMPLED_IMAGE_FILTER_LINEAR));
        assert!(!o.contains(F::COLOR_ATTACHMENT_BLEND) && !o.contains(F::BLIT_SRC));
    }

    /// Blending as nil's A column has it: every colour target that is
    /// not integer - UNORM, SNORM, sRGB, float, the packed ones - and no
    /// integer one; never a format that is not a colour target.
    #[test]
    fn blending_follows_nil() {
        use vk::FormatFeatureFlags2 as F;
        let blends = |f: vk::Format| features(f).1.contains(F::COLOR_ATTACHMENT_BLEND);
        for f in [vk::Format::R8G8B8A8_UNORM, vk::Format::R8G8B8A8_SNORM, vk::Format::B8G8R8A8_SRGB,
                  vk::Format::A2B10G10R10_UNORM_PACK32, vk::Format::B10G11R11_UFLOAT_PACK32,
                  vk::Format::R16G16B16A16_SFLOAT, vk::Format::R16G16B16A16_UNORM, vk::Format::R32_SFLOAT,
                  vk::Format::R5G6B5_UNORM_PACK16, vk::Format::A8_UNORM_KHR] {
            assert!(blends(f), "{}", f.as_raw());
            assert!(features(f).0.contains(F::COLOR_ATTACHMENT_BLEND), "linear {}", f.as_raw());
        }
        for f in [vk::Format::R32_UINT, vk::Format::R8G8B8A8_SINT, vk::Format::A2B10G10R10_UINT_PACK32,
                  vk::Format::R16G16_UINT, vk::Format::E5B9G9R9_UFLOAT_PACK32, vk::Format::D32_SFLOAT,
                  vk::Format::BC1_RGB_UNORM_BLOCK] {
            assert!(!blends(f), "{}", f.as_raw());
        }
    }

    /// Four samples for what is drawn into, as a 2D image of optimal
    /// tiling - the colour formats Chrome's and DXVK's render targets are
    /// (B8G8R8A8_UNORM is 44, R8G8B8A8_UNORM 37) and a depth format
    /// (D24_UNORM_S8_UINT is 129) - sampled or attached; never two or
    /// eight. One sample for a format that is not drawn into (BC7), for
    /// linear tiling, 3D, a cube-compatible image and a storage image.
    #[test]
    fn four_samples_for_what_is_drawn_into() {
        use vk::{ImageCreateFlags as C, ImageTiling as T, ImageType as I, ImageUsageFlags as U, SampleCountFlags as S};
        let both = S::TYPE_1 | S::TYPE_4;
        assert_eq!((vk::Format::R8G8B8A8_UNORM.as_raw(), vk::Format::B8G8R8A8_UNORM.as_raw(),
                    vk::Format::D24_UNORM_S8_UINT.as_raw()), (37, 44, 129));
        for f in [vk::Format::B8G8R8A8_UNORM, vk::Format::R8G8B8A8_UNORM, vk::Format::R8G8B8A8_SRGB,
                  vk::Format::R16G16B16A16_SFLOAT, vk::Format::R32_UINT] {
            for usage in [U::COLOR_ATTACHMENT, U::SAMPLED, U::COLOR_ATTACHMENT | U::SAMPLED | U::TRANSFER_SRC] {
                assert!(sample_counts(f, I::TYPE_2D, T::OPTIMAL, usage, C::empty()) == both, "{}", f.as_raw());
            }
        }
        for f in [vk::Format::D24_UNORM_S8_UINT, vk::Format::D32_SFLOAT, vk::Format::D16_UNORM,
                  vk::Format::D32_SFLOAT_S8_UINT] {
            for usage in [U::DEPTH_STENCIL_ATTACHMENT, U::DEPTH_STENCIL_ATTACHMENT | U::SAMPLED] {
                assert!(sample_counts(f, I::TYPE_2D, T::OPTIMAL, usage, C::empty()) == both, "{}", f.as_raw());
            }
        }
        let colour = vk::Format::R8G8B8A8_UNORM;
        assert!(sample_counts(vk::Format::BC7_UNORM_BLOCK, I::TYPE_2D, T::OPTIMAL, U::SAMPLED, C::empty()) == S::TYPE_1);
        assert!(sample_counts(colour, I::TYPE_2D, T::LINEAR, U::COLOR_ATTACHMENT, C::empty()) == S::TYPE_1);
        assert!(sample_counts(colour, I::TYPE_3D, T::OPTIMAL, U::COLOR_ATTACHMENT, C::empty()) == S::TYPE_1);
        assert!(sample_counts(colour, I::TYPE_1D, T::OPTIMAL, U::COLOR_ATTACHMENT, C::empty()) == S::TYPE_1);
        assert!(sample_counts(colour, I::TYPE_2D, T::OPTIMAL, U::COLOR_ATTACHMENT, C::CUBE_COMPATIBLE) == S::TYPE_1);
        assert!(sample_counts(colour, I::TYPE_2D, T::OPTIMAL, U::COLOR_ATTACHMENT | U::STORAGE, C::empty())
                == S::TYPE_1);
        assert!(sample_counts(colour, I::TYPE_2D, T::OPTIMAL, U::STORAGE, C::empty()) == S::TYPE_1);
        // A format not in the table, and one that is only sampled.
        assert!(sample_counts(vk::Format::UNDEFINED, I::TYPE_2D, T::OPTIMAL, U::SAMPLED, C::empty()) == S::TYPE_1);
        assert!(sample_counts(vk::Format::E5B9G9R9_UFLOAT_PACK32, I::TYPE_2D, T::OPTIMAL, U::SAMPLED, C::empty())
                == S::TYPE_1);
        // Never two, eight or sixteen, of anything.
        let more = S::TYPE_2 | S::TYPE_8 | S::TYPE_16 | S::TYPE_32 | S::TYPE_64;
        assert!(!sample_counts(colour, I::TYPE_2D, T::OPTIMAL, U::COLOR_ATTACHMENT, C::empty()).intersects(more));
    }

    /// Storage and texel buffers by nil's columns: R32_UINT everything,
    /// with atomics; RGBA8 storage but no atomics; BGRA8, sRGB, BC and
    /// depth no storage; twelve-byte formats uniform texel buffers only;
    /// no storage on linear images.
    #[test]
    fn storage_and_texel_buffers_follow_nil() {
        use vk::FormatFeatureFlags2 as F;
        let all = F::STORAGE_IMAGE | F::STORAGE_IMAGE_ATOMIC | F::STORAGE_READ_WITHOUT_FORMAT
            | F::STORAGE_WRITE_WITHOUT_FORMAT;
        let (l, o, b) = features(vk::Format::R32_UINT);
        assert!(o.contains(all) && !l.contains(F::STORAGE_IMAGE));
        assert!(b.contains(F::UNIFORM_TEXEL_BUFFER | F::STORAGE_TEXEL_BUFFER | F::STORAGE_TEXEL_BUFFER_ATOMIC));
        let (_, o, b) = features(vk::Format::R8G8B8A8_UNORM);
        assert!(o.contains(F::STORAGE_IMAGE) && !o.contains(F::STORAGE_IMAGE_ATOMIC));
        assert!(b.contains(F::STORAGE_TEXEL_BUFFER) && !b.contains(F::STORAGE_TEXEL_BUFFER_ATOMIC));
        for f in [vk::Format::B8G8R8A8_UNORM, vk::Format::R8G8B8A8_SRGB, vk::Format::BC1_RGB_UNORM_BLOCK,
                  vk::Format::D32_SFLOAT] {
            let (_, o, b) = features(f);
            assert!(!o.contains(F::STORAGE_IMAGE) && !b.contains(F::STORAGE_TEXEL_BUFFER), "{}", f.as_raw());
        }
        let (_, _, b) = features(vk::Format::R32G32B32_SFLOAT);
        assert!(b.contains(F::UNIFORM_TEXEL_BUFFER) && !b.contains(F::STORAGE_TEXEL_BUFFER));
        let (_, _, b) = features(vk::Format::BC7_UNORM_BLOCK);
        assert!(!b.contains(F::UNIFORM_TEXEL_BUFFER));
        let (_, _, b) = features(vk::Format::D24_UNORM_S8_UINT);
        assert!(!b.contains(F::UNIFORM_TEXEL_BUFFER));
        // Every storage format is in the table and can be tiled.
        for f in [vk::Format::R8_SINT, vk::Format::R16G16B16A16_SFLOAT, vk::Format::B10G11R11_UFLOAT_PACK32,
                  vk::Format::A2B10G10R10_UNORM_PACK32] {
            assert!(storage(f) && info(f).unwrap().tileable());
        }
    }
}
