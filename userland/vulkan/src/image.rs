//! Images, their views, and samplers.
//!
//! Every colour image is pitch-linear: rows one after another at a pitch
//! the copy engine, the sampler and the 3D engine's colour target all
//! take. Tiling is the next step for speed; nothing above this file
//! would change for it.
//!
//! Depth images are the exception, because the hardware has no linear
//! depth target: block-linear, laid out as nil lays them out, their
//! pages seen by the card with their format's PTE kind through an alias
//! the kernel makes when memory is bound (nvpush's `depth` says why).
//! And a colour image drawn beside one is drawn through a block-linear
//! shadow of itself, made the first time it is needed and copied in and
//! out around the pass - NVK's tiled shadow. A view that can be sampled holds an entry in the
//! device's texture header pool (TIC), a sampler one in the sampler
//! pool (TSC); a descriptor names the pair by index.

use crate::device::{card_alias, card_memory, device, requirements2, Device, Memory, ZERO_AT};
use crate::instance::Callbacks;
use crate::{format, handle, log, muninn_gpu, object, op, release};
use ash::vk;
use nvpush::depth::{BlockLinear, ZetaFormat, KIND_GENERIC};
use nvpush::gpfifo::tex;

/// Row alignment: a multiple of the 32 the sampler and copy engine
/// need, wide enough for a colour target too.
const PITCH_ALIGN: u32 = 256;

pub struct Image {
    /// Where the card draws and copies it: for a depth image whose
    /// format has a kind of its own, the alias's address.
    pub gpu: u64,
    /// Bytes a row: a depth image's row stride.
    pub pitch: u32,
    pub width: u32,
    pub height: u32,
    pub format: vk::Format,
    /// A depth image's format to the zeta target, and its block-linear
    /// layout.
    pub zeta: Option<(ZetaFormat, BlockLinear)>,
    /// The alias this image's binding made, taken back when it goes.
    pub alias: Option<u64>,
    /// A colour image's tiled shadow, once it has been drawn beside a
    /// depth image.
    pub shadow: Option<Shadow>,
}

/// A block-linear copy of a colour image, drawn into when a depth
/// target is bound beside it: its card address and layout, and the
/// program address the kernel gave, which frees it.
#[derive(Clone, Copy)]
pub struct Shadow {
    pub gpu: u64,
    pub layout: BlockLinear,
    given: u64,
}

impl Image {
    /// A pitch-linear colour image at a card address already known - a
    /// swapchain's.
    pub fn linear(gpu: u64, pitch: u32, width: u32, height: u32, format: vk::Format) -> Image {
        Image { gpu, pitch, width, height, format, zeta: None, alias: None, shadow: None }
    }

    /// The image's tiled shadow, made the first time it is asked for:
    /// card memory of its own, block-aligned. None if there is no
    /// memory for it.
    pub fn shadow(&mut self, dev: &Device) -> Option<Shadow> {
        let _held = dev.lock.hold();
        if self.shadow.is_none() {
            let layout = BlockLinear::new(self.width, self.height, texel_bytes(self.format)?);
            let (cpu, gpu) = card_memory(layout.size + layout.align as u64)?;
            let gpu = gpu.next_multiple_of(layout.align as u64);
            log!("vulkan: a {}x{} image of format {} drawn beside a depth image - through a tiled \
                  shadow at {:#x}, {} bytes", self.width, self.height, self.format.as_raw(), gpu, layout.size);
            self.shadow = Some(Shadow { gpu, layout, given: cpu });
        }
        self.shadow
    }
}

/// Bytes a texel of a format, for the formats images are made of here.
pub fn texel_bytes(format: vk::Format) -> Option<u32> {
    format::info(format).map(|i| i.texel)
}

