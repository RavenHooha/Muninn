//! Resolves: an image of four samples a pixel made into one of one.
//!
//! ## Colour
//!
//! The 3D engine draws the destination, one triangle over the rectangle,
//! with a pixel shader of the driver's own that fetches the source
//! pixel's samples by number - all four and their mean (Vulkan's
//! AVERAGE), or sample zero alone (SAMPLE_ZERO, and any resolve of an
//! integer format, which has no mean). That is how NVK resolves on this
//! card: Mesa's vk_meta_resolve draws a rectangle whose shader is a
//! `txf_ms` for each sample. The other way the references show is
//! nouveau's nvc0, which hands the multisampled surface to the 2D engine
//! (or to the sampler) as a surface twice the size and lets a bilinear
//! filter at the centre of each 2x2 do the averaging. This driver has no
//! 2D engine object on its channel, and a filter's mean is the sampler's
//! arithmetic where a shader's is exact and the same for every format;
//! and fetching a sample by number is something the driver must do right
//! for programs anyway - DXVK's own resolve and presenter shaders are
//! exactly that - so one mechanism, proved once, serves both.
//!
//! The shaders are GLSL in `userland/vulkan/shaders`, compiled to SPIR-V
//! by glslang and to the card's code by the driver's own compiler the
//! first time a device resolves. The source is read through a texture
//! header the driver makes for it (the image as a 2D array of all its
//! layers, in the format it is resolved as, so an sRGB one is averaged
//! as light), kept with the image. The draw is a draw like any other,
//! through the command buffer's shadow of the engine's state: what it
//! changes, the next draw of the program's sends again.
//!
//! ## Depth and stencil
//!
//! Sample zero of each pixel, which is the one mode a depth or stencil
//! resolve has here - and no arithmetic at all: nil lays the four samples
//! of pixel (x, y) at (2x, 2y), (2x + 1, 2y), (2x, 2y + 1), (2x + 1,
//! 2y + 1) of the image of samples, so sample zero is every other element
//! of every other row. The copy engine takes them in two copies: the
//! rectangle's left columns out of the block-linear source into linear
//! memory of the command buffer's own, each source element two samples
//! wide and the first of the two kept (its component remapping, as NVK
//! uses it to copy one aspect of a depth-stencil image); then every other
//! row of that memory - the source pitch doubled - into the destination,
//! both aspects, or one with the other left as it was. The bits arrive
//! as they were written, whatever the format. (Drawing it instead would
//! need the pixel shader to write the stencil, which the hardware does
//! not offer NVK either - NAK: "EXT_shader_stencil_export not supported"
//! - and Mesa's fallback is a draw for each stencil bit.)

use super::*;
use nvpush::image::{View, ViewType};

static VERT: &[u8] = include_bytes!("../../shaders/resolve.vert.spv");
static AVERAGE: &[u8] = include_bytes!("../../shaders/resolve_average.frag.spv");
static ZERO: &[u8] = include_bytes!("../../shaders/resolve_zero.frag.spv");

/// The bytes of the constant buffer a resolve's pixel shader reads: the
/// source's descriptor word at 0, the offset and layer from `WHERE_AT`.
const SET_BYTES: u32 = 256;
const WHERE_AT: u16 = 16;

/// One of the driver's own shaders, where the card fetches it.
#[derive(Clone, Copy)]
struct Program {
    va: u64,
    registers: u32,
    prefetch: u32,
}

/// The driver's own shaders for a resolve, compiled the first time a
/// device needs them: the triangle's vertex shader, the mean and sample
/// zero. `tried` without them: the compiler or the code memory refused,
/// said once, and no colour resolve is done.
#[derive(Default)]
pub struct Programs {
    tried: bool,
    made: Option<[Program; 3]>,
}

/// Where the driver's own shaders find what they read: the source image
/// (set 0, binding 0) a word of constant buffer 1, the block of offset
/// and layer (binding 1) sixteen bytes into the same buffer.
fn bind(set: u32, binding: u32, kind: shader::Kind) -> Option<(u8, u16)> {
    match (set, binding, kind) {
        (0, 0, shader::Kind::Texture) => Some((1, 0)),
        (0, 1, shader::Kind::Uniform) => Some((1, WHERE_AT)),
        _ => None,
    }
}

