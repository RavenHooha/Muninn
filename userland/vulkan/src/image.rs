//! Images, their views, and samplers.
//!
//! Every image is pitch-linear: rows one after another at a pitch the
//! copy engine, the sampler and the 3D engine's colour target all take.
//! Tiling is the next step for speed; nothing above this file would
//! change for it. A view that can be sampled holds an entry in the
//! device's texture header pool (TIC), a sampler one in the sampler
//! pool (TSC); a descriptor names the pair by index.

use crate::device::{device, Device, Memory};
use crate::instance::Callbacks;
use crate::{handle, log, object, release};
use ash::vk;
use nvpush::gpfifo::tex;

/// Row alignment: a multiple of the 32 the sampler and copy engine
/// need, wide enough for a colour target too.
const PITCH_ALIGN: u32 = 256;

pub struct Image {
    pub gpu: u64,
    pub pitch: u32,
    pub width: u32,
    pub height: u32,
    pub format: vk::Format,
}

/// Bytes a texel of a format, for the formats images are made of here.
pub fn texel_bytes(format: vk::Format) -> Option<u32> {
    match format {
        vk::Format::R8G8B8A8_UNORM | vk::Format::B8G8R8A8_UNORM => Some(4),
        _ => None,
    }
}

/// Where each component of a format sits in memory, as the texture
/// header's sources name them (clb097tex.h: IN_R 2, IN_G 3, IN_B 4,
/// IN_A 5) for its A8B8G8R8 layout: R,G,B,A for RGBA bytes, B,G,R,A
/// for BGRA ones.
fn memory_order(format: vk::Format) -> Option<[u32; 4]> {
    match format {
        vk::Format::R8G8B8A8_UNORM => Some([2, 3, 4, 5]),
        vk::Format::B8G8R8A8_UNORM => Some([4, 3, 2, 5]),
        _ => None,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCreateImage(
    _d: vk::Device, info: *const vk::ImageCreateInfo<'_>, _: *const Callbacks, out: *mut vk::Image,
) -> vk::Result {
    let info = unsafe { &*info };
    let Some(bytes) = texel_bytes(info.format) else {
        log!("vulkan: an image of format {} - not made here yet", info.format.as_raw());
        return vk::Result::ERROR_FORMAT_NOT_SUPPORTED;
    };
    if info.image_type != vk::ImageType::TYPE_2D || info.mip_levels != 1 || info.array_layers != 1
        || info.samples != vk::SampleCountFlags::TYPE_1
    {
        log!("vulkan: an image with mip levels, layers, samples or a shape other than 2D - \
              not made here yet");
        return vk::Result::ERROR_FORMAT_NOT_SUPPORTED;
    }
    let (width, height) = (info.extent.width, info.extent.height);
    let pitch = (width * bytes).next_multiple_of(PITCH_ALIGN);
    unsafe { *out = handle(Image { gpu: 0, pitch, width, height, format: info.format }) };
    vk::Result::SUCCESS
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkDestroyImage(_d: vk::Device, i: vk::Image, _: *const Callbacks) {
    unsafe { release::<_, Image>(i) };
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkGetImageMemoryRequirements(
    _d: vk::Device, i: vk::Image, out: *mut vk::MemoryRequirements,
) {
    unsafe {
        let size = object::<_, Image>(i).map(|i| i.pitch as u64 * i.height as u64).unwrap_or(0);
        *out = vk::MemoryRequirements { size: size.next_multiple_of(256), alignment: 256, memory_type_bits: 1 };
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkBindImageMemory(
    _d: vk::Device, i: vk::Image, m: vk::DeviceMemory, offset: u64,
) -> vk::Result {
    unsafe {
        match (object::<_, Image>(i), object::<_, Memory>(m)) {
            (Some(image), Some(mem)) => {
                image.gpu = mem.gpu + offset;
                vk::Result::SUCCESS
            }
            _ => vk::Result::ERROR_INITIALIZATION_FAILED,
        }
    }
}

/// Every image here is linear, so its layout is known whatever tiling
/// was asked for.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkGetImageSubresourceLayout(
    _d: vk::Device, i: vk::Image, _sub: *const vk::ImageSubresource, out: *mut vk::SubresourceLayout,
) {
    unsafe {
        if let Some(image) = object::<_, Image>(i) {
            let size = image.pitch as u64 * image.height as u64;
            *out = vk::SubresourceLayout {
                offset: 0, size, row_pitch: image.pitch as u64, array_pitch: size, depth_pitch: size,
            };
        }
    }
}

// ---- the pools ------------------------------------------------------------

/// Entries in each pool: 32 bytes each.
pub const POOL_ENTRIES: u32 = 4096;

/// One pool's memory and which entries are taken.
pub struct Pool {
    pub mem: (u64, u64),
    taken: alloc::vec::Vec<u64>,
}

impl Pool {
    pub fn new(mem: (u64, u64)) -> Pool {
        Pool { mem, taken: alloc::vec![0; POOL_ENTRIES as usize / 64] }
    }

    /// An entry, written: its index.
    pub fn put(&mut self, words: &[u32; 8]) -> Option<u32> {
        let i = (0..POOL_ENTRIES).find(|i| self.taken[*i as usize / 64] & (1 << (i % 64)) == 0)?;
        self.taken[i as usize / 64] |= 1 << (i % 64);
        let at = self.mem.0 + i as u64 * 32;
        for (k, w) in words.iter().enumerate() {
            unsafe { core::ptr::write_volatile((at as *mut u32).add(k), *w) };
        }
        Some(i)
    }

    pub fn free(&mut self, i: u32) {
        if i < POOL_ENTRIES {
            self.taken[i as usize / 64] &= !(1 << (i % 64));
        }
    }
}

// ---- views ----------------------------------------------------------------

/// A view of an image: the image, and the texture header entry it is
/// sampled through, when its format can be.
pub struct ImageView {
    pub image: *mut Image,
    pub tic: Option<u32>,
    device: *mut Device,
}

/// A view's component mapping applied over the format's memory order.
fn sources(format: vk::Format, c: &vk::ComponentMapping) -> Option<[u32; 4]> {
    let base = memory_order(format)?;
    let pick = |s: vk::ComponentSwizzle, own: usize| match s {
        vk::ComponentSwizzle::IDENTITY => base[own],
        vk::ComponentSwizzle::ZERO => 0,
        vk::ComponentSwizzle::ONE => 7,
        vk::ComponentSwizzle::R => base[0],
        vk::ComponentSwizzle::G => base[1],
        vk::ComponentSwizzle::B => base[2],
        _ => base[3],
    };
    Some([pick(c.r, 0), pick(c.g, 1), pick(c.b, 2), pick(c.a, 3)])
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCreateImageView(
    d: vk::Device, info: *const vk::ImageViewCreateInfo<'_>, _: *const Callbacks,
    out: *mut vk::ImageView,
) -> vk::Result {
    let info = unsafe { &*info };
    let Some(dev) = (unsafe { device(d) }) else { return vk::Result::ERROR_DEVICE_LOST };
    let image = vk::Handle::as_raw(info.image) as *mut Image;
    let Some(img) = (unsafe { image.as_ref() }) else { return vk::Result::ERROR_INITIALIZATION_FAILED };
    let mut tic = None;
    if let Some(src) = sources(info.format, &info.components) {
        if img.gpu % 32 == 0 {
            let words = tex::tic_2d_sources(img.gpu, img.width, img.height, img.pitch, src);
            tic = dev.tic.put(&words);
            if tic.is_none() {
                log!("vulkan: the texture header pool is full ({POOL_ENTRIES})");
                return vk::Result::ERROR_OUT_OF_DEVICE_MEMORY;
            }
        }
    }
    unsafe { *out = handle(ImageView { image, tic, device: dev }) };
    vk::Result::SUCCESS
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkDestroyImageView(_d: vk::Device, v: vk::ImageView, _: *const Callbacks) {
    unsafe {
        if let Some(view) = object::<_, ImageView>(v) {
            if let (Some(i), Some(dev)) = (view.tic, view.device.as_mut()) {
                dev.tic.free(i);
            }
        }
        release::<_, ImageView>(v);
    }
}

// ---- samplers -------------------------------------------------------------

pub struct Sampler {
    pub tsc: u32,
    device: *mut Device,
}

fn address(mode: vk::SamplerAddressMode) -> u32 {
    match mode {
        vk::SamplerAddressMode::REPEAT => tex::ADDRESS_WRAP,
        vk::SamplerAddressMode::MIRRORED_REPEAT => tex::ADDRESS_MIRROR,
        vk::SamplerAddressMode::CLAMP_TO_BORDER => tex::ADDRESS_BORDER,
        vk::SamplerAddressMode::MIRROR_CLAMP_TO_EDGE => tex::ADDRESS_MIRROR_ONCE_CLAMP_TO_EDGE,
        _ => tex::ADDRESS_CLAMP_TO_EDGE,
    }
}

/// A border colour as the sampler holds it.
fn border(c: vk::BorderColor) -> [u32; 4] {
    let one = 1.0f32.to_bits();
    match c {
        vk::BorderColor::FLOAT_OPAQUE_BLACK => [0, 0, 0, one],
        vk::BorderColor::FLOAT_OPAQUE_WHITE => [one; 4],
        vk::BorderColor::INT_OPAQUE_BLACK => [0, 0, 0, 1],
        vk::BorderColor::INT_OPAQUE_WHITE => [1; 4],
        _ => [0; 4],
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCreateSampler(
    d: vk::Device, info: *const vk::SamplerCreateInfo<'_>, _: *const Callbacks, out: *mut vk::Sampler,
) -> vk::Result {
    let info = unsafe { &*info };
    let Some(dev) = (unsafe { device(d) }) else { return vk::Result::ERROR_DEVICE_LOST };
    let words = tex::tsc(&tex::Sampler {
        mag_linear: info.mag_filter == vk::Filter::LINEAR,
        min_linear: info.min_filter == vk::Filter::LINEAR,
        mip_linear: info.mipmap_mode == vk::SamplerMipmapMode::LINEAR,
        address: [address(info.address_mode_u), address(info.address_mode_v), address(info.address_mode_w)],
        lod_bias: info.mip_lod_bias,
        min_lod: info.min_lod,
        max_lod: info.max_lod,
        border: border(info.border_color),
    });
    let Some(tsc) = dev.tsc.put(&words) else {
        log!("vulkan: the sampler pool is full ({POOL_ENTRIES})");
        return vk::Result::ERROR_OUT_OF_DEVICE_MEMORY;
    };
    unsafe { *out = handle(Sampler { tsc, device: dev }) };
    vk::Result::SUCCESS
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkDestroySampler(_d: vk::Device, s: vk::Sampler, _: *const Callbacks) {
    unsafe {
        if let Some(sampler) = object::<_, Sampler>(s) {
            if let Some(dev) = sampler.device.as_mut() {
                dev.tsc.free(sampler.tsc);
            }
        }
        release::<_, Sampler>(s);
    }
}