/// The image a create info describes - its pitch, extent and format -
/// or why not, said in the log: one 2D level and layer, one sample, of
/// a format in the table (`format`).
fn shape(info: &vk::ImageCreateInfo<'_>) -> Option<Image> {
    let Some(bytes) = texel_bytes(info.format) else {
        log!("vulkan: an image of format {} - not made here yet", info.format.as_raw());
        return None;
    };
    if info.image_type != vk::ImageType::TYPE_2D || info.mip_levels != 1 || info.array_layers != 1
        || info.samples != vk::SampleCountFlags::TYPE_1
    {
        log!("vulkan: an image of {} levels, {} layers, {} samples, type {} - one 2D level, \
              layer and sample are made here yet", info.mip_levels, info.array_layers,
             info.samples.as_raw(), info.image_type.as_raw());
        return None;
    }
    let (width, height) = (info.extent.width, info.extent.height);
    if let Some(z) = format::info(info.format).and_then(|i| i.zeta) {
        if info.tiling == vk::ImageTiling::LINEAR {
            log!("vulkan: a linear image of depth format {} - depth is block-linear only",
                 info.format.as_raw());
            return None;
        }
        let layout = BlockLinear::new(width, height, z.texel);
        return Some(Image { gpu: 0, pitch: layout.row_stride, width, height, format: info.format,
                            zeta: Some((z, layout)), alias: None, shadow: None });
    }
    let pitch = (width * bytes).next_multiple_of(PITCH_ALIGN);
    Some(Image::linear(0, pitch, width, height, info.format))
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCreateImage(
    _d: vk::Device, info: *const vk::ImageCreateInfo<'_>, _: *const Callbacks, out: *mut vk::Image,
) -> vk::Result {
    match shape(unsafe { &*info }) {
        Some(image) => {
            unsafe { *out = handle(image) };
            vk::Result::SUCCESS
        }
        None => vk::Result::ERROR_FORMAT_NOT_SUPPORTED,
    }
}

fn image_requirements(image: &Image) -> vk::MemoryRequirements {
    if let Some((_, layout)) = image.zeta {
        return vk::MemoryRequirements { size: layout.size, alignment: layout.align as u64, memory_type_bits: 1 };
    }
    let size = image.pitch as u64 * image.height as u64;
    vk::MemoryRequirements { size: size.next_multiple_of(256), alignment: 256, memory_type_bits: 1 }
}

/// An image goes: its alias and its shadow with it - each waits, in the
/// kernel, for the card to finish what was submitted.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkDestroyImage(_d: vk::Device, i: vk::Image, _: *const Callbacks) {
    unsafe {
        if let Some(image) = object::<_, Image>(i) {
            if let Some(at) = image.alias.take() {
                muninn_gpu(op::UNALIAS, at, 0);
            }
            if let Some(s) = image.shadow.take() {
                muninn_gpu(op::FREE, s.given, 0);
            }
        }
        release::<_, Image>(i)
    };
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkGetImageMemoryRequirements(
    _d: vk::Device, i: vk::Image, out: *mut vk::MemoryRequirements,
) {
    unsafe {
        if let Some(image) = object::<_, Image>(i) {
            *out = image_requirements(image);
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkGetImageMemoryRequirements2(
    _d: vk::Device, info: *const vk::ImageMemoryRequirementsInfo2<'_>,
    out: *mut vk::MemoryRequirements2<'_>,
) {
    unsafe {
        if let Some(image) = object::<_, Image>((*info).image) {
            requirements2(image_requirements(image), out);
        }
    }
}

/// An image's requirements before it is made, from its create info.
/// One the driver would not make is answered with nothing to bind - the
/// creation that follows is refused, and says why.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkGetDeviceImageMemoryRequirements(
    _d: vk::Device, info: *const vk::DeviceImageMemoryRequirements<'_>,
    out: *mut vk::MemoryRequirements2<'_>,
) {
    unsafe {
        let r = match (*info).p_create_info.as_ref().and_then(shape) {
            Some(image) => image_requirements(&image),
            None => vk::MemoryRequirements::default(),
        };
        requirements2(r, out);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkBindImageMemory2(
    d: vk::Device, count: u32, infos: *const vk::BindImageMemoryInfo<'_>,
) -> vk::Result {
    for i in 0..count as usize {
        let b = unsafe { &*infos.add(i) };
        let r = unsafe { vkBindImageMemory(d, b.image, b.memory, b.memory_offset) };
        if r != vk::Result::SUCCESS {
            return r;
        }
    }
    vk::Result::SUCCESS
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkBindImageMemory(
    _d: vk::Device, i: vk::Image, m: vk::DeviceMemory, offset: u64,
) -> vk::Result {
    unsafe {
        match (object::<_, Image>(i), object::<_, Memory>(m)) {
            (Some(image), Some(mem)) => {
                image.gpu = mem.gpu + offset;
                // A depth format with a kind of its own is drawn through
                // the same pages seen with that kind, as NVK binds it.
                if let Some((z, layout)) = image.zeta.filter(|(z, _)| z.kind != KIND_GENERIC) {
                    if let Some(old) = image.alias.take() {
                        muninn_gpu(op::UNALIAS, old, 0);
                    }
                    match card_alias(mem.cpu + offset, layout.size, z.kind) {
                        Some(at) => {
                            image.gpu = at;
                            image.alias = Some(at);
                        }
                        None => {
                            log!("vulkan: the kernel would not see a depth image's pages with kind {:#x}",
                                 z.kind);
                            return vk::Result::ERROR_OUT_OF_DEVICE_MEMORY;
                        }
                    }
                }
                vk::Result::SUCCESS
            }
            _ => vk::Result::ERROR_INITIALIZATION_FAILED,
        }
    }
}

fn layout(image: &Image) -> vk::SubresourceLayout {
    let size = match image.zeta {
        Some((_, layout)) => layout.size,
        None => image.pitch as u64 * image.height as u64,
    };
    vk::SubresourceLayout { offset: 0, size, row_pitch: image.pitch as u64, array_pitch: size, depth_pitch: size }
}

/// Every colour image here is linear, so its layout is known whatever
/// tiling was asked for. A depth image is block-linear: its row pitch
/// is the row stride of its blocks, which says nothing a program could
/// use - Vulkan defines this only for linear tiling.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkGetImageSubresourceLayout(
    _d: vk::Device, i: vk::Image, _sub: *const vk::ImageSubresource, out: *mut vk::SubresourceLayout,
) {
    unsafe {
        if let Some(image) = object::<_, Image>(i) {
            *out = layout(image);
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkGetImageSubresourceLayout2KHR(
    _d: vk::Device, i: vk::Image, _sub: *const vk::ImageSubresource2KHR<'_>,
    out: *mut vk::SubresourceLayout2KHR<'_>,
) {
    unsafe {
        if let Some(image) = object::<_, Image>(i) {
            (*out).subresource_layout = layout(image);
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkGetDeviceImageSubresourceLayoutKHR(
    _d: vk::Device, info: *const vk::DeviceImageSubresourceInfoKHR<'_>,
    out: *mut vk::SubresourceLayout2KHR<'_>,
) {
    unsafe {
        if let Some(image) = (*info).p_create_info.as_ref().and_then(shape) {
            (*out).subresource_layout = layout(&image);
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

    /// An entry, written: its index. The device's lock must be held.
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

/// Entry 0 of both pools is the null descriptor: a descriptor word of
/// zero - a set's memory as allocated, or a binding written with no
/// view - names a 1x1 texture whose every source is ZERO (0 in the
/// header's source fields) over the driver's zero page, through a
/// nearest sampler. So reading a null descriptor gives zeros, as
/// robustness 2's nullDescriptor asks. Put first, at device creation.
pub const NULL: u32 = 0;

pub(crate) fn put_null_descriptors(dev: &mut Device) {
    let _held = dev.lock.hold();
    let zero = dev.scratch.1 + ZERO_AT;
    let tic = dev.tic.put(&tex::tic_2d_sources(zero, 1, 1, 32, [0; 4]));
    let tsc = dev.tsc.put(&tex::tsc_nearest_clamp());
    debug_assert!(tic == Some(NULL) && tsc == Some(NULL));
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
    let base = format::info(format)?.sampled?;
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
    // A view that may be sampled but whose format the sampler does not
    // speak would read as the null descriptor - zeros - so it says so.
    let mut usage = vk::ImageUsageFlags::SAMPLED;
    let mut next = info.p_next as *const vk::BaseInStructure<'_>;
    while !next.is_null() {
        unsafe {
            if (*next).s_type == vk::StructureType::IMAGE_VIEW_USAGE_CREATE_INFO {
                usage = (*(next as *const vk::ImageViewUsageCreateInfo<'_>)).usage;
            }
            next = (*next).p_next;
        }
    }
    let depth = img.zeta.is_some();
    if usage.contains(vk::ImageUsageFlags::SAMPLED) && depth {
        crate::once(crate::Once::DepthSampling,
                    "vulkan: a view of a depth image that may be sampled - sampling depth is not done \
                     yet, it reads as zeros");
    }
    if usage.contains(vk::ImageUsageFlags::SAMPLED) && sources(info.format, &info.components).is_none()
        && info.view_type == vk::ImageViewType::TYPE_2D && !depth
    {
        log!("vulkan: a view of format {} cannot be sampled here yet - it reads as zeros",
             info.format.as_raw());
    }
    if usage.contains(vk::ImageUsageFlags::SAMPLED) && info.view_type != vk::ImageViewType::TYPE_2D {
        log!("vulkan: a view of type {} - 2D views are sampled here yet, this one reads as zeros",
             info.view_type.as_raw());
    }
    if let Some(src) = sources(info.format, &info.components).filter(|_| info.view_type == vk::ImageViewType::TYPE_2D) {
        if img.gpu % 32 == 0 {
            let words = tex::tic_2d_sources(img.gpu, img.width, img.height, img.pitch, src);
            let _held = dev.lock.hold();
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
                let _held = dev.lock.hold();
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
    if info.anisotropy_enable == vk::TRUE {
        crate::once(crate::Once::Anisotropy,
                    "vulkan: anisotropic filtering is not done yet - such samplers filter linearly");
    }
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
    let held = dev.lock.hold();
    let tsc = dev.tsc.put(&words);
    drop(held);
    let Some(tsc) = tsc else {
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
                let _held = dev.lock.hold();
                dev.tsc.free(sampler.tsc);
            }
        }
        release::<_, Sampler>(s);
    }
}
