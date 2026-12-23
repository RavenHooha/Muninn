//! Command pools and buffers: recording is building pushbuffer words.
//!
//! A command buffer is the words the card will run, built as the program
//! records - nvpush's encodings, the same the desktop uses - and copied
//! into a slot the card can read when the queue submits it. Where each
//! recorded command ends is kept too: a submission larger than a
//! pushbuffer slot is cut only there.
//!
//! The state a draw takes from the command buffer - vertex and index
//! buffers, viewport, scissor, cull mode, descriptor sets, push
//! constants - is held here as recorded, and each draw describes all of
//! it to nvpush. What reaches the card is only what changed: every word
//! for the 3D engine goes through the command buffer's shadow of the
//! engine's state (`nvpush::state`), which drops a run of methods that
//! already hold those values. The shadow forgets everything when the
//! command buffer begins, so a command buffer never depends on what ran
//! before it. `MUNINN_VK_STATE=full` sends everything with every draw
//! instead, as before the shadow; `check` recomputes what the shadow
//! skipped and counts any word it should have sent.

use crate::descriptor::{uniform_buffer, DescriptorSet};
use crate::device::{Buffer, Device, State, COPY_AT, PUSH_AT, REPORT_AT, ZERO_AT};
use crate::image::{texel_bytes, Image, ImageView, POOL_ENTRIES};
use crate::instance::Callbacks;
use crate::pipeline::{Pipeline, PipelineLayout};
use crate::{format, handle, log, object, once, release, Once};
use alloc::vec::Vec;
use ash::vk;
use core::ffi::c_void;
use alloc::boxed::Box;
use core::sync::atomic::Ordering::Relaxed;
use nvpush::gpfifo::{draw, ClearTarget};
use nvpush::state::{Recorder, Shadow};

pub struct CommandPool {
    device: *mut Device,
}

pub struct CommandBuffer {
    device: *mut Device,
    pub words: Vec<u32>,
    /// Where each recorded command's words end.
    marks: Vec<usize>,
    pipeline: *const Pipeline,
    target: Option<*const Image>,
    /// Each vertex binding: (card address, bytes left, stride given at
    /// bind time - used where the pipeline's stride is dynamic).
    streams: [(u64, u32, u32); draw::STREAMS],
    /// The index buffer: (card address, bytes left, INDEX_SIZE_*).
    index: Option<(u64, u32, u32)>,
    viewport: Option<vk::Viewport>,
    scissor: Option<vk::Rect2D>,
    /// Dynamic rasterisation state. Depth bias and the blend constants
    /// are kept as recorded; with no depth buffer and no blending yet,
    /// nothing a draw does reads them.
    cull: (vk::CullModeFlags, vk::FrontFace),
    depth_bias: [f32; 3],
    blend_constants: [f32; 4],
    /// (card address, bytes) of each bound descriptor set.
    sets: [(u64, u32); draw::SETS],
    /// (card address, bytes) of each bound uniform buffer, and which of
    /// the layout's are bound null.
    buffers: [(u64, u32); draw::BUFFERS],
    null_buffers: u16,
    /// Whether anything was pushed: slot 0 is bound only then.
    pushed: bool,
    /// What the 3D engine holds as these words leave it: made on first
    /// use, kept (and forgotten) across vkBeginCommandBuffer for its room.
    shadow: Option<Box<Shadow>>,
    state: State,
}

impl CommandBuffer {
    fn new(device: *mut Device) -> CommandBuffer {
        CommandBuffer {
            device, words: Vec::new(), marks: Vec::new(), pipeline: core::ptr::null(), target: None,
            streams: [(0, 0, 0); draw::STREAMS], index: None, viewport: None, scissor: None,
            cull: (vk::CullModeFlags::NONE, vk::FrontFace::COUNTER_CLOCKWISE),
            depth_bias: [0.0; 3], blend_constants: [0.0; 4],
            sets: [(0, 0); draw::SETS], buffers: [(0, 0); draw::BUFFERS], null_buffers: 0,
            pushed: false, shadow: None, state: unsafe { (*device).state },
        }
    }

    /// Every word through the shadow.
    fn shadowed(&self) -> bool {
        self.state != State::Full
    }

