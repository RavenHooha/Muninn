//! Images, their views, and samplers.
//!
//! An image of optimal tiling is block-linear - every level, layer and
//! slice where nil puts it (nvpush's `image::Layout`), which is where the
//! texture units, the copy engine and the 3D engine's targets all look
//! for it. 1D, 2D and 3D, any number of levels, array layers, cube
//! compatible, 2D-array compatible 3D images, and block-compressed
//! formats, whose element is a 4x4 block.
//!
//! An image of linear tiling is one 2D level of one layer, pitch-linear:
//! the only linear shape the hardware samples or draws into. A
//! swapchain's images are linear too, at an address and pitch the kernel
//! gives.
//!
//! An image of four samples is a 2D image of optimal tiling and one
//! level, in a format that is drawn into, laid out as the image of its
//! samples (nvpush's `Layout::multisampled`): drawn into with the 3D
//! engine told the sample layout, read a sample at a time through a
//! header that names the layout, copied to another of four samples as a
//! rectangle of samples, and resolved to one sample (`resolve`). Which
//! images may have four is `format::sample_counts`, and that is also
//! what the device says of them.
//!
//! Depth images are block-linear, their pages seen by the card with
//! their format's PTE kind through an alias the kernel makes when memory
//! is bound (nvpush's `depth` says why). A linear colour image drawn
//! beside one is drawn through a block-linear shadow of itself, made the
//! first time it is needed and copied in and out around the pass - NVK's
//! tiled shadow - since a zeta target and a pitch colour target do not
//! go together. A tiled colour image needs none.
//!
//! A render target of optimal tiling in the card's own memory is seen
//! through an alias of a compressible kind when the kernel offers it, and
//! the card then moves less memory drawing and sampling it
//! (design/COMPRESSION.md). Whatever is not as it must be leaves the image
//! as it was before there was compression; the log says which it got.
//!
//! A view that can be sampled holds an entry in the device's texture
//! header pool (TIC), a sampler one in the sampler pool (TSC); a
//! descriptor names the pair by index.

use crate::device::{alias_done, alias_made, card_alias, card_memory, compression, device, requirements2, Device,
                    Memory, ZERO_AT};
use crate::instance::Callbacks;
use crate::{format, handle, log, muninn_gpu, object, op, release};
use ash::vk;
use nvpush::depth::{compressible, BlockLinear, KIND_GENERIC};
use nvpush::gpfifo::tex;
use nvpush::image::{Dim, Layout, TicFormat, View, ViewType, MAX_LEVELS};

/// Row alignment of a linear image: a multiple of the 32 the sampler
/// and copy engine need, wide enough for a colour target too.
const PITCH_ALIGN: u32 = 256;

/// The largest extents images are made in, as the device's limits say.
pub const MAX_2D: u32 = 16384;
pub const MAX_3D: u32 = 2048;
pub const MAX_LAYERS: u32 = 2048;

pub struct Image {
    /// Where the card draws, samples and copies it: for a depth image
    /// whose format has a kind of its own, and any compressed one, the
    /// alias's address.
    pub gpu: u64,
    pub format: vk::Format,
    pub info: format::Info,
    /// Where every level, layer and slice is.
    pub layout: Layout,
    /// The alias this image's binding made, taken back when it goes.
    pub alias: Option<u64>,
    /// A linear colour image's tiled shadow, once it has been drawn
    /// beside a depth image.
    pub shadow: Option<Shadow>,
    /// What it was made for: a view made without its own usage list has
    /// this one (VkImageViewUsageCreateInfo absent).
    pub usage: vk::ImageUsageFlags,
    /// Its number, given when it is made: how the frame capture's trace
    /// names it (capture.rs).
    pub id: u32,
    /// Where the program sees its memory, once bound - the pages behind
    /// `gpu`, for a depth image seen by the card through an alias too.
    /// Zero for a swapchain's image, which the program cannot see.
    pub cpu: u64,
    /// The compression page its memory is asked for in, when it is a
    /// render target that may be compressed; None when it never is.
    pub squeezable: Option<u64>,
    /// Whether it is: the kind `gpu` is seen through is a compressible
    /// one. The 3D engine is told so with each target.
    pub squeezed: bool,
    /// Texture headers the driver made to read its samples for a
    /// resolve, one for each format it has been resolved as: the image
    /// as a 2D array of all its layers. Made when first needed (`cmd`'s
    /// resolve), under the device's lock, and freed with the image.
    pub resolve_headers: alloc::vec::Vec<(vk::Format, u32)>,
}

