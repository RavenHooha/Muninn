//! Command pools and buffers: recording is building pushbuffer words.
//!
//! A command buffer is the words the card will run, built as the program
//! records - nvpush's encodings, the same the desktop uses - and copied
//! into a slot the card can read when the queue submits it.

use crate::descriptor::{uniform_buffer, DescriptorSet};
use crate::device::{Buffer, Device, COPY_AT, PUSH_AT, REPORT_AT, ZERO_AT};
use crate::image::{texel_bytes, Image, ImageView, POOL_ENTRIES};
use crate::instance::Callbacks;
use crate::pipeline::{Pipeline, PipelineLayout};
use crate::{handle, log, object, release};
use alloc::vec::Vec;
use ash::vk;
use nvpush::gpfifo::{draw, ClearTarget};

pub struct CommandPool {
    device: *mut Device,
}

pub struct CommandBuffer {
    device: *mut Device,
    pub words: Vec<u32>,
    pipeline: *const Pipeline,
    target: Option<*const Image>,
    /// (card address, bytes left) of the bound vertex buffer.
    vertices: (u64, u32),
    viewport: Option<vk::Viewport>,
    /// (card address, bytes) of each bound descriptor set.
    sets: [(u64, u32); draw::SETS],
    /// (card address, bytes) of each bound uniform buffer.
    buffers: [(u64, u32); draw::BUFFERS],
    /// Whether anything was pushed: slot 0 is bound only then.
    pushed: bool,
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
        unsafe {
            *out.add(i) = handle(CommandBuffer {
                device: pool.device, words: Vec::new(), pipeline: core::ptr::null(),
                target: None, vertices: (0, 0), viewport: None, sets: [(0, 0); draw::SETS],
                buffers: [(0, 0); draw::BUFFERS], pushed: false,
            });
        }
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
            b.words.clear();
            b.target = None;
            b.pipeline = core::ptr::null();
            b.viewport = None;
            b.sets = [(0, 0); draw::SETS];
            b.buffers = [(0, 0); draw::BUFFERS];
            b.pushed = false;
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
    }
    vk::Result::SUCCESS
}