    /// Words written through the shadow, into this command buffer.
    fn recorder(&mut self) -> Recorder<'_> {
        let shadow = self.shadow.get_or_insert_with(|| {
            let mut s = Shadow::boxed();
            s.forget();
            s
        });
        shadow.check = self.state == State::Check;
        Recorder { shadow, out: &mut self.words }
    }

    /// The end of a command recorded through the shadow (it may have
    /// sent nothing at all).
    fn mark(&mut self) {
        let at = self.words.len();
        if self.marks.last().copied().unwrap_or(0) != at {
            self.marks.push(at);
        }
    }

    /// One command's words, recorded.
    fn emit(&mut self, words: &[u32]) {
        self.words.extend_from_slice(words);
        self.marks.push(self.words.len());
    }

    /// The recorded words, command by command: the pieces a submission
    /// may be cut between.
    pub fn pieces<'a>(&'a self, out: &mut Vec<&'a [u32]>) {
        let mut at = 0;
        for &m in &self.marks {
            out.push(&self.words[at..m]);
            at = m;
        }
        if at < self.words.len() {
            out.push(&self.words[at..]);
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCreateCommandPool(
    d: vk::Device, _info: *const vk::CommandPoolCreateInfo<'_>, _: *const Callbacks,
    out: *mut vk::CommandPool,
) -> vk::Result {
    unsafe { *out = handle(CommandPool { device: vk::Handle::as_raw(d) as *mut Device }) };
    vk::Result::SUCCESS
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkDestroyCommandPool(_d: vk::Device, p: vk::CommandPool, _: *const Callbacks) {
    unsafe { release::<_, CommandPool>(p) };
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkResetCommandPool(
    _d: vk::Device, _p: vk::CommandPool, _f: vk::CommandPoolResetFlags,
) -> vk::Result {
    vk::Result::SUCCESS
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkAllocateCommandBuffers(
    _d: vk::Device, info: *const vk::CommandBufferAllocateInfo<'_>, out: *mut vk::CommandBuffer,
) -> vk::Result {
    let info = unsafe { &*info };
    let Some(pool) = (unsafe { object::<_, CommandPool>(info.command_pool) }) else {
        return vk::Result::ERROR_INITIALIZATION_FAILED;
    };
    for i in 0..info.command_buffer_count as usize {
        unsafe { *out.add(i) = handle(CommandBuffer::new(pool.device)) };
    }
    vk::Result::SUCCESS
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkFreeCommandBuffers(
    _d: vk::Device, _p: vk::CommandPool, count: u32, buffers: *const vk::CommandBuffer,
) {
    for i in 0..count as usize {
        unsafe { release::<_, CommandBuffer>(*buffers.add(i)) };
    }
}

unsafe fn buffer<'a>(cb: vk::CommandBuffer) -> Option<&'a mut CommandBuffer> {
    unsafe { object::<_, CommandBuffer>(cb) }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkBeginCommandBuffer(
    cb: vk::CommandBuffer, _info: *const vk::CommandBufferBeginInfo<'_>,
) -> vk::Result {
    match unsafe { buffer(cb) } {
        Some(b) => {
            // Everything recorded forgotten; the word vectors kept for
            // their room.
            // The shadow too, and forgotten: the card may run anything
            // between this command buffer and the last.
            let mut words = core::mem::take(&mut b.words);
            let mut marks = core::mem::take(&mut b.marks);
            let mut shadow = b.shadow.take();
            words.clear();
            marks.clear();
            if let Some(s) = &mut shadow {
                s.forget();
            }
            *b = CommandBuffer { words, marks, shadow, ..CommandBuffer::new(b.device) };
            vk::Result::SUCCESS
        }
        None => vk::Result::ERROR_INITIALIZATION_FAILED,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkEndCommandBuffer(_cb: vk::CommandBuffer) -> vk::Result {
    vk::Result::SUCCESS
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkResetCommandBuffer(
    cb: vk::CommandBuffer, _f: vk::CommandBufferResetFlags,
) -> vk::Result {
    if let Some(b) = unsafe { buffer(cb) } {
        b.words.clear();
        b.marks.clear();
        if let Some(s) = &mut b.shadow {
            s.forget();
        }
    }
    vk::Result::SUCCESS
}

// ---- rendering --------------------------------------------------------------

/// A clear of a rectangle of a colour target by the 3D engine's own
/// clear.
fn clear(b: &mut CommandBuffer, image: &Image, area: vk::Rect2D, c: [f32; 4]) {
    let Some(target) = format::info(image.format).and_then(|i| i.target) else {
        log!("vulkan: a clear of format {} - not a colour target here yet", image.format.as_raw());
        return;
    };
    let dev = unsafe { &*b.device };
    let x = area.offset.x.max(0) as u32;
    let y = area.offset.y.max(0) as u32;
    let surface = ClearTarget { va: image.gpu, pitch: image.pitch, height: image.height };
    let clip = (x, y, area.extent.width.min(image.width.saturating_sub(x)),
                area.extent.height.min(image.height.saturating_sub(y)));
    let rgba = [c[0].to_bits(), c[1].to_bits(), c[2].to_bits(), c[3].to_bits()];
    let (gr, report) = (dev.gr, dev.scratch.1 + REPORT_AT);
    if b.shadowed() {
        b.recorder().clear(gr, &surface, target, clip, rgba, report, 0);
        b.mark();
    } else {
        b.emit(&nvpush::gpfifo::gr_clear_as(gr, &surface, target, clip, rgba, report, 0));
    }
}

/// Rendering begins: the first colour attachment is the target, and a
/// CLEAR load clears it. LOAD, DONT_CARE and NONE load nothing, and
/// every store op stores: the target is memory the draws write.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdBeginRendering(
    cb: vk::CommandBuffer, info: *const vk::RenderingInfo<'_>,
) {
    let (Some(b), Some(info)) = (unsafe { buffer(cb) }, unsafe { info.as_ref() }) else { return };
    b.target = None;
    unsafe {
        if info.p_depth_attachment.as_ref().is_some_and(|a| a.image_view != vk::ImageView::null())
            || info.p_stencil_attachment.as_ref().is_some_and(|a| a.image_view != vk::ImageView::null())
        {
            once(Once::Depth, "vulkan: rendering with a depth or stencil attachment - depth and \
                               stencil are not done yet, draws ignore them");
        }
    }
    let attachments: Vec<&vk::RenderingAttachmentInfo<'_>> = (0..info.color_attachment_count as usize)
        .map(|i| unsafe { &*info.p_color_attachments.add(i) })
        .filter(|a| a.image_view != vk::ImageView::null())
        .collect();
    if attachments.len() > 1 {
        once(Once::Attachments, "vulkan: rendering into several colour attachments - the first is \
                                 drawn, the others are not yet");
    }
    let Some(attachment) = attachments.first() else { return };
    let Some(view) = (unsafe { object::<_, ImageView>(attachment.image_view) }) else { return };
    let Some(image) = (unsafe { view.image.as_ref() }) else { return };
    if format::info(image.format).and_then(|i| i.target).is_none() {
        log!("vulkan: rendering into format {} - not a colour target here yet", image.format.as_raw());
        return;
    }
    b.target = Some(view.image);
    if attachment.load_op == vk::AttachmentLoadOp::CLEAR {
        let c = unsafe { attachment.clear_value.color.float32 };
        clear(b, image, info.render_area, c);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdEndRendering(cb: vk::CommandBuffer) {
    if let Some(b) = unsafe { buffer(cb) } {
        b.target = None;
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdClearColorImage(
    cb: vk::CommandBuffer, image: vk::Image, _layout: vk::ImageLayout, color: *const vk::ClearColorValue,
    _count: u32, _ranges: *const vk::ImageSubresourceRange,
) {
    // Every image is one level and one layer: any range is all of it.
    let (Some(b), Some(image)) = (unsafe { buffer(cb) }, unsafe { object::<_, Image>(image) }) else { return };
    let c = unsafe { (*color).float32 };
    let area = vk::Rect2D { offset: vk::Offset2D { x: 0, y: 0 },
                            extent: vk::Extent2D { width: image.width, height: image.height } };
    clear(b, image, area, c);
}

/// Clears inside rendering: each rectangle of the colour target, when
/// the first colour attachment is named. Depth and stencil are not done.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdClearAttachments(
    cb: vk::CommandBuffer, count: u32, attachments: *const vk::ClearAttachment,
    rects: u32, rect: *const vk::ClearRect,
) {
    let Some(b) = (unsafe { buffer(cb) }) else { return };
    let Some(image) = b.target.map(|t| unsafe { &*t }) else { return };
    for a in unsafe { slice(attachments, count) } {
        if !a.aspect_mask.contains(vk::ImageAspectFlags::COLOR) {
            once(Once::Depth, "vulkan: a depth or stencil clear - depth and stencil are not done yet");
            continue;
        }
        if a.color_attachment != 0 {
            once(Once::Attachments, "vulkan: a clear of a colour attachment past the first - \
                                     not drawn yet");
            continue;
        }
        let c = unsafe { a.clear_value.color.float32 };
        for r in unsafe { slice(rect, rects) } {
            clear(b, image, r.rect, c);
        }
    }
}

// ---- state ---------------------------------------------------------------

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdBindPipeline(
    cb: vk::CommandBuffer, point: vk::PipelineBindPoint, p: vk::Pipeline,
) {
    if point != vk::PipelineBindPoint::GRAPHICS {
        log!("vulkan: a pipeline bound at point {} - graphics only here yet", point.as_raw());
        return;
    }
    if let Some(b) = unsafe { buffer(cb) } {
        b.pipeline = vk::Handle::as_raw(p) as *const Pipeline;
    }
}

fn bind_vertex_buffers(b: &mut CommandBuffer, first: u32, count: u32, buffers: *const vk::Buffer,
                       offsets: *const u64, sizes: *const u64, strides: *const u64) {
    for i in 0..count as usize {
        let n = first as usize + i;
        if n >= draw::STREAMS {
            log!("vulkan: vertex binding {n} - {} streams here", draw::STREAMS);
            return;
        }
        let offset = unsafe { *offsets.add(i) };
        // A null buffer (robustness 2) binds nothing: its reads are zeros.
        let (va, left) = match unsafe { object::<_, Buffer>(*buffers.add(i)) } {
            Some(buf) => (buf.gpu + offset, buf.size.saturating_sub(offset)),
            None => (0, 0),
        };
        let size = if sizes.is_null() { vk::WHOLE_SIZE } else { unsafe { *sizes.add(i) } };
        let bytes = if size == vk::WHOLE_SIZE { left } else { size.min(left) };
        let stride = if strides.is_null() { b.streams[n].2 } else { unsafe { *strides.add(i) as u32 } };
        b.streams[n] = (va, bytes.min(u32::MAX as u64) as u32, stride);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdBindVertexBuffers(
    cb: vk::CommandBuffer, first: u32, count: u32, buffers: *const vk::Buffer,
    offsets: *const u64,
) {
    if let Some(b) = unsafe { buffer(cb) } {
        bind_vertex_buffers(b, first, count, buffers, offsets, core::ptr::null(), core::ptr::null());
    }
}

/// With sizes, and with strides for a pipeline whose binding strides
/// are dynamic state.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdBindVertexBuffers2(
    cb: vk::CommandBuffer, first: u32, count: u32, buffers: *const vk::Buffer,
    offsets: *const u64, sizes: *const u64, strides: *const u64,
) {
    if let Some(b) = unsafe { buffer(cb) } {
        bind_vertex_buffers(b, first, count, buffers, offsets, sizes, strides);
    }
}

fn bind_index_buffer(b: &mut CommandBuffer, buf: vk::Buffer, offset: u64, size: u64, ty: vk::IndexType) {
    let code = match ty {
        vk::IndexType::UINT16 => draw::INDEX_SIZE_TWO_BYTES,
        vk::IndexType::UINT32 => draw::INDEX_SIZE_FOUR_BYTES,
        vk::IndexType::UINT8_EXT => draw::INDEX_SIZE_ONE_BYTE,
        _ => {
            log!("vulkan: index type {} is not drawn", ty.as_raw());
            b.index = None;
            return;
        }
    };
    let (va, left) = match unsafe { object::<_, Buffer>(buf) } {
        Some(buf) => (buf.gpu + offset, buf.size.saturating_sub(offset)),
        None => (0, 0),
    };
    let bytes = if size == vk::WHOLE_SIZE { left } else { size.min(left) };
    b.index = Some((va, bytes.min(u32::MAX as u64) as u32, code));
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdBindIndexBuffer(
    cb: vk::CommandBuffer, buf: vk::Buffer, offset: u64, ty: vk::IndexType,
) {
    if let Some(b) = unsafe { buffer(cb) } {
        bind_index_buffer(b, buf, offset, vk::WHOLE_SIZE, ty);
    }
}

/// Maintenance 5's: the same with the range's size.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdBindIndexBuffer2KHR(
    cb: vk::CommandBuffer, buf: vk::Buffer, offset: u64, size: u64, ty: vk::IndexType,
) {
    if let Some(b) = unsafe { buffer(cb) } {
        bind_index_buffer(b, buf, offset, size, ty);
    }
}

fn set_viewports(cb: vk::CommandBuffer, first: u32, count: u32, viewports: *const vk::Viewport) {
    let Some(b) = (unsafe { buffer(cb) }) else { return };
    if first + count > 1 {
        once(Once::Viewports, "vulkan: more than one viewport - the first is drawn with, the \
                               others are not yet");
    }
    if first == 0 && count > 0 {
        b.viewport = Some(unsafe { *viewports });
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdSetViewport(
    cb: vk::CommandBuffer, first: u32, count: u32, viewports: *const vk::Viewport,
) {
    set_viewports(cb, first, count, viewports);
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdSetViewportWithCount(
    cb: vk::CommandBuffer, count: u32, viewports: *const vk::Viewport,
) {
    set_viewports(cb, 0, count, viewports);
}

fn set_scissors(cb: vk::CommandBuffer, first: u32, count: u32, rects: *const vk::Rect2D) {
    let Some(b) = (unsafe { buffer(cb) }) else { return };
    if first + count > 1 {
        once(Once::Scissors, "vulkan: more than one scissor - the first is applied, the others \
                              are not yet");
    }
    if first == 0 && count > 0 {
        b.scissor = Some(unsafe { *rects });
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdSetScissor(
    cb: vk::CommandBuffer, first: u32, count: u32, rects: *const vk::Rect2D,
) {
    set_scissors(cb, first, count, rects);
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdSetScissorWithCount(
    cb: vk::CommandBuffer, count: u32, rects: *const vk::Rect2D,
) {
    set_scissors(cb, 0, count, rects);
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdSetCullMode(cb: vk::CommandBuffer, mode: vk::CullModeFlags) {
    if let Some(b) = unsafe { buffer(cb) } {
        b.cull.0 = mode;
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdSetFrontFace(cb: vk::CommandBuffer, face: vk::FrontFace) {
    if let Some(b) = unsafe { buffer(cb) } {
        b.cull.1 = face;
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdSetDepthBias(
    cb: vk::CommandBuffer, constant: f32, clamp: f32, slope: f32,
) {
    if let Some(b) = unsafe { buffer(cb) } {
        b.depth_bias = [constant, clamp, slope];
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdSetBlendConstants(cb: vk::CommandBuffer, constants: *const [f32; 4]) {
    if let Some(b) = unsafe { buffer(cb) } {
        b.blend_constants = unsafe { *constants };
    }
}

/// Depth and stencil state, recorded nowhere: there is no depth or
/// stencil buffer yet (no such format can be made), so none of it can
/// change a pixel. Turning a test on says so, once.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdSetDepthBiasEnable(_cb: vk::CommandBuffer, _on: vk::Bool32) {}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdSetDepthTestEnable(_cb: vk::CommandBuffer, on: vk::Bool32) {
    if on == vk::TRUE {
        once(Once::Depth, "vulkan: a depth test turned on - depth is not done yet, draws ignore it");
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdSetDepthWriteEnable(_cb: vk::CommandBuffer, _on: vk::Bool32) {}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdSetDepthCompareOp(_cb: vk::CommandBuffer, _op: vk::CompareOp) {}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdSetDepthBoundsTestEnable(_cb: vk::CommandBuffer, _on: vk::Bool32) {}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdSetDepthBounds(_cb: vk::CommandBuffer, _min: f32, _max: f32) {}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdSetStencilTestEnable(_cb: vk::CommandBuffer, on: vk::Bool32) {
    if on == vk::TRUE {
        once(Once::Depth, "vulkan: a stencil test turned on - stencil is not done yet, draws ignore it");
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdSetStencilOp(
    _cb: vk::CommandBuffer, _faces: vk::StencilFaceFlags, _fail: vk::StencilOp, _pass: vk::StencilOp,
    _depth_fail: vk::StencilOp, _compare: vk::CompareOp,
) {
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdSetStencilCompareMask(_cb: vk::CommandBuffer, _f: vk::StencilFaceFlags, _m: u32) {}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdSetStencilWriteMask(_cb: vk::CommandBuffer, _f: vk::StencilFaceFlags, _m: u32) {}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdSetStencilReference(_cb: vk::CommandBuffer, _f: vk::StencilFaceFlags, _r: u32) {}

// ---- drawing ---------------------------------------------------------------

/// One draw, everything it needs from the pipeline and the command
/// buffer written out with it.
fn record_draw(b: &mut CommandBuffer, first_vertex: u32, vertex_count: u32, instances: (u32, u32),
               index: Option<(u32, u32, i32)>) {
    let (Some(target), Some(pipeline)) = (b.target, unsafe { b.pipeline.as_ref() }) else {
        log!("vulkan: a draw outside rendering, or with no pipeline bound");
        return;
    };
    let image = unsafe { &*target };
    let Some(target_format) = format::info(image.format).and_then(|i| i.target) else { return };
    if pipeline.color.is_some_and(|f| f != image.format) {
        log!("vulkan: a pipeline made for format {} drawing into {}",
             pipeline.color.map(|f| f.as_raw()).unwrap_or(0), image.format.as_raw());
    }
    let dev = unsafe { &*b.device };
    let v = b.viewport.or(pipeline.viewport).unwrap_or(vk::Viewport {
        x: 0.0, y: 0.0, width: image.width as f32, height: image.height as f32,
        min_depth: 0.0, max_depth: 1.0,
    });
    let scissor = b.scissor.or(pipeline.scissor).map(|s| {
        [s.offset.x.max(0) as u32, s.offset.y.max(0) as u32, s.extent.width, s.extent.height]
    });
    // The streams the pipeline describes, up to the last of them.
    let used = pipeline.bindings.iter().rposition(|b| b.is_some()).map(|i| i + 1).unwrap_or(0);
    let mut streams = [draw::Stream::default(); draw::STREAMS];
    for (s, st) in streams.iter_mut().enumerate().take(used) {
        if let Some((stride, divisor)) = pipeline.bindings[s] {
            *st = draw::Stream {
                va: b.streams[s].0, bytes: b.streams[s].1,
                stride: stride.unwrap_or(b.streams[s].2), divisor,
            };
        }
    }
    let (cull_mode, front) = pipeline.cull.unwrap_or(b.cull);
    let cull = match cull_mode {
        vk::CullModeFlags::NONE => None,
        vk::CullModeFlags::FRONT => Some(draw::CULL_FRONT),
        vk::CullModeFlags::BACK => Some(draw::CULL_BACK),
        _ => Some(draw::CULL_FRONT_AND_BACK),
    };
    let index = match (index, b.index) {
        (Some((first, count, base)), Some((va, bytes, size))) => Some(draw::Index {
            va, bytes, size, first, count, base_vertex: base,
        }),
        (Some(_), None) => {
            log!("vulkan: an indexed draw with no index buffer bound");
            return;
        }
        _ => None,
    };
    let textures = b.pushed || b.null_buffers != 0
        || b.sets.iter().chain(b.buffers.iter()).any(|s| s.1 != 0);
    let d = draw::Draw {
        class_engine: dev.gr,
        target: ClearTarget { va: image.gpu, pitch: image.pitch, height: image.height },
        width: image.width,
        height: image.height,
        viewport: [v.x, v.y, v.width, v.height, v.min_depth, v.max_depth],
        target_format,
        target_memory: nvpush::gpfifo::GR_LAYOUT_PITCH,
        zeta: None,
        depth: nvpush::depth::Depth::OFF,
        scissor,
        zero_va: dev.scratch.1 + ZERO_AT,
        streams: &streams[..used],
        attributes: pipeline.attributes,
        vs_va: pipeline.vs.0,
        vs_registers: pipeline.vs.1,
        vs_prefetch: pipeline.vs.2,
        fs_va: pipeline.fs.0,
        fs_registers: pipeline.fs.1,
        fs_prefetch: pipeline.fs.2,
        topology: pipeline.topology.0,
        draw_topology: pipeline.topology.1,
        first_vertex,
        vertex_count,
        instances,
        index,
        restart: pipeline.restart,
        cull,
        front_face: if front == vk::FrontFace::CLOCKWISE { draw::FRONT_FACE_CW } else { draw::FRONT_FACE_CCW },
        semaphore_va: dev.scratch.1 + REPORT_AT + 16,
        payload: 0,
        textures: textures.then(|| draw::Textures {
            tic_va: dev.tic.mem.1, tic_limit: POOL_ENTRIES - 1,
            tsc_va: dev.tsc.mem.1, tsc_limit: POOL_ENTRIES - 1,
            sets: b.sets,
            buffers: b.buffers,
            push: if b.pushed { dev.scratch.1 + PUSH_AT } else { 0 },
            null_buffers: b.null_buffers,
        }),
    };
    if matches!(dev.draws.load(Relaxed), 0 | 1 | 120 | 121) {
        describe_draw(dev.draws.load(Relaxed), &d, pipeline);
    }
    let before = b.words.len();
    if b.shadowed() {
        let mut r = b.recorder();
        r.draw(&d);
        let missed = core::mem::take(&mut r.shadow.violations);
        if missed > 0 {
            log!("vulkan: STATE CHECK - a skipped state group would have sent {missed} runs at draw {}",
                 dev.draws.load(Relaxed));
            dev.violations.fetch_add(missed as u64, Relaxed);
        }
        b.mark();
    } else {
        b.emit(&draw::draw_stream(&d));
    }
    dev.draws.fetch_add(1, Relaxed);
    dev.draw_words.fetch_add((b.words.len() - before) as u64, Relaxed);
}

/// A draw, said in full in the log: everything the card is told, and
/// what the vertex and constant buffers hold as it is recorded (the
/// values the previous frames left - a buffer this command buffer
/// updates first is shown as it was before). For a window that stays
/// empty while its clear shows, this is where the draw went.
fn describe_draw(n: u64, d: &draw::Draw<'_>, pipeline: &Pipeline) {
    let floats = |w: &[u32]| -> alloc::string::String {
        let mut out = alloc::string::String::new();
        for (i, x) in w.iter().enumerate() {
            if i > 0 { out.push(' '); }
            let f = f32::from_bits(*x);
            // Two decimals by hand: no float formatting in the DLL.
            let neg = f < 0.0;
            let a = if neg { -f } else { f };
            if !(a < 1.0e9) {
                out.push_str(&alloc::format!("{:#x}", x));
                continue;
            }
            let h = (a * 100.0 + 0.5) as u64;
            out.push_str(&alloc::format!("{}{}.{:02}", if neg { "-" } else { "" }, h / 100, h % 100));
        }
        out
    };
    let vp: alloc::vec::Vec<u32> = d.viewport.iter().map(|f| f.to_bits()).collect();
    log!("vulkan: draw {n}: {} vertices from {}, instances {:?}, indexed {}, topology {:#x}/{:#x}, \
          viewport {}, scissor {:?}, cull {:?} front {:#x}, target {:#x} {}x{} format {:#x}",
         d.vertex_count, d.first_vertex, d.instances, d.index.is_some(), d.topology, d.draw_topology,
         floats(&vp), d.scissor, d.cull, d.front_face, d.target.va, d.width, d.height, d.target_format);
    for (s, st) in d.streams.iter().enumerate() {
        let first = crate::device::card_words(st.va, 8).map(|w| floats(&w)).unwrap_or_default();
        log!("vulkan: draw {n}: stream {s} at {:#x}, {} bytes, stride {}, divisor {}; first vertex {first}",
             st.va, st.bytes, st.stride, st.divisor);
    }
    let attrs: alloc::vec::Vec<alloc::string::String> = pipeline.attributes.iter().enumerate()
        .filter(|(_, a)| **a != 0).map(|(i, a)| alloc::format!("{i}:{a:#x}")).collect();
    log!("vulkan: draw {n}: attributes {}; shaders vs {:#x} ({} regs) fs {:#x} ({} regs)",
         attrs.join(" "), d.vs_va, d.vs_registers, d.fs_va, d.fs_registers);
    if let Some(x) = &d.textures {
        for (k, (va, bytes)) in x.buffers.iter().enumerate() {
            if *bytes == 0 {
                continue;
            }
            let w = crate::device::card_words(*va, 16).map(|w| floats(&w)).unwrap_or_default();
            log!("vulkan: draw {n}: constant buffer {k} at {:#x}, {} bytes: {w}", va, bytes);
        }
        let sets: alloc::vec::Vec<alloc::string::String> = x.sets.iter().enumerate()
            .filter(|(_, s)| s.1 != 0).map(|(i, s)| alloc::format!("{i}:{:#x}+{}", s.0, s.1)).collect();
        log!("vulkan: draw {n}: sets {}, push {:#x}, null buffers {:#x}", sets.join(" "), x.push, x.null_buffers);
    } else {
        log!("vulkan: draw {n}: no descriptors bound");
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdDraw(
    cb: vk::CommandBuffer, vertex_count: u32, instances: u32, first_vertex: u32, first_instance: u32,
) {
    if let Some(b) = unsafe { buffer(cb) } {
        if vertex_count > 0 && instances > 0 {
            record_draw(b, first_vertex, vertex_count, (instances, first_instance), None);
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdDrawIndexed(
    cb: vk::CommandBuffer, index_count: u32, instances: u32, first_index: u32, vertex_offset: i32,
    first_instance: u32,
) {
    if let Some(b) = unsafe { buffer(cb) } {
        if index_count > 0 && instances > 0 {
            record_draw(b, 0, 0, (instances, first_instance), Some((first_index, index_count, vertex_offset)));
        }
    }
}

// ---- push constants and descriptor sets -----------------------------------

/// Push constants go into the stream where they are recorded, so each
/// draw reads the values pushed before it (see nvpush's push_constants).
fn push(b: &mut CommandBuffer, offset: u32, size: u32, values: *const c_void) {
    if offset % 4 != 0 || size % 4 != 0 || offset + size > 256 {
        log!("vulkan: push constants at {offset}+{size} - 256 bytes in whole words are held");
        return;
    }
    let data = unsafe { core::slice::from_raw_parts(values as *const u32, size as usize / 4) };
    let dev = unsafe { &*b.device };
    let (gr, va) = (dev.gr, dev.scratch.1 + PUSH_AT);
    if b.shadowed() {
        b.recorder().push_constants(gr, va, offset, data);
        b.mark();
    } else {
        b.emit(&draw::push_constants(gr, va, offset, data));
    }
    b.pushed = true;
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdPushConstants(
    cb: vk::CommandBuffer, _layout: vk::PipelineLayout, _stages: vk::ShaderStageFlags,
    offset: u32, size: u32, values: *const c_void,
) {
    if let Some(b) = unsafe { buffer(cb) } {
        push(b, offset, size, values);
    }
}

/// Maintenance 6's: the same, described by a structure.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdPushConstants2KHR(
    cb: vk::CommandBuffer, info: *const vk::PushConstantsInfoKHR<'_>,
) {
    if let Some(b) = unsafe { buffer(cb) } {
        let i = unsafe { &*info };
        push(b, i.offset, i.size, i.p_values);
    }
}

/// Sets bound: each set's memory as its constant buffer, and each of
/// its uniform buffers - read out of the set now, which Vulkan allows
/// since a bound set may not change until the commands are done (and
/// update-after-bind is refused for uniform buffers) - as constant
/// buffers of their own, at the slots the layout gave them. Dynamic
/// offsets are taken in order of set, binding and element.
fn bind_sets(b: &mut CommandBuffer, layout: vk::PipelineLayout, first: u32, sets: &[vk::DescriptorSet],
             offsets: &[u32]) {
    let layout = unsafe { object::<_, PipelineLayout>(layout) };
    let mut next_dynamic = 0usize;
    for (i, s) in sets.iter().enumerate() {
        let n = first as usize + i;
        if n >= draw::SETS {
            log!("vulkan: descriptor set {n} - {} are bound here", draw::SETS);
            break;
        }
        let Some(set) = (unsafe { object::<_, DescriptorSet>(*s) }) else {
            b.sets[n] = (0, 0);
            continue;
        };
        b.sets[n] = (set.gpu, set.shape.bytes);
        // Every dynamic descriptor of the set takes the next offset, in
        // binding order - storage buffers too, so a uniform buffer after
        // one gets its own.
        let mut taken: Vec<(u32, u32)> = Vec::new();
        for slot in &set.shape.slots {
            if slot.kind == vk::DescriptorType::UNIFORM_BUFFER_DYNAMIC
                || slot.kind == vk::DescriptorType::STORAGE_BUFFER_DYNAMIC
            {
                for e in 0..slot.count {
                    let o = offsets.get(next_dynamic).copied().unwrap_or(0);
                    next_dynamic += 1;
                    if slot.kind == vk::DescriptorType::UNIFORM_BUFFER_DYNAMIC {
                        taken.push((slot.binding * 0x1_0000 + e, o));
                    }
                }
            }
        }
        let Some(layout) = layout.as_ref() else { continue };
        for ub in layout.buffers.iter().filter(|u| u.set == n as u32) {
            let Some(slot) = set.shape.find(ub.binding) else { continue };
            for e in 0..ub.count {
                let (mut va, range) = uniform_buffer(set, slot, e);
                let k = ub.first + e as usize;
                if va == 0 {
                    // A null descriptor: bound invalid, read as zeros.
                    b.buffers[k] = (0, 0);
                    b.null_buffers |= 1 << k;
                    continue;
                }
                if let Some((_, o)) = taken.iter().find(|t| t.0 == ub.binding * 0x1_0000 + e) {
                    va += *o as u64;
                }
                // A constant buffer is at most 64 KiB; bound in 256-byte
                // steps, the alignment its address already keeps.
                let bytes = range.min(65536).next_multiple_of(256).min(65536) as u32;
                b.buffers[k] = (va, bytes);
                b.null_buffers &= !(1 << k);
            }
        }
    }
}

unsafe fn slice<'a, T>(at: *const T, n: u32) -> &'a [T] {
    if at.is_null() || n == 0 { &[] } else { unsafe { core::slice::from_raw_parts(at, n as usize) } }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdBindDescriptorSets(
    cb: vk::CommandBuffer, point: vk::PipelineBindPoint, layout: vk::PipelineLayout,
    first: u32, count: u32, sets: *const vk::DescriptorSet, dynamic: u32, offsets: *const u32,
) {
    let Some(b) = (unsafe { buffer(cb) }) else { return };
    if point != vk::PipelineBindPoint::GRAPHICS {
        return;
    }
    let (sets, offsets) = unsafe { (slice(sets, count), slice(offsets, dynamic)) };
    bind_sets(b, layout, first, sets, offsets);
}

/// Maintenance 6's: the stages say which bind points; only graphics
/// stages are drawn with here.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdBindDescriptorSets2KHR(
    cb: vk::CommandBuffer, info: *const vk::BindDescriptorSetsInfoKHR<'_>,
) {
    let Some(b) = (unsafe { buffer(cb) }) else { return };
    let i = unsafe { &*info };
    if !i.stage_flags.intersects(vk::ShaderStageFlags::ALL_GRAPHICS) {
        return;
    }
    let (sets, offsets) = unsafe {
        (slice(i.p_descriptor_sets, i.descriptor_set_count), slice(i.p_dynamic_offsets, i.dynamic_offset_count))
    };
    bind_sets(b, i.layout, i.first_set, sets, offsets);
}

// ---- transfers ---------------------------------------------------------------

/// One rectangle by the copy engine, and the queue held until it is
/// done: the word at `COPY_AT` zeroed by the channel itself, released
/// as one by the copy engine when its last line has landed, and waited
/// for before anything after it - the same order the desktop puts its
/// copies before its draws. Zeroing first makes it right however many
/// times a recorded buffer is submitted.
#[allow(clippy::too_many_arguments)]
fn copy(b: &mut CommandBuffer, src: u64, src_pitch: u32, dst: u64, dst_pitch: u32,
        line_bytes: u32, lines: u32) {
    let dev = unsafe { &*b.device };
    let word = dev.scratch.1 + COPY_AT;
    let mut w = Vec::with_capacity(32);
    w.extend_from_slice(&nvpush::gpfifo::release(word, 0));
    w.extend_from_slice(&nvpush::gpfifo::ce_copy_rect(
        dev.ce, src, src_pitch, dst, dst_pitch, line_bytes, lines, word, 1));
    w.extend_from_slice(&nvpush::gpfifo::acquire(word, 1));
    b.emit(&w);
}

/// Rows of 128 KiB, as NVK cuts them, then what is left.
const ROW: u64 = 128 * 1024;

fn copy_bytes(b: &mut CommandBuffer, from: u64, to: u64, size: u64) {
    let (rows, rest) = (size / ROW, size % ROW);
    if rows > 0 {
        copy(b, from, ROW as u32, to, ROW as u32, ROW as u32, rows as u32);
    }
    if rest > 0 {
        let done = rows * ROW;
        copy(b, from + done, rest as u32, to + done, rest as u32, rest as u32, 1);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdCopyBuffer(
    cb: vk::CommandBuffer, src: vk::Buffer, dst: vk::Buffer, count: u32, regions: *const vk::BufferCopy,
) {
    let Some(b) = (unsafe { buffer(cb) }) else { return };
    let (Some(s), Some(d)) = (unsafe { object::<_, Buffer>(src) }, unsafe { object::<_, Buffer>(dst) }) else {
        return;
    };
    let (s, d) = (s.gpu, d.gpu);
    for r in unsafe { slice(regions, count) } {
        copy_bytes(b, s + r.src_offset, d + r.dst_offset, r.size);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdCopyBuffer2(cb: vk::CommandBuffer, info: *const vk::CopyBufferInfo2<'_>) {
    let Some(b) = (unsafe { buffer(cb) }) else { return };
    let i = unsafe { &*info };
    let (Some(s), Some(d)) = (unsafe { object::<_, Buffer>(i.src_buffer) },
                              unsafe { object::<_, Buffer>(i.dst_buffer) }) else { return };
    let (s, d) = (s.gpu, d.gpu);
    for r in unsafe { slice(i.p_regions, i.region_count) } {
        copy_bytes(b, s + r.src_offset, d + r.dst_offset, r.size);
    }
}

/// Words from the command itself into a buffer: written by the 3D
/// engine in stream order (NVK's way for vkCmdUpdateBuffer), so what
/// follows sees them once a barrier has dropped the caches.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdUpdateBuffer(
    cb: vk::CommandBuffer, dst: vk::Buffer, offset: u64, size: u64, data: *const c_void,
) {
    let Some(b) = (unsafe { buffer(cb) }) else { return };
    let Some(buf) = (unsafe { object::<_, Buffer>(dst) }) else { return };
    let words = unsafe { core::slice::from_raw_parts(data as *const u32, size as usize / 4) };
    let gr = unsafe { (*b.device).gr };
    if b.shadowed() {
        b.recorder().inline_write(gr, buf.gpu + offset, words);
        b.mark();
    } else {
        b.emit(&nvpush::gpfifo::gr_inline_write(gr, buf.gpu + offset, words));
    }
}

/// Fill: the copy engine writing its remap constant, a 128 KiB row at a
/// time, held like a copy.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdFillBuffer(
    cb: vk::CommandBuffer, dst: vk::Buffer, offset: u64, size: u64, data: u32,
) {
    let Some(b) = (unsafe { buffer(cb) }) else { return };
    let Some(buf) = (unsafe { object::<_, Buffer>(dst) }) else { return };
    let size = if size == vk::WHOLE_SIZE { buf.size.saturating_sub(offset) & !3 } else { size };
    let at = buf.gpu + offset;
    let dev = unsafe { &*b.device };
    let (ce, word) = (dev.ce, dev.scratch.1 + COPY_AT);
    let (rows, rest) = (size / ROW, size % ROW);
    for (start, words, lines) in [(0, (ROW / 4) as u32, rows as u32), (rows * ROW, (rest / 4) as u32, 1)] {
        if words == 0 || lines == 0 {
            continue;
        }
        let mut w = Vec::with_capacity(36);
        w.extend_from_slice(&nvpush::gpfifo::release(word, 0));
        w.extend_from_slice(&nvpush::gpfifo::ce_fill_rect(ce, at + start, ROW as u32, words, lines,
                                                          data, word, 1));
        w.extend_from_slice(&nvpush::gpfifo::acquire(word, 1));
        b.emit(&w);
    }
}

/// A buffer region to or from an image: (buffer address, buffer row
/// pitch, image address, line bytes, lines).
fn buffer_image(buf: &Buffer, image: &Image, texel: u32, r: &vk::BufferImageCopy) -> (u64, u32, u64, u32, u32) {
    let row = if r.buffer_row_length == 0 { r.image_extent.width } else { r.buffer_row_length };
    let (x, y) = (r.image_offset.x.max(0) as u64, r.image_offset.y.max(0) as u64);
    (buf.gpu + r.buffer_offset, row * texel, image.gpu + y * image.pitch as u64 + x * texel as u64,
     r.image_extent.width * texel, r.image_extent.height)
}

fn region1(r: &vk::BufferImageCopy2<'_>) -> vk::BufferImageCopy {
    vk::BufferImageCopy {
        buffer_offset: r.buffer_offset, buffer_row_length: r.buffer_row_length,
        buffer_image_height: r.buffer_image_height, image_subresource: r.image_subresource,
        image_offset: r.image_offset, image_extent: r.image_extent,
    }
}

fn buffer_to_image(b: &mut CommandBuffer, src: vk::Buffer, dst: vk::Image, regions: &[vk::BufferImageCopy]) {
    let (Some(buf), Some(image)) = (unsafe { object::<_, Buffer>(src) }, unsafe { object::<_, Image>(dst) }) else {
        return;
    };
    let Some(texel) = texel_bytes(image.format) else { return };
    for r in regions {
        let (from, pitch, to, line, lines) = buffer_image(buf, image, texel, r);
        copy(b, from, pitch, to, image.pitch, line, lines);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdCopyBufferToImage(
    cb: vk::CommandBuffer, src: vk::Buffer, dst: vk::Image, _layout: vk::ImageLayout,
    count: u32, regions: *const vk::BufferImageCopy,
) {
    if let Some(b) = unsafe { buffer(cb) } {
        buffer_to_image(b, src, dst, unsafe { slice(regions, count) });
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdCopyBufferToImage2(
    cb: vk::CommandBuffer, info: *const vk::CopyBufferToImageInfo2<'_>,
) {
    let Some(b) = (unsafe { buffer(cb) }) else { return };
    let i = unsafe { &*info };
    let regions: Vec<vk::BufferImageCopy> =
        unsafe { slice(i.p_regions, i.region_count) }.iter().map(region1).collect();
    buffer_to_image(b, i.src_buffer, i.dst_image, &regions);
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdCopyImageToBuffer2(
    cb: vk::CommandBuffer, info: *const vk::CopyImageToBufferInfo2<'_>,
) {
    let Some(b) = (unsafe { buffer(cb) }) else { return };
    let i = unsafe { &*info };
    let (Some(image), Some(buf)) = (unsafe { object::<_, Image>(i.src_image) },
                                    unsafe { object::<_, Buffer>(i.dst_buffer) }) else { return };
    let Some(texel) = texel_bytes(image.format) else { return };
    for r in unsafe { slice(i.p_regions, i.region_count) } {
        let (to, pitch, from, line, lines) = buffer_image(buf, image, texel, &region1(r));
        copy(b, from, image.pitch, to, pitch, line, lines);
    }
}

/// Image to image: both are pitch-linear, so a rectangle of rows, for
/// images of the same texel size.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdCopyImage2(cb: vk::CommandBuffer, info: *const vk::CopyImageInfo2<'_>) {
    let Some(b) = (unsafe { buffer(cb) }) else { return };
    let i = unsafe { &*info };
    let (Some(src), Some(dst)) = (unsafe { object::<_, Image>(i.src_image) },
                                  unsafe { object::<_, Image>(i.dst_image) }) else { return };
    let (Some(texel), Some(dtexel)) = (texel_bytes(src.format), texel_bytes(dst.format)) else { return };
    if texel != dtexel {
        log!("vulkan: an image copy between texel sizes {texel} and {dtexel}");
        return;
    }
    for r in unsafe { slice(i.p_regions, i.region_count) } {
        let at = |image: &Image, o: vk::Offset3D| {
            image.gpu + o.y.max(0) as u64 * image.pitch as u64 + o.x.max(0) as u64 * texel as u64
        };
        let (from, to) = (at(src, r.src_offset), at(dst, r.dst_offset));
        copy(b, from, src.pitch, to, dst.pitch, r.extent.width * texel, r.extent.height);
    }
}

// ---- barriers ----------------------------------------------------------------

/// The queue runs in order, and every copy is waited for where it was
/// recorded; what a barrier adds is that the 3D engine forgets texels
/// it cached before the barrier, so a sample after it reads what was
/// written.
fn barrier(cb: vk::CommandBuffer) {
    let Some(b) = (unsafe { buffer(cb) }) else { return };
    let gr = unsafe { (*b.device).gr };
    if b.shadowed() {
        b.recorder().barrier(gr);
        b.mark();
    } else {
        b.emit(&draw::invalidate_texture_data(gr));
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdPipelineBarrier(
    cb: vk::CommandBuffer, _src: vk::PipelineStageFlags, _dst: vk::PipelineStageFlags,
    _dep: vk::DependencyFlags, _m: u32, _mb: *const vk::MemoryBarrier<'_>,
    _b: u32, _bb: *const vk::BufferMemoryBarrier<'_>, _i: u32, _ib: *const vk::ImageMemoryBarrier<'_>,
) {
    barrier(cb);
}

/// Synchronization 2's barrier: the same. Layout transitions change
/// nothing - every image is linear memory in one layout.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdPipelineBarrier2(cb: vk::CommandBuffer, _info: *const vk::DependencyInfo<'_>) {
    barrier(cb);
}