/// A block-linear copy of a linear colour image, drawn into when a depth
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
    /// swapchain's, at the kernel's pitch.
    pub fn linear(gpu: u64, pitch: u32, width: u32, height: u32, format: vk::Format) -> Option<Image> {
        let info = format::info(format)?;
        let mut layout = Layout::linear(info.el, width, height, PITCH_ALIGN);
        layout.level[0].row_stride = pitch;
        layout.size = pitch as u64 * height as u64;
        layout.array_stride = layout.size;
        let usage = vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::SAMPLED
            | vk::ImageUsageFlags::TRANSFER_SRC | vk::ImageUsageFlags::TRANSFER_DST;
        Some(Image { gpu, format, info, layout, alias: None, shadow: None, usage, id: crate::capture::new_id(), cpu: 0,
                     squeezable: None, squeezed: false, resolve_headers: alloc::vec::Vec::new() })
    }

    /// Samples a pixel: one or four.
    pub fn samples(&self) -> u32 {
        self.layout.samples
    }

    pub fn width(&self) -> u32 {
        self.layout.width
    }

    pub fn height(&self) -> u32 {
        self.layout.height
    }

    /// A linear image's row pitch.
    pub fn pitch(&self) -> u32 {
        self.layout.level[0].row_stride
    }

    pub fn is_depth(&self) -> bool {
        self.info.zeta.is_some()
    }

    /// The image's tiled shadow, made the first time it is asked for:
    /// card memory of its own, block-aligned. None if there is no
    /// memory for it, or the image is not a linear one.
    pub fn shadow(&mut self, dev: &Device) -> Option<Shadow> {
        if !self.layout.linear {
            return None;
        }
        let _held = dev.lock.hold();
        if self.shadow.is_none() {
            let layout = BlockLinear::new(self.width(), self.height(), self.info.el.bytes);
            let (cpu, gpu) = card_memory(layout.size + layout.align as u64)?;
            let gpu = gpu.next_multiple_of(layout.align as u64);
            log!("vulkan: a linear {}x{} image of format {} drawn beside a depth image - through a tiled \
                  shadow at {:#x}, {} bytes", self.width(), self.height(), self.format.as_raw(), gpu, layout.size);
            self.shadow = Some(Shadow { gpu, layout, given: cpu });
        }
        self.shadow
    }
}