fn programs(dev: &mut Device) -> Option<[Program; 3]> {
    if dev.resolve.tried {
        return dev.resolve.made;
    }
    let mut made = [Program { va: 0, registers: 0, prefetch: 0 }; 3];
    let stages = [(VERT, vk::ShaderStageFlags::VERTEX), (AVERAGE, vk::ShaderStageFlags::FRAGMENT),
                  (ZERO, vk::ShaderStageFlags::FRAGMENT)];
    let mut all = true;
    for (k, (spirv, stage)) in stages.into_iter().enumerate() {
        match crate::pipeline::compile_own(dev, spirv, &bind, stage) {
            Some((va, registers, prefetch)) => made[k] = Program { va, registers, prefetch },
            None => all = false,
        }
    }
    if !all {
        log!("vulkan: the driver's own resolve shaders could not be made - no colour resolve is done");
    }
    let _held = dev.lock.hold();
    dev.resolve.tried = true;
    dev.resolve.made = all.then_some(made);
    dev.resolve.made
}

/// The texture header a resolve reads `image` through as `format`: the
/// whole image, a 2D array of its layers, with the format's own sources.
/// Made once for each format and kept with the image.
fn header(dev: &mut Device, image: &mut Image, format: vk::Format) -> Option<u32> {
    let _held = dev.lock.hold();
    if let Some(&(_, tic)) = image.resolve_headers.iter().find(|h| h.0 == format) {
        return Some(tic);
    }
    let vf = format::info(format)?;
    if vf.el != image.info.el {
        return None;
    }
    let l = &image.layout;
    let view = View { ty: ViewType::TwoArray, base_level: 0, levels: 1, base_layer: 0, layers: l.layers, min_lod: 0.0 };
    let words = nvpush::image::tic(l, image.gpu, &vf.tic?, &view)?;
    let tic = dev.tic.put(&words)?;
    image.resolve_headers.push((format, tic));
    Some(tic)
}

