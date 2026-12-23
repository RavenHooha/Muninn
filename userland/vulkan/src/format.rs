//! Formats: the one table of what each format can be used for here.
//!
//! Every answer the driver gives about a format - the properties a
//! program asks for, whether an image of it can be made, what the
//! sampler and the colour target and the vertex fetch call it - comes
//! from `info`, so what is advertised and what is done cannot drift
//! apart. A format not in the table is refused everywhere, by name.

use ash::vk;
use nvpush::depth::{self, ZetaFormat};
use nvpush::gpfifo::{self, draw};

/// What the driver knows about a format.
#[derive(Clone, Copy)]
pub struct Info {
    /// Bytes a texel: images of the format can be made (linear, 2D) and
    /// copied.
    pub texel: u32,
    /// Where each component sits in memory, as the texture header's
    /// sources name them (clb097tex.h: IN_R 2, IN_G 3, IN_B 4, IN_A 5)
    /// for its A8B8G8R8 layout - the format can be sampled.
    pub sampled: Option<[u32; 4]>,
    /// SET_COLOR_TARGET_FORMAT's value - the format can be drawn into.
    pub target: Option<u32>,
    /// What a depth format is to the zeta target: an image of it is
    /// block-linear, its pages carry the format's kind, and it can be a
    /// depth (and stencil) attachment - optimal tiling only, as on every
    /// NVIDIA driver (see nvpush's `depth`).
    pub zeta: Option<ZetaFormat>,
}

pub fn info(format: vk::Format) -> Option<Info> {
    Some(match format {
        vk::Format::R8G8B8A8_UNORM => Info {
            texel: 4, sampled: Some([2, 3, 4, 5]), target: Some(gpfifo::GR_FORMAT_A8B8G8R8), zeta: None,
        },
        vk::Format::B8G8R8A8_UNORM => Info {
            texel: 4, sampled: Some([4, 3, 2, 5]), target: Some(gpfifo::GR_FORMAT_A8R8G8B8), zeta: None,
        },
        vk::Format::D16_UNORM => zeta(depth::D16),
        vk::Format::D24_UNORM_S8_UINT => zeta(depth::D24S8),
        vk::Format::D32_SFLOAT => zeta(depth::D32),
        vk::Format::D32_SFLOAT_S8_UINT => zeta(depth::D32S8),
        _ => return None,
    })
}

fn zeta(z: ZetaFormat) -> Info {
    Info { texel: z.texel, sampled: None, target: None, zeta: Some(z) }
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
/// (linear tiling, optimal tiling, buffer). Every colour image is
/// linear here, so both tilings are the same for them; a depth format
/// is optimal tiling only (block-linear).
///
/// A depth format reports sampling, which is not done yet - a view of
/// one reads as zeros and says so - because DXVK refuses to make a
/// Direct3D depth texture a shader can read without it, and every Unity
/// scene makes one. Copies of depth images are done between images of
/// the same format and to and from buffers for the depth aspect of D16,
/// D32 and D24S8; the rest say so.
pub fn features(format: vk::Format) -> (vk::FormatFeatureFlags2, vk::FormatFeatureFlags2, vk::FormatFeatureFlags2) {
    use vk::FormatFeatureFlags2 as F;
    let mut image = F::empty();
    if info(format).is_some_and(|i| i.zeta.is_some()) {
        let optimal = F::DEPTH_STENCIL_ATTACHMENT | F::TRANSFER_SRC | F::TRANSFER_DST | F::SAMPLED_IMAGE;
        return (F::empty(), optimal, F::empty());
    }
    if let Some(i) = info(format) {
        image |= F::TRANSFER_SRC | F::TRANSFER_DST;
        if i.sampled.is_some() {
            image |= F::SAMPLED_IMAGE | F::SAMPLED_IMAGE_FILTER_LINEAR;
        }
        if i.target.is_some() {
            // No blending: the draw writes what the shader outputs.
            image |= F::COLOR_ATTACHMENT;
        }
    }
    let buffer = if vertex(format).is_some() { F::VERTEX_BUFFER } else { F::empty() };
    (image, image, buffer)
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