/// Rendering begins: the colour attachment is the target, and a CLEAR
/// load clears it with the 3D engine's own clear.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdBeginRendering(
    cb: vk::CommandBuffer, info: *const vk::RenderingInfo<'_>,
) {
    let (Some(b), Some(info)) = (unsafe { buffer(cb) }, unsafe { info.as_ref() }) else { return };
    if info.color_attachment_count == 0 {
        return;
    }
    let attachment = unsafe { &*info.p_color_attachments };
    let Some(view) = (unsafe { object::<_, ImageView>(attachment.image_view) }) else { return };
    let Some(image) = (unsafe { view.image.as_ref() }) else { return };
    if image.format != vk::Format::B8G8R8A8_UNORM {
        log!("vulkan: rendering into format {} - only B8G8R8A8 targets are drawn yet",
             image.format.as_raw());
        return;
    }
    b.target = Some(view.image);
    if attachment.load_op == vk::AttachmentLoadOp::CLEAR {
        let dev = unsafe { &*b.device };
        let c = unsafe { attachment.clear_value.color.float32 };
        let area = info.render_area;
        let target = ClearTarget { va: image.gpu, pitch: image.pitch, height: image.height };
        let words = nvpush::gpfifo::gr_clear(
            dev.gr, &target,
            (area.offset.x.max(0) as u32, area.offset.y.max(0) as u32,
             area.extent.width.min(image.width), area.extent.height.min(image.height)),
            [c[0].to_bits(), c[1].to_bits(), c[2].to_bits(), c[3].to_bits()],
            dev.scratch.1 + REPORT_AT, 0);
        b.words.extend_from_slice(&words);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdEndRendering(cb: vk::CommandBuffer) {
    if let Some(b) = unsafe { buffer(cb) } {
        b.target = None;
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdBindPipeline(
    cb: vk::CommandBuffer, _point: vk::PipelineBindPoint, p: vk::Pipeline,
) {
    if let Some(b) = unsafe { buffer(cb) } {
        b.pipeline = vk::Handle::as_raw(p) as *const Pipeline;
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdBindVertexBuffers(
    cb: vk::CommandBuffer, first: u32, count: u32, buffers: *const vk::Buffer,
    offsets: *const u64,
) {
    let Some(b) = (unsafe { buffer(cb) }) else { return };
    if first != 0 || count == 0 {
        return;
    }
    if let Some(buf) = unsafe { object::<_, Buffer>(*buffers) } {
        let offset = unsafe { *offsets };
        b.vertices = (buf.gpu + offset, buf.size.saturating_sub(offset) as u32);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdSetViewport(
    cb: vk::CommandBuffer, first: u32, count: u32, viewports: *const vk::Viewport,
) {
    if let Some(b) = unsafe { buffer(cb) } {
        if first == 0 && count > 0 {
            b.viewport = Some(unsafe { *viewports });
        }
    }
}

/// Scissors are not applied yet: draws cover the viewport.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdSetScissor(
    _cb: vk::CommandBuffer, _first: u32, _count: u32, _rects: *const vk::Rect2D,
) {
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdDraw(
    cb: vk::CommandBuffer, vertex_count: u32, _instances: u32, first_vertex: u32, _first_instance: u32,
) {
    let Some(b) = (unsafe { buffer(cb) }) else { return };
    let (Some(target), Some(pipeline)) = (b.target, unsafe { b.pipeline.as_ref() }) else {
        log!("vulkan: a draw outside rendering, or with no pipeline bound");
        return;
    };
    let image = unsafe { &*target };
    let dev = unsafe { &*b.device };
    let v = b.viewport.unwrap_or(vk::Viewport {
        x: 0.0, y: 0.0, width: image.width as f32, height: image.height as f32,
        min_depth: 0.0, max_depth: 1.0,
    });
    let words = draw::draw_stream(&draw::Draw {
        class_engine: dev.gr,
        target: ClearTarget { va: image.gpu, pitch: image.pitch, height: image.height },
        width: image.width,
        height: image.height,
        viewport: [v.x, v.y, v.width, v.height, v.min_depth, v.max_depth],
        zero_va: dev.scratch.1 + ZERO_AT,
        vertex_buffer_va: b.vertices.0,
        vertex_buffer_bytes: b.vertices.1,
        stride: pipeline.stride,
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
        semaphore_va: dev.scratch.1 + REPORT_AT + 16,
        payload: 0,
        textures: if b.pushed || b.sets.iter().chain(b.buffers.iter()).any(|s| s.1 != 0) {
            Some(draw::Textures {
                tic_va: dev.tic.mem.1, tic_limit: POOL_ENTRIES - 1,
                tsc_va: dev.tsc.mem.1, tsc_limit: POOL_ENTRIES - 1,
                sets: b.sets,
                buffers: b.buffers,
                push: if b.pushed { dev.scratch.1 + PUSH_AT } else { 0 },
            })
        } else {
            None
        },
    });
    b.words.extend_from_slice(&words);
}

/// Push constants go into the stream where they are recorded, so each
/// draw reads the values pushed before it (see nvpush's push_constants).
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdPushConstants(
    cb: vk::CommandBuffer, _layout: vk::PipelineLayout, _stages: vk::ShaderStageFlags,
    offset: u32, size: u32, values: *const core::ffi::c_void,
) {
    let Some(b) = (unsafe { buffer(cb) }) else { return };
    if offset % 4 != 0 || size % 4 != 0 || offset + size > 256 {
        log!("vulkan: push constants at {offset}+{size} - 256 bytes in whole words are held");
        return;
    }
    let data = unsafe { core::slice::from_raw_parts(values as *const u32, size as usize / 4) };
    let dev = unsafe { &*b.device };
    let words = draw::push_constants(dev.gr, dev.scratch.1 + PUSH_AT, offset, data);
    b.words.extend_from_slice(&words);
    b.pushed = true;
}

/// Sets bound: each set's memory as its constant buffer, and each of
/// its uniform buffers - read out of the set now, which Vulkan allows
/// since a bound set may not change until the commands are done - as
/// constant buffers of their own, at the slots the layout gave them.
/// Dynamic offsets are taken in order of set, binding and element.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdBindDescriptorSets(
    cb: vk::CommandBuffer, _point: vk::PipelineBindPoint, layout: vk::PipelineLayout,
    first: u32, count: u32, sets: *const vk::DescriptorSet, dynamic: u32, offsets: *const u32,
) {
    let Some(b) = (unsafe { buffer(cb) }) else { return };
    let layout = unsafe { object::<_, PipelineLayout>(layout) };
    let mut next_dynamic = 0u32;
    for i in 0..count as usize {
        let n = first as usize + i;
        if n >= draw::SETS {
            log!("vulkan: descriptor set {n} - {} are bound here", draw::SETS);
            break;
        }
        let Some(set) = (unsafe { object::<_, DescriptorSet>(*sets.add(i)) }) else {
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
                    let o = if next_dynamic < dynamic { unsafe { *offsets.add(next_dynamic as usize) } } else { 0 };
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
                if let Some((_, o)) = taken.iter().find(|t| t.0 == ub.binding * 0x1_0000 + e) {
                    va += *o as u64;
                }
                // A constant buffer is at most 64 KiB; bound in 256-byte
                // steps, the alignment its address already keeps.
                let bytes = range.min(65536).next_multiple_of(256).min(65536) as u32;
                b.buffers[ub.first + e as usize] = (va, bytes);
            }
        }
    }
}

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
    b.words.extend_from_slice(&nvpush::gpfifo::release(word, 0));
    b.words.extend_from_slice(&nvpush::gpfifo::ce_copy_rect(
        dev.ce, src, src_pitch, dst, dst_pitch, line_bytes, lines, word, 1));
    b.words.extend_from_slice(&nvpush::gpfifo::acquire(word, 1));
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
    for i in 0..count as usize {
        let r = unsafe { *regions.add(i) };
        // Rows of 128 KiB, as NVK cuts them, then what is left.
        const ROW: u64 = 128 * 1024;
        let (rows, rest) = (r.size / ROW, r.size % ROW);
        let (from, to) = (s + r.src_offset, d + r.dst_offset);
        if rows > 0 {
            copy(b, from, ROW as u32, to, ROW as u32, ROW as u32, rows as u32);
        }
        if rest > 0 {
            let done = rows * ROW;
            copy(b, from + done, rest as u32, to + done, rest as u32, rest as u32, 1);
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdCopyBufferToImage(
    cb: vk::CommandBuffer, src: vk::Buffer, dst: vk::Image, _layout: vk::ImageLayout,
    count: u32, regions: *const vk::BufferImageCopy,
) {
    let Some(b) = (unsafe { buffer(cb) }) else { return };
    let (Some(buf), Some(image)) = (unsafe { object::<_, Buffer>(src) }, unsafe { object::<_, Image>(dst) }) else {
        return;
    };
    let Some(texel) = texel_bytes(image.format) else { return };
    let (from, to, pitch) = (buf.gpu, image.gpu, image.pitch);
    for i in 0..count as usize {
        let r = unsafe { *regions.add(i) };
        let row = if r.buffer_row_length == 0 { r.image_extent.width } else { r.buffer_row_length };
        let (x, y) = (r.image_offset.x.max(0) as u64, r.image_offset.y.max(0) as u64);
        copy(b, from + r.buffer_offset, row * texel, to + y * pitch as u64 + x * texel as u64, pitch,
             r.image_extent.width * texel, r.image_extent.height);
    }
}

/// The queue runs in order, and every copy is waited for where it was
/// recorded; what a barrier adds is that the 3D engine forgets texels
/// it cached before the barrier, so a sample after it reads what was
/// written.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdPipelineBarrier(
    cb: vk::CommandBuffer, _src: vk::PipelineStageFlags, _dst: vk::PipelineStageFlags,
    _dep: vk::DependencyFlags, _m: u32, _mb: *const vk::MemoryBarrier<'_>,
    _b: u32, _bb: *const vk::BufferMemoryBarrier<'_>, _i: u32, _ib: *const vk::ImageMemoryBarrier<'_>,
) {
    let Some(b) = (unsafe { buffer(cb) }) else { return };
    let gr = unsafe { (*b.device).gr };
    b.words.extend_from_slice(&draw::invalidate_texture_data(gr));
}