/// The view a colour attachment is resolved into when its pass ends, and
/// whether as the mean: None where nothing is asked, or what is asked is
/// not something done - said, and then not done.
pub(super) unsafe fn colour_target(a: &vk::RenderingAttachmentInfo<'_>, from: &Attach, samples: u32)
                                   -> Option<(Attach, bool)> {
    if a.resolve_mode == vk::ResolveModeFlags::NONE || a.resolve_image_view == vk::ImageView::null() {
        return None;
    }
    if samples == 1 {
        once(Once::Resolve, "vulkan: a resolve of an attachment of one sample - there is nothing to resolve, and \
                             nothing is written to its resolve view");
        return None;
    }
    let view = unsafe { object::<_, ImageView>(a.resolve_image_view) }?;
    if view.image.is_null() {
        return None;
    }
    let to = Attach { image: view.image, format: view.format, level: view.level, layer: view.layer, layers: view.layers };
    let integer = format::info(from.format).is_some_and(|i| i.integer);
    let average = match a.resolve_mode {
        vk::ResolveModeFlags::AVERAGE => !integer,
        vk::ResolveModeFlags::SAMPLE_ZERO => false,
        other => {
            log!("vulkan: a colour attachment resolved with mode {:#x} - the mean (AVERAGE) and SAMPLE_ZERO are \
                  done here; nothing is resolved", other.as_raw());
            return None;
        }
    };
    Some((to, average))
}

/// The view the depth and stencil attachment is resolved into, and which
/// of the two aspects - each as sample zero, the one mode the device
/// reports for them (supportedDepthResolveModes and
/// supportedStencilResolveModes).
pub(super) unsafe fn depth_target(depth: Option<&vk::RenderingAttachmentInfo<'_>>,
                                  stencil: Option<&vk::RenderingAttachmentInfo<'_>>, from: &Attach, samples: u32)
                                  -> Option<(Attach, bool, bool)> {
    let asked = |a: Option<&vk::RenderingAttachmentInfo<'_>>| -> Option<vk::ImageView> {
        let a = a?;
        if a.resolve_mode == vk::ResolveModeFlags::NONE || a.resolve_image_view == vk::ImageView::null() {
            return None;
        }
        if a.resolve_mode != vk::ResolveModeFlags::SAMPLE_ZERO {
            once(Once::ResolveMode, "vulkan: a depth or stencil attachment resolved with a mode other than \
                                     SAMPLE_ZERO - the device reports that one alone; that aspect is not resolved");
            return None;
        }
        Some(a.resolve_image_view)
    };
    let (d, s) = (asked(depth), asked(stencil));
    let view = d.or(s)?;
    if samples == 1 {
        once(Once::Resolve, "vulkan: a resolve of an attachment of one sample - there is nothing to resolve, and \
                             nothing is written to its resolve view");
        return None;
    }
    if let (Some(d), Some(s)) = (d, s) {
        if d != s {
            log!("vulkan: depth and stencil resolved into two different views - they are one image here, as the \
                  attachment is; nothing is resolved");
            return None;
        }
    }
    let view = unsafe { object::<_, ImageView>(view) }?;
    if view.image.is_null() {
        return None;
    }
    let _ = from;
    Some((Attach { image: view.image, format: view.format, level: view.level, layer: view.layer, layers: view.layers },
          d.is_some(), s.is_some()))
}

/// A pass has ended: each attachment that named a resolve view, resolved
/// into it - the render area, in every layer the pass drew.
pub(super) fn pass(b: &mut CommandBuffer, pass: &Pass) {
    let area = pass.area;
    let at = (area.offset.x.max(0) as u32, area.offset.y.max(0) as u32);
    let extent = (area.extent.width, area.extent.height);
    for (i, r) in pass.resolves.iter().enumerate() {
        let (Some((to, average)), Some(from)) = (r, pass.colors[i]) else { continue };
        let job = Colour {
            src: from.image, src_format: from.format, src_layer: from.layer, src_at: at,
            dst: to.image, dst_format: to.format, dst_level: to.level, dst_layer: to.layer, dst_at: at,
            extent, layers: pass.layers.min(to.layers.max(1)), average: *average,
        };
        colour(b, &job);
    }
    if let (Some((to, depth, stencil)), Some(from)) = (pass.zs_resolve, pass.depth) {
        let job = Zeta {
            src: from.image, src_layer: from.layer, src_at: at, dst: to.image, dst_level: to.level,
            dst_layer: to.layer, dst_at: at, extent, layers: pass.layers.min(to.layers.max(1)),
            depth: depth && pass.has_depth, stencil: stencil && pass.has_stencil,
        };
        zeta(b, &job);
    }
}

/// One region of vkCmdResolveImage: colour, as Vulkan has it (the
/// command resolves no depth), the mean - or sample zero of an integer
/// format.
pub(super) fn region(b: &mut CommandBuffer, src: &mut Image, dst: &mut Image, r: &vk::ImageResolve) {
    if b.pass.is_some() {
        log!("vulkan: vkCmdResolveImage inside rendering - not done there");
        return;
    }
    if src.is_depth() || !r.src_subresource.aspect_mask.contains(vk::ImageAspectFlags::COLOR) {
        log!("vulkan: vkCmdResolveImage of a depth image - the command resolves colour; nothing is resolved");
        return;
    }
    let (s, d) = (&r.src_subresource, &r.dst_subresource);
    let layers = if s.layer_count == vk::REMAINING_ARRAY_LAYERS { src.layout.layers.saturating_sub(s.base_array_layer) }
                 else { s.layer_count };
    let job = Colour {
        src_format: src.format, src_layer: s.base_array_layer,
        src_at: (r.src_offset.x.max(0) as u32, r.src_offset.y.max(0) as u32),
        dst_format: dst.format, dst_level: d.mip_level, dst_layer: d.base_array_layer,
        dst_at: (r.dst_offset.x.max(0) as u32, r.dst_offset.y.max(0) as u32),
        extent: (r.extent.width, r.extent.height), layers,
        average: !src.info.integer,
        src, dst,
    };
    colour(b, &job);
}

/// A colour resolve: a rectangle of `layers` layers of the source, from
/// `src_at` of each, into the destination's level from `dst_at`.
struct Colour {
    src: *mut Image,
    src_format: vk::Format,
    src_layer: u32,
    src_at: (u32, u32),
    dst: *mut Image,
    dst_format: vk::Format,
    dst_level: u32,
    dst_layer: u32,
    dst_at: (u32, u32),
    extent: (u32, u32),
    layers: u32,
    average: bool,
}

fn colour(b: &mut CommandBuffer, j: &Colour) {
    let (src, dst) = unsafe { (&mut *j.src, &*j.dst) };
    let dev = unsafe { &mut *b.device };
    if src.samples() != 4 || dst.samples() != 1 {
        log!("vulkan: a resolve from {} samples into {} - a resolve is from four into one; nothing is resolved",
             src.samples(), dst.samples());
        return;
    }
    if j.dst_level >= dst.layout.levels || j.src_layer + j.layers > src.layout.layers
        || (!dst.layout.linear && dst.layout.dim != Dim::Three && j.dst_layer + j.layers > dst.layout.layers)
    {
        log!("vulkan: a resolve of layers or a level its images do not have; nothing is resolved");
        return;
    }
    // The rectangle, inside both images.
    let (dw, dh, _) = dst.layout.level_extent(j.dst_level);
    let w = j.extent.0.min(dw.saturating_sub(j.dst_at.0)).min(src.width().saturating_sub(j.src_at.0));
    let h = j.extent.1.min(dh.saturating_sub(j.dst_at.1)).min(src.height().saturating_sub(j.src_at.1));
    if w == 0 || h == 0 {
        return;
    }
    let Some([vs, mean, zero]) = programs(dev) else { return };
    let fs = if j.average { mean } else { zero };
    let Some(tic) = header(dev, src, j.src_format) else {
        log!("vulkan: an image of format {} resolved as format {} - no texture header reads it so; nothing is \
              resolved", src.format.as_raw(), j.src_format.as_raw());
        return;
    };
    if b.trace.is_some() {
        use crate::capture::subresource;
        b.note(|| alloc::format!("resolve ({}) {} at ({},{}) -> {} at ({},{}) {w}x{h}",
                                 if j.average { "mean" } else { "sample zero" },
                                 subresource(src, j.src_format, 0, j.src_layer, j.layers), j.src_at.0, j.src_at.1,
                                 subresource(dst, j.dst_format, j.dst_level, j.dst_layer, j.layers), j.dst_at.0,
                                 j.dst_at.1));
        b.note_image(j.src, false);
        b.note_image(j.dst, true);
    }
    // What was drawn into the source has landed, and no texel of it read
    // before is kept: the fetches read what is there now.
    let reads = draw::Barrier { wait: true, flush_data: false, texels: true, constants: false };
    if b.shadowed() {
        b.recorder().barrier_as(dev.gr, reads);
        b.mark();
    } else {
        b.emit(&draw::barrier_words(dev.gr, reads));
    }
    for k in 0..j.layers {
        let Some((surface, format, memory, tw, th)) = color_target(dst, j.dst_format, j.dst_level, j.dst_layer + k)
        else {
            log!("vulkan: a resolve into format {} - not a colour target here, or a slice that cannot be one; \
                  nothing is resolved", j.dst_format.as_raw());
            return;
        };
        let mut targets = Targets::new(surface, format, memory, None);
        targets.colors[0].compressed = !dst.layout.linear && dst.squeezed;
        // The constant buffer this layer's draw reads: the source's
        // header, the source's pixel less the destination's, its layer.
        let Some((cpu, gpu)) = b.uploads.take(SET_BYTES as u64) else {
            log!("vulkan: no memory for a resolve's constants; nothing is resolved");
            return;
        };
        let words = [tic, 0, 0, 0, j.src_at.0.wrapping_sub(j.dst_at.0), j.src_at.1.wrapping_sub(j.dst_at.1),
                     j.src_layer + k, 0];
        for (n, word) in words.iter().enumerate() {
            unsafe { core::ptr::write_volatile((cpu as *mut u32).add(n), *word) };
        }
        let mut sets = [(0u64, 0u32); draw::SETS];
        sets[0] = (gpu, SET_BYTES);
        let d = draw::Draw {
            class_engine: dev.gr,
            targets,
            blend: nvpush::blend::Blend::OPAQUE,
            width: tw,
            height: th,
            viewport: [j.dst_at.0 as f32, j.dst_at.1 as f32, w as f32, h as f32, 0.0, 1.0],
            depth: zdepth::Depth::OFF,
            scissor: Some([j.dst_at.0, j.dst_at.1, w, h]),
            more_viewports: &[],
            zero_va: dev.scratch.1 + ZERO_AT,
            streams: &[],
            attributes: [draw::ATTRIBUTE_INACTIVE; draw::ATTRIBUTES],
            vs_va: vs.va,
            vs_registers: vs.registers,
            vs_prefetch: vs.prefetch,
            fs_va: fs.va,
            fs_registers: fs.registers,
            fs_prefetch: fs.prefetch,
            gs: None,
            layer_from_shader: false,
            topology: draw::TOPOLOGY_TRIANGLES.0,
            draw_topology: draw::TOPOLOGY_TRIANGLES.1,
            first_vertex: 0,
            vertex_count: 3,
            instances: (1, 0),
            index: None,
            restart: false,
            early_z: false,
            cull: None,
            front_face: draw::FRONT_FACE_CCW,
            semaphore_va: dev.scratch.1 + REPORT_AT + 16,
            payload: 0,
            textures: Some(draw::Textures {
                tic_va: dev.tic.mem.1, tic_limit: POOL_ENTRIES - 1,
                tsc_va: dev.tsc.mem.1, tsc_limit: SAMPLER_ENTRIES - 1,
                sets,
                buffers: [(0, 0); draw::BUFFERS],
                push: 0,
                null_buffers: 0,
            }),
        };
        if b.shadowed() {
            b.recorder().draw(&d);
            b.mark();
        } else {
            b.emit(&draw::draw_stream(&d));
        }
    }
}

/// A depth and stencil resolve: sample zero of each pixel of a rectangle
/// of `layers` layers, the aspects named.
struct Zeta {
    src: *mut Image,
    src_layer: u32,
    src_at: (u32, u32),
    dst: *mut Image,
    dst_level: u32,
    dst_layer: u32,
    dst_at: (u32, u32),
    extent: (u32, u32),
    layers: u32,
    depth: bool,
    stencil: bool,
}

fn zeta(b: &mut CommandBuffer, j: &Zeta) {
    let (src, dst) = unsafe { (&*j.src, &*j.dst) };
    let dev = unsafe { &*b.device };
    if !j.depth && !j.stencil {
        return;
    }
    let (Some(zf), true) = (src.info.zeta, src.format == dst.format) else {
        log!("vulkan: a depth resolve from format {} into {} - both are one depth format; nothing is resolved",
             src.format.as_raw(), dst.format.as_raw());
        return;
    };
    if src.samples() != 4 || dst.samples() != 1 || dst.layout.linear {
        log!("vulkan: a depth resolve from {} samples into {} - a resolve is from four into one; nothing is \
              resolved", src.samples(), dst.samples());
        return;
    }
    if j.dst_level >= dst.layout.levels || j.src_layer + j.layers > src.layout.layers
        || j.dst_layer + j.layers > dst.layout.layers
    {
        log!("vulkan: a depth resolve of layers or a level its images do not have; nothing is resolved");
        return;
    }
    let (dw, dh, _) = dst.layout.level_extent(j.dst_level);
    let w = j.extent.0.min(dw.saturating_sub(j.dst_at.0)).min(src.width().saturating_sub(j.src_at.0));
    let h = j.extent.1.min(dh.saturating_sub(j.dst_at.1)).min(src.height().saturating_sub(j.src_at.1));
    if w == 0 || h == 0 {
        return;
    }
    if !j.depth && !zf.stencil {
        return;
    }
    let texel = zf.texel;
    // Both aspects, or the only one: the element whole. One of two: that
    // one's components, the other's left.
    let part = match (j.depth, j.stencil || !zf.stencil) {
        (true, true) => None,
        (depth, _) => zdepth::Remap::aspect(&zf, depth),
    };
    // The linear memory between the two copies: the rectangle's sample
    // zero column, every row of samples - twice its rows.
    let pitch = (w * texel).next_multiple_of(64);
    let Some(mid) = b.scratch.take(pitch as u64 * 2 * h as u64) else {
        log!("vulkan: no memory for a depth resolve to copy through; nothing is resolved");
        return;
    };
    if b.trace.is_some() {
        use crate::capture::subresource;
        b.note(|| alloc::format!("resolve (sample zero{}) {} at ({},{}) -> {} at ({},{}) {w}x{h}",
                                 match (j.depth, j.stencil) { (true, false) => ", depth", (false, true) => ", stencil",
                                                              _ => "" },
                                 subresource(src, src.format, 0, j.src_layer, j.layers), j.src_at.0, j.src_at.1,
                                 subresource(dst, dst.format, j.dst_level, j.dst_layer, j.layers), j.dst_at.0,
                                 j.dst_at.1));
        b.note_image(j.src, false);
        b.note_image(j.dst, true);
    }
    let word = dev.scratch.1 + COPY_AT;
    let ce = dev.ce;
    wait_for_idle(b);
    for k in 0..j.layers {
        // Pixel x of the source is its element x when an element is two
        // samples: `image_side` counts in samples, so twice the pixel.
        let from = image_side(src, 0, j.src_layer + k, 2 * j.src_at.0, 2 * j.src_at.1, 0);
        let between = Side::Pitch { va: mid, pitch };
        let mut words = Vec::with_capacity(96);
        words.extend_from_slice(&nvpush::gpfifo::release(word, 0));
        words.extend_from_slice(&zdepth::ce_copy_remap(ce, from, between, &zdepth::Remap::first_of_two(texel), w,
                                                       2 * h, word, 1));
        words.extend_from_slice(&nvpush::gpfifo::acquire(word, 1));
        b.emit(&words);
        // Every other row of it, from the first: sample zero's.
        let rows = Side::Pitch { va: mid, pitch: 2 * pitch };
        let to = image_side(dst, j.dst_level, j.dst_layer + k, j.dst_at.0, j.dst_at.1, 0);
        let mut words = Vec::with_capacity(96);
        words.extend_from_slice(&nvpush::gpfifo::release(word, 0));
        match &part {
            None => words.extend_from_slice(&zdepth::ce_copy(ce, rows, to, w * texel, h, word, 1)),
            Some(remap) => words.extend_from_slice(&zdepth::ce_copy_remap(ce, rows, to, remap, w, h, word, 1)),
        }
        words.extend_from_slice(&nvpush::gpfifo::acquire(word, 1));
        b.emit(&words);
    }
}

/// Card memory a command buffer's depth resolves copy through - the
/// card's own where the kernel gives programs any, else memory both
/// sides see - given back when the command buffer begins again or goes
/// (it is not pending then): (what the kernel takes back, whether VRAM).
#[derive(Default)]
pub(super) struct Scratch {
    given: Vec<(u64, bool)>,
}

impl Scratch {
    /// `bytes` of it: the card address.
    fn take(&mut self, bytes: u64) -> Option<u64> {
        let bytes = bytes.max(1).next_multiple_of(0x1_0000);
        let (given, gpu, vram) = match unsafe { crate::muninn_gpu(crate::op::VRAM_MEMORY, bytes, 0) } {
            crate::REFUSED => {
                let (cpu, gpu) = crate::device::card_memory(bytes)?;
                (cpu, gpu, false)
            }
            gpu => (gpu, gpu, true),
        };
        self.given.push((given, vram));
        Some(gpu)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        for (given, vram) in self.given.drain(..) {
            unsafe { crate::muninn_gpu(if vram { crate::op::VRAM_FREE } else { crate::op::FREE }, given, 0) };
        }
    }
}