/// The image a create info describes, or why not.
fn shape(info: &vk::ImageCreateInfo<'_>) -> Result<Image, &'static str> {
    let f = format::info(info.format).ok_or("its format is not one made here")?;
    // One sample, or four where `format::sample_counts` says so - the
    // same answer vkGetPhysicalDeviceImageFormatProperties gives.
    let samples = match info.samples {
        vk::SampleCountFlags::TYPE_1 => 1,
        vk::SampleCountFlags::TYPE_4 => 4,
        _ => return Err("a sample count other than one or four"),
    };
    if !format::sample_counts(info.format, info.image_type, info.tiling, info.usage, info.flags).contains(info.samples) {
        return Err("four samples are for a 2D image of optimal tiling that is drawn into, not a cube or a storage \
                    image");
    }
    if samples > 1 && info.mip_levels != 1 {
        return Err("a multisampled image has one level");
    }
    if info.flags.intersects(vk::ImageCreateFlags::SPARSE_BINDING | vk::ImageCreateFlags::SPARSE_RESIDENCY
                                 | vk::ImageCreateFlags::SPARSE_ALIASED) {
        return Err("sparse images are not made here");
    }
    let vk::Extent3D { width, height, depth } = info.extent;
    let (levels, layers) = (info.mip_levels, info.array_layers);
    if width == 0 || height == 0 || depth == 0 || levels == 0 || layers == 0 {
        return Err("an extent, level count or layer count of zero");
    }
    let dim = match info.image_type {
        vk::ImageType::TYPE_1D if height == 1 && depth == 1 => Dim::One,
        vk::ImageType::TYPE_2D if depth == 1 => Dim::Two,
        vk::ImageType::TYPE_3D if layers == 1 => Dim::Three,
        _ => return Err("an image type and extent that disagree"),
    };
    let max = if dim == Dim::Three { MAX_3D } else { MAX_2D };
    let longest = width.max(height).max(depth);
    if width > max || height > max || depth > max || layers > MAX_LAYERS
        || levels > 32 - longest.leading_zeros() || levels as usize > MAX_LEVELS
    {
        return Err("an extent, level count or layer count past the limits");
    }
    if info.usage.contains(vk::ImageUsageFlags::STORAGE) && info.tiling == vk::ImageTiling::LINEAR {
        return Err("a storage image is block-linear only here");
    }
    if info.flags.contains(vk::ImageCreateFlags::CUBE_COMPATIBLE) && (dim != Dim::Two || layers % 6 != 0) {
        return Err("a cube-compatible image that is not 2D with a multiple of six layers");
    }
    let layout = if info.tiling == vk::ImageTiling::LINEAR {
        if f.zeta.is_some() {
            return Err("depth is block-linear only");
        }
        if f.compressed() {
            return Err("a compressed format is not sampled from linear memory here");
        }
        if dim != Dim::Two || levels != 1 || layers != 1 {
            return Err("a linear image is one 2D level of one layer");
        }
        Layout::linear(f.el, width, height, PITCH_ALIGN)
    } else {
        if !f.tileable() {
            return Err("a format whose element is not a power of two cannot be tiled");
        }
        // Slices of a 3D image viewed or drawn as 2D get tiles one slice
        // deep (nil's IMAGE_USAGE_2D_VIEW_BIT).
        let view_2d = info.flags.intersects(vk::ImageCreateFlags::TYPE_2D_ARRAY_COMPATIBLE
                                                | vk::ImageCreateFlags::TYPE_2D_VIEW_COMPATIBLE_EXT);
        if samples > 1 {
            Layout::multisampled(f.el, width, height, layers, samples).ok_or("a layout of that many samples")?
        } else {
            Layout::tiled(dim, f.el, width, height, depth, layers, levels, view_2d)
        }
    };
    let squeezable = compression()
        .filter(|c| c.groups >> group(info, &f) & 1 != 0 && may_squeeze(info, &f, &layout, c.page)).map(|c| c.page);
    Ok(Image { gpu: 0, format: info.format, info: f, layout, alias: None, shadow: None, usage: info.usage, id: 0,
               cpu: 0, squeezable, squeezed: false, resolve_headers: alloc::vec::Vec::new() })
}

/// What an image is drawn into through.
const TARGET_USES: vk::ImageUsageFlags = vk::ImageUsageFlags::from_raw(
    vk::ImageUsageFlags::COLOR_ATTACHMENT.as_raw() | vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT.as_raw());

/// Which of the kernel's groups of render targets an image is in, the
/// first that fits (`gpu compress on <group>`): 3D; with layers, cubes
/// included; depth; stored to by shaders as well; only drawn into.
fn group(info: &vk::ImageCreateInfo<'_>, f: &format::Info) -> u32 {
    if info.image_type == vk::ImageType::TYPE_3D {
        0
    } else if info.array_layers > 1 {
        1
    } else if f.zeta.is_some() {
        2
    } else if info.usage.contains(vk::ImageUsageFlags::STORAGE) {
        3
    } else {
        4
    }
}

/// Whether an image may be compressed: one of optimal tiling that is
/// drawn into, as NVK chooses (`nvk_image_can_compress`; it takes storage
/// images too, this does not), and
///
/// - not one the program says shares its memory with another
///   (`VK_IMAGE_CREATE_ALIAS_BIT`): two images made alike may then be read
///   through each other, and only one kind can be the right one;
/// - at least one compression page: it is given whole ones, and rounding
///   a small one up would cost more memory than it saves traffic.
fn may_squeeze(info: &vk::ImageCreateInfo<'_>, f: &format::Info, layout: &Layout, page: u64) -> bool {
    let depth = f.zeta.is_some();
    info.usage.intersects(TARGET_USES) && !layout.linear && (depth || f.target.is_some())
        && !info.flags.contains(vk::ImageCreateFlags::ALIAS) && layout.size >= page
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCreateImage(
    _d: vk::Device, info: *const vk::ImageCreateInfo<'_>, _: *const Callbacks, out: *mut vk::Image,
) -> vk::Result {
    let info = unsafe { &*info };
    match shape(info) {
        Ok(image) => {
            unsafe { *out = handle(Image { id: crate::capture::new_id(), ..image }) };
            vk::Result::SUCCESS
        }
        Err(why) => {
            log!("vulkan: an image of format {}, type {}, {}x{}x{}, {} levels, {} layers, {} samples, tiling {}, \
                  flags {:#x}, usage {:#x} - not made: {why}", info.format.as_raw(), info.image_type.as_raw(),
                 info.extent.width, info.extent.height, info.extent.depth, info.mip_levels, info.array_layers,
                 info.samples.as_raw(), info.tiling.as_raw(), info.flags.as_raw(), info.usage.as_raw());
            vk::Result::ERROR_FORMAT_NOT_SUPPORTED
        }
    }
}

/// Any memory type; a depth image with a kind of its own aligned to the
/// 64 KiB its alias needs when the memory is the card's - the alias is
/// mapped in 64 KiB pages. One that may be compressed has whole
/// compression pages to itself, so that nothing else in the same
/// allocation is on a page seen through its kind.
fn image_requirements(image: &Image) -> vk::MemoryRequirements {
    let l = &image.layout;
    let zeta = image.info.zeta.is_some_and(|z| z.kind != KIND_GENERIC);
    let alignment = if zeta { (l.align as u64).max(0x1_0000) } else { l.align as u64 };
    let (size, alignment) = match image.squeezable {
        Some(page) => (l.size.next_multiple_of(page), alignment.max(page)),
        None => (l.size.max(1), alignment),
    };
    vk::MemoryRequirements { size, alignment,
                             memory_type_bits: crate::instance::all_memory_types() }
}

/// An image goes: its alias and its shadow with it - each waits, in the
/// kernel, for the card to finish what was submitted - and the headers a
/// resolve read it through.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkDestroyImage(d: vk::Device, i: vk::Image, _: *const Callbacks) {
    unsafe {
        if let Some(image) = object::<_, Image>(i) {
            crate::capture::forget(image);
            if let Some(at) = image.alias.take() {
                alias_done(at, image.id);
            }
            if let Some(s) = image.shadow.take() {
                muninn_gpu(op::FREE, s.given, 0);
            }
            if let (false, Some(dev)) = (image.resolve_headers.is_empty(), device(d)) {
                let _held = dev.lock.hold();
                for (_, tic) in image.resolve_headers.drain(..) {
                    dev.tic.free(tic);
                }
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
        let r = match (*info).p_create_info.as_ref().map(shape) {
            Some(Ok(image)) => image_requirements(&image),
            _ => vk::MemoryRequirements::default(),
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
                // The card's own memory has no program view: 0, which the
                // frame capture reads as "copy it out through the card".
                image.cpu = if mem.vram { 0 } else { mem.cpu + offset };
                if let Some(old) = image.alias.take() {
                    alias_done(old, image.id);
                }
                let squeezed = squeeze(image, mem, offset);
                image.squeezed = squeezed.is_ok();
                if image.usage.intersects(TARGET_USES) {
                    say_kind(image, squeezed);
                }
                if let Ok((at, _)) = squeezed {
                    image.gpu = at;
                    image.alias = Some(at);
                    alias_made(at, mem.given, image.id);
                    return vk::Result::SUCCESS;
                }
                // A depth format with a kind of its own is drawn and
                // sampled through the same pages seen with that kind, as
                // NVK binds it.
                if let Some(z) = image.info.zeta.filter(|z| z.kind != KIND_GENERIC) {
                    let alias = if mem.vram {
                        crate::device::vram_alias(mem.gpu + offset, image.layout.size, z.kind)
                    } else {
                        card_alias(mem.cpu + offset, image.layout.size, z.kind)
                    };
                    match alias {
                        Some(at) => {
                            image.gpu = at;
                            image.alias = Some(at);
                            alias_made(at, mem.given, image.id);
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

/// A compressed view of the image's memory: its card address and kind.
/// Or why there is none, and the image is seen as it always was.
fn squeeze(image: &Image, mem: &Memory, offset: u64) -> Result<(u64, u8), &'static str> {
    if compression().is_none() {
        return Err("compression is off");
    }
    let page = image.squeezable.ok_or("not a kind of image that is compressed")?;
    if !mem.vram {
        return Err("its memory is the system's");
    }
    // The program would read compressed bytes through its own view.
    if mem.cpu != 0 {
        return Err("the program sees its memory");
    }
    if offset % page != 0 {
        return Err("it does not start on a compression page");
    }
    let plain = image.info.zeta.map_or(KIND_GENERIC, |z| z.kind);
    let plc = compression().is_some_and(|c| c.plc);
    let kind = compressible(plain, image.is_depth(), plc).ok_or("its kind has no compressible form")?;
    crate::device::vram_alias(mem.gpu + offset, image.layout.size.next_multiple_of(page), kind)
        .map(|at| (at, kind)).ok_or("the kernel would not")
}

/// One line a render target, when it is bound: what kind it is seen
/// through, and why it is not compressed if it is not.
fn say_kind(image: &Image, squeezed: Result<(u64, u8), &'static str>) {
    let plain = image.info.zeta.map_or(KIND_GENERIC, |z| z.kind);
    let (kind, how, why) = match squeezed {
        Ok((_, kind)) => (kind, "compressed", ""),
        Err(why) => (plain, "not compressed: ", why),
    };
    log!("vulkan: target I{} format {} {}x{}, {} KiB: kind {kind:#x}, {how}{why}", image.id, image.format.as_raw(),
         image.width(), image.height(), image.layout.size >> 10);
}

/// Where a subresource is. For a linear image the layout a program
/// writes through a mapping; for a tiled one the level and layer's
/// offset and extent in bytes, the row stride of its tiles, the layer
/// stride and a 3D level's slice stride - which Vulkan leaves undefined
/// for optimal tiling, and which say nothing a program could use to
/// address texels.
fn subresource_layout(image: &Image, sub: &vk::ImageSubresource) -> vk::SubresourceLayout {
    let l = &image.layout;
    let level = sub.mip_level.min(l.levels - 1);
    let layer = sub.array_layer.min(l.layers - 1);
    let offset = l.level_layer_offset(level, layer);
    let size = l.level_layer_size(level);
    let depth_pitch = if l.linear { size } else { l.depth_stride(level) };
    vk::SubresourceLayout {
        offset, size, row_pitch: l.level[level as usize].row_stride as u64, array_pitch: l.array_stride,
        depth_pitch,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkGetImageSubresourceLayout(
    _d: vk::Device, i: vk::Image, sub: *const vk::ImageSubresource, out: *mut vk::SubresourceLayout,
) {
    unsafe {
        if let (Some(image), Some(sub)) = (object::<_, Image>(i), sub.as_ref()) {
            *out = subresource_layout(image, sub);
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkGetImageSubresourceLayout2KHR(
    _d: vk::Device, i: vk::Image, sub: *const vk::ImageSubresource2KHR<'_>,
    out: *mut vk::SubresourceLayout2KHR<'_>,
) {
    unsafe {
        if let (Some(image), Some(sub)) = (object::<_, Image>(i), sub.as_ref()) {
            (*out).subresource_layout = subresource_layout(image, &sub.image_subresource);
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkGetDeviceImageSubresourceLayoutKHR(
    _d: vk::Device, info: *const vk::DeviceImageSubresourceInfoKHR<'_>,
    out: *mut vk::SubresourceLayout2KHR<'_>,
) {
    unsafe {
        let i = &*info;
        if let (Some(Ok(image)), Some(sub)) = (i.p_create_info.as_ref().map(shape), i.p_subresource.as_ref()) {
            (*out).subresource_layout = subresource_layout(&image, &sub.image_subresource);
        }
    }
}

// ---- the pools ------------------------------------------------------------

/// Entries in the texture header pool, 32 bytes each: sixteen thousand,
/// since sampled views, storage views (a view both sampled and storage
/// takes two) and every texel buffer view share it, and DXVK makes a
/// texel buffer view for every structured buffer view
/// (useTypedForStructured, with minStorageBufferOffsetAlignment 16). A
/// header index has twenty bits in a handle.
pub const POOL_ENTRIES: u32 = 16384;
/// Entries in the sampler pool: a sampler's index has twelve bits in a
/// combined handle (`tic | tsc << 20`), so 4096.
pub const SAMPLER_ENTRIES: u32 = 4096;

/// One pool's memory and which entries are taken.
pub struct Pool {
    pub mem: (u64, u64),
    taken: alloc::vec::Vec<u64>,
}

impl Pool {
    pub fn new(mem: (u64, u64), entries: u32) -> Pool {
        Pool { mem, taken: alloc::vec![0; entries as usize / 64] }
    }

    /// Entries it holds.
    pub fn entries(&self) -> u32 {
        self.taken.len() as u32 * 64
    }

    /// An entry, written: its index. The device's lock must be held.
    pub fn put(&mut self, words: &[u32; 8]) -> Option<u32> {
        let k = self.taken.iter().position(|w| *w != u64::MAX)?;
        let i = k as u32 * 64 + self.taken[k].trailing_ones();
        self.taken[i as usize / 64] |= 1 << (i % 64);
        let at = self.mem.0 + i as u64 * 32;
        for (k, w) in words.iter().enumerate() {
            unsafe { core::ptr::write_volatile((at as *mut u32).add(k), *w) };
        }
        Some(i)
    }

    pub fn free(&mut self, i: u32) {
        if i < self.entries() {
            self.taken[i as usize / 64] &= !(1 << (i % 64));
        }
    }
}

/// Entry 0 of both pools is the null descriptor: a descriptor word of
/// zero - a set's memory as allocated, or a binding written with no
/// view, image or buffer view - names nil's null header (nvpush's
/// `null_tic`): every source ZERO and no level in view, so a sample, a
/// fetch or a surface load reads zeros and a surface store or atomic
/// writes nothing, as robustness 2's nullDescriptor asks - through a
/// nearest sampler. Put first, at device creation. (Before storage
/// images it was a 1x1 texture over the zero page, which a store through
/// a null storage descriptor would have written.)
pub const NULL: u32 = 0;

pub(crate) fn put_null_descriptors(dev: &mut Device) {
    let _held = dev.lock.hold();
    let zero = dev.scratch.1 + ZERO_AT;
    let header = nvpush::image::null_tic(zero).unwrap_or_else(|| {
        log!("vulkan: the zero page at {zero:#x} is off a 512-byte boundary - the null descriptor is a 1x1 \
              texture there, which a store through a null storage descriptor would write");
        tex::tic_2d_sources(zero, 1, 1, 32, [0; 4])
    });
    let tic = dev.tic.put(&header);
    let tsc = dev.tsc.put(&tex::tsc_nearest_clamp());
    debug_assert!(tic == Some(NULL) && tsc == Some(NULL));
}

// ---- views ----------------------------------------------------------------

/// A view of an image: the image, the part of it the view sees, and the
/// texture header entry it is sampled through, when it can be.
pub struct ImageView {
    pub image: *mut Image,
    pub tic: Option<u32>,
    /// The texture header a storage descriptor names, for a view made
    /// with STORAGE use (`storage_header`).
    pub storage: Option<u32>,
    device: *mut Device,
    /// The view's format - an image made MUTABLE_FORMAT may be seen as
    /// another of the same element size (sRGB and UNORM of one image).
    pub format: vk::Format,
    /// Its first level, and its first layer - for a 2D view of a 3D
    /// image, its first slice: where an attachment of it is drawn.
    pub level: u32,
    pub layer: u32,
    /// How many layers (or slices) from `layer` it has: as many as a
    /// layered pass drawing into it may draw into.
    pub layers: u32,
}

/// A view's component mapping applied over its format's own sources:
/// IDENTITY keeps the format's, R/G/B/A take the format's source for
/// that component, ZERO is IN_ZERO and ONE the format's kind of one.
fn swizzled(f: &TicFormat, integer: bool, c: &vk::ComponentMapping) -> TicFormat {
    let one = if integer { 6 } else { 7 };
    let pick = |s: vk::ComponentSwizzle, own: usize| match s {
        vk::ComponentSwizzle::IDENTITY => f.sources[own],
        vk::ComponentSwizzle::ZERO => 0,
        vk::ComponentSwizzle::ONE => one,
        vk::ComponentSwizzle::R => f.sources[0],
        vk::ComponentSwizzle::G => f.sources[1],
        vk::ComponentSwizzle::B => f.sources[2],
        _ => f.sources[3],
    };
    TicFormat { sources: [pick(c.r, 0), pick(c.g, 1), pick(c.b, 2), pick(c.a, 3)], ..*f }
}

/// The texture header for a view, or why there is none.
fn view_header(img: &Image, info: &vk::ImageViewCreateInfo<'_>, level: u32, levels: u32, layer: u32,
               layers: u32) -> Result<[u32; 8], &'static str> {
    let vf = format::info(info.format).ok_or("its format is not one sampled here")?;
    if vf.el != img.info.el {
        return Err("its format's element differs from the image's");
    }
    let aspect = info.subresource_range.aspect_mask;
    let stencil = img.is_depth() && aspect == vk::ImageAspectFlags::STENCIL;
    let base = if stencil {
        img.info.stencil_tic.ok_or("the image has no stencil")?
    } else if img.is_depth() {
        img.info.tic.ok_or("the image's depth cannot be sampled")?
    } else {
        vf.tic.ok_or("its format cannot be sampled")?
    };
    let f = swizzled(&base, vf.integer || stencil, &info.components);
    let ty = match info.view_type {
        vk::ImageViewType::TYPE_1D => ViewType::One,
        vk::ImageViewType::TYPE_2D => ViewType::Two,
        vk::ImageViewType::TYPE_3D => ViewType::Three,
        vk::ImageViewType::CUBE => ViewType::Cube,
        vk::ImageViewType::TYPE_1D_ARRAY => ViewType::OneArray,
        vk::ImageViewType::TYPE_2D_ARRAY => ViewType::TwoArray,
        vk::ImageViewType::CUBE_ARRAY => ViewType::CubeArray,
        _ => return Err("its view type is not one there is"),
    };
    let l = &img.layout;
    // A 2D view of a 3D image: one level of it as a 2D array of its
    // slices (nil's image_3d_view_as_2d_array).
    if l.dim == Dim::Three && ty != ViewType::Three {
        let (array, offset) = l.level_as_2d_array(level)
            .ok_or("a 2D view of a 3D image made without 2D_ARRAY_COMPATIBLE")?;
        let v = View { ty, base_level: 0, levels: 1, base_layer: layer, layers, min_lod: 0.0 };
        return nvpush::image::tic(&array, img.gpu + offset, &f, &v).ok_or("the header cannot say it");
    }
    let v = View { ty, base_level: level, levels, base_layer: layer, layers, min_lod: level as f32 };
    nvpush::image::tic(l, img.gpu, &f, &v).ok_or("the header cannot say it")
}

/// The texture header the surface instructions (SULD, SUST, SUATOM)
/// read and write a storage view through - the view's own format with
/// its own sources (a storage view's swizzle must be identity), as NVK's
/// nvk_image_view_init makes it for NIL_VIEW_ACCESS_STORAGE:
///
/// - a cube or cube array is the 2D array of its faces (the surface
///   instructions have no cube shape; SPIR-V's face index is the layer);
/// - a 3D view is its one level alone, as an image of one level
///   (`Layout::single_level`) - the level the surface unit addresses;
/// - a 2D view of a 3D image is that level's slices as a 2D array, as
///   for sampling;
/// - anything else is the sampled header's shape: the image's whole mip
///   chain with the view's levels as RES_VIEW_MIN/MAX, which the surface
///   unit honours (nil fills it the same for both), so the array stride
///   stays the image's.
fn storage_header(img: &Image, info: &vk::ImageViewCreateInfo<'_>, level: u32, layer: u32,
                  layers: u32) -> Result<[u32; 8], &'static str> {
    if !format::storage(info.format) {
        return Err("its format is not one written as a storage image here");
    }
    let vf = format::info(info.format).ok_or("its format is not one made here")?;
    if vf.el != img.info.el {
        return Err("its format's element differs from the image's");
    }
    if img.layout.linear {
        return Err("a storage view of a linear image is not made here");
    }
    if img.samples() != 1 {
        return Err("a storage view of a multisampled image is not made here");
    }
    let f = vf.tic.ok_or("its format has no texture header")?;
    let l = &img.layout;
    let ty = match info.view_type {
        vk::ImageViewType::TYPE_1D => ViewType::One,
        vk::ImageViewType::TYPE_2D => ViewType::Two,
        vk::ImageViewType::TYPE_3D => ViewType::Three,
        vk::ImageViewType::TYPE_1D_ARRAY => ViewType::OneArray,
        vk::ImageViewType::TYPE_2D_ARRAY | vk::ImageViewType::CUBE | vk::ImageViewType::CUBE_ARRAY => ViewType::TwoArray,
        _ => return Err("its view type is not one there is"),
    };
    if l.dim == Dim::Three && ty == ViewType::Three {
        let (one, offset) = l.single_level(level).ok_or("a 3D level that cannot stand alone")?;
        let v = View { ty, base_level: 0, levels: 1, base_layer: 0, layers: 1, min_lod: 0.0 };
        return nvpush::image::tic(&one, img.gpu + offset, &f, &v).ok_or("the header cannot say it");
    }
    if l.dim == Dim::Three {
        let (array, offset) = l.level_as_2d_array(level)
            .ok_or("a 2D view of a 3D image made without 2D_ARRAY_COMPATIBLE")?;
        let v = View { ty, base_level: 0, levels: 1, base_layer: layer, layers, min_lod: 0.0 };
        return nvpush::image::tic(&array, img.gpu + offset, &f, &v).ok_or("the header cannot say it");
    }
    // One level: the surface instructions take no level, and Vulkan's
    // storage views have one.
    let v = View { ty, base_level: level, levels: 1, base_layer: layer, layers, min_lod: level as f32 };
    nvpush::image::tic(l, img.gpu, &f, &v).ok_or("the header cannot say it")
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
    let mut usage = img.usage;
    let mut explicit = false;
    let mut next = info.p_next as *const vk::BaseInStructure<'_>;
    while !next.is_null() {
        unsafe {
            if (*next).s_type == vk::StructureType::IMAGE_VIEW_USAGE_CREATE_INFO {
                usage = (*(next as *const vk::ImageViewUsageCreateInfo<'_>)).usage;
                explicit = true;
            }
            next = (*next).p_next;
        }
    }
    let r = &info.subresource_range;
    let l = &img.layout;
    let level = r.base_mip_level.min(l.levels - 1);
    let levels = if r.level_count == vk::REMAINING_MIP_LEVELS { l.levels - level } else { r.level_count };
    // A 2D view of a 3D image counts slices of its level as layers.
    let available = if l.dim == Dim::Three && info.view_type != vk::ImageViewType::TYPE_3D {
        l.level_extent(level).2
    } else {
        l.layers
    };
    let layer = r.base_array_layer;
    let layers = if r.layer_count == vk::REMAINING_ARRAY_LAYERS {
        available.saturating_sub(layer)
    } else {
        r.layer_count
    };
    let mut tic = None;
    if usage.intersects(vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::INPUT_ATTACHMENT) {
        match view_header(img, info, level, levels, layer, layers) {
            Ok(words) => {
                let _held = dev.lock.hold();
                tic = dev.tic.put(&words);
                if tic.is_none() {
                    log!("vulkan: the texture header pool is full ({POOL_ENTRIES})");
                    return vk::Result::ERROR_OUT_OF_DEVICE_MEMORY;
                }
            }
            Err(why) => {
                log!("vulkan: a view of type {} and format {} of an image of format {} cannot be sampled - {why}",
                     info.view_type.as_raw(), info.format.as_raw(), img.format.as_raw());
                return vk::Result::ERROR_FORMAT_NOT_SUPPORTED;
            }
        }
    }
    let mut storage = None;
    if usage.contains(vk::ImageUsageFlags::STORAGE) {
        let words = match storage_header(img, info, level, layer, layers) {
            Ok(words) => Some(words),
            // A use inherited from the image - an image made for storage
            // in one format and viewed for sampling in another (MUTABLE,
            // EXTENDED_USAGE) - is not one the view was asked for: it
            // gets no storage header, and a storage descriptor of it
            // would be the null one.
            Err(_) if !explicit => None,
            Err(why) => {
                log!("vulkan: a view of type {} and format {} of an image of format {} cannot be a storage image \
                      - {why}", info.view_type.as_raw(), info.format.as_raw(), img.format.as_raw());
                let _held = dev.lock.hold();
                if let Some(i) = tic {
                    dev.tic.free(i);
                }
                return vk::Result::ERROR_FORMAT_NOT_SUPPORTED;
            }
        };
        let _held = dev.lock.hold();
        storage = words.and_then(|w| dev.tic.put(&w));
        if words.is_some() && storage.is_none() {
            if let Some(i) = tic {
                dev.tic.free(i);
            }
            log!("vulkan: the texture header pool is full ({POOL_ENTRIES})");
            return vk::Result::ERROR_OUT_OF_DEVICE_MEMORY;
        }
        if let Some(s) = storage {
            crate::capture::storage_view(s, image);
        }
    }
    unsafe {
        *out = handle(ImageView { image, tic, storage, device: dev, format: info.format, level, layer,
                                  layers: layers.max(1) });
    }
    vk::Result::SUCCESS
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkDestroyImageView(_d: vk::Device, v: vk::ImageView, _: *const Callbacks) {
    unsafe {
        if let Some(view) = object::<_, ImageView>(v) {
            if let Some(dev) = view.device.as_mut() {
                let _held = dev.lock.hold();
                if let Some(s) = view.storage {
                    crate::capture::storage_view_gone(s);
                }
                for i in [view.tic, view.storage].into_iter().flatten() {
                    dev.tic.free(i);
                }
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

/// A sampler: filters, mip filter, LOD bias and clamps, address modes,
/// anisotropy, depth comparison, unnormalized coordinates and the
/// standard border colours - every field of the sampler header NVK sets
/// (nvpush's `tex::tsc`).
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
        compare: (info.compare_enable == vk::TRUE).then_some(info.compare_op.as_raw() as u32),
        anisotropy: (info.anisotropy_enable == vk::TRUE).then_some(info.max_anisotropy),
        unnormalized: info.unnormalized_coordinates == vk::TRUE,
        seamless: true,
    });
    let held = dev.lock.hold();
    let tsc = dev.tsc.put(&words);
    drop(held);
    let Some(tsc) = tsc else {
        log!("vulkan: the sampler pool is full ({SAMPLER_ENTRIES})");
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

// ---- buffer views -------------------------------------------------------------

/// A texel buffer view: the texture header that names its elements
/// (nvpush's `buffer_tic`), which a uniform texel buffer descriptor and a
/// storage texel buffer descriptor both hold the index of - TLD reads it,
/// the surface instructions read, write and do atomics through it. One
/// header for both uses, as NVK makes it on Maxwell and later.
pub struct BufferView {
    pub tic: u32,
    device: *mut Device,
}

/// The header for a view of `info`, or why there is none: its format a
/// texel buffer format (`format::features`' buffer column), the range in
/// whole elements, at most maxTexelBufferElements of them.
fn buffer_view_header(info: &vk::BufferViewCreateInfo<'_>) -> Result<[u32; 8], &'static str> {
    use vk::FormatFeatureFlags2 as F;
    let (_, _, features) = format::features(info.format);
    if !features.intersects(F::UNIFORM_TEXEL_BUFFER | F::STORAGE_TEXEL_BUFFER) {
        return Err("its format is not a texel buffer format here");
    }
    let f = format::info(info.format).and_then(|i| i.tic.map(|t| (i.el.bytes, t)));
    let (bytes, tic) = f.ok_or("its format has no texture header")?;
    let buf = unsafe { object::<_, crate::device::Buffer>(info.buffer) }.ok_or("no buffer")?;
    if buf.gpu == 0 {
        return Err("its buffer has no memory bound");
    }
    if info.offset >= buf.size {
        return Err("its offset is past the buffer");
    }
    // Single-texel alignment (the device reports it): the element's
    // size, a three-component format's component, at most sixteen.
    let align = if bytes % 3 == 0 { bytes / 3 } else { bytes.min(16) };
    if (buf.gpu + info.offset) % align as u64 != 0 {
        return Err("its offset is not a multiple of its element's alignment");
    }
    let range = if info.range == vk::WHOLE_SIZE { buf.size - info.offset } else { info.range };
    let elements = range / bytes as u64;
    if elements == 0 || elements > MAX_TEXEL_ELEMENTS || info.offset + range > buf.size {
        return Err("its range is empty, past the buffer, or more elements than the limit");
    }
    nvpush::image::buffer_tic(buf.gpu + info.offset, &tic, elements).ok_or("the header cannot say it")
}

/// maxTexelBufferElements, as the device reports it.
pub const MAX_TEXEL_ELEMENTS: u64 = 1 << 27;

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCreateBufferView(
    d: vk::Device, info: *const vk::BufferViewCreateInfo<'_>, _: *const Callbacks, out: *mut vk::BufferView,
) -> vk::Result {
    let info = unsafe { &*info };
    let Some(dev) = (unsafe { device(d) }) else { return vk::Result::ERROR_DEVICE_LOST };
    // A VkBufferUsageFlags2CreateInfoKHR in the chain (DXVK sends one)
    // narrows the uses; the header is the same for both, so it changes
    // nothing here.
    let words = match buffer_view_header(info) {
        Ok(words) => words,
        Err(why) => {
            log!("vulkan: a buffer view of format {} at {} for {} bytes - not made: {why}",
                 info.format.as_raw(), info.offset, info.range);
            return vk::Result::ERROR_FORMAT_NOT_SUPPORTED;
        }
    };
    let _held = dev.lock.hold();
    let Some(tic) = dev.tic.put(&words) else {
        log!("vulkan: the texture header pool is full ({POOL_ENTRIES})");
        return vk::Result::ERROR_OUT_OF_DEVICE_MEMORY;
    };
    unsafe { *out = handle(BufferView { tic, device: dev }) };
    vk::Result::SUCCESS
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkDestroyBufferView(_d: vk::Device, v: vk::BufferView, _: *const Callbacks) {
    unsafe {
        if let Some(view) = object::<_, BufferView>(v) {
            if let Some(dev) = view.device.as_mut() {
                let _held = dev.lock.hold();
                dev.tic.free(view.tic);
            }
        }
        release::<_, BufferView>(v);
    }
}

/// No image here is sparse (none can be made so), and a non-sparse
/// image has no sparse requirements.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkGetImageSparseMemoryRequirements(
    _d: vk::Device, _i: vk::Image, count: *mut u32, _out: *mut vk::SparseImageMemoryRequirements,
) {
    unsafe {
        if !count.is_null() {
            *count = 0;
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkGetImageSparseMemoryRequirements2(
    _d: vk::Device, _info: *const vk::ImageSparseMemoryRequirementsInfo2<'_>, count: *mut u32,
    _out: *mut vk::SparseImageMemoryRequirements2<'_>,
) {
    unsafe {
        if !count.is_null() {
            *count = 0;
        }
    }
}
