//! Command pools and buffers: recording is building pushbuffer words.
//!
//! A command buffer is the words the card will run, built as the program
//! records - nvpush's encodings, the same the desktop uses - and copied
//! into a slot the card can read when the queue submits it.

use crate::device::{Buffer, Device, REPORT_AT, ZERO_AT};
use crate::instance::Callbacks;
use crate::pipeline::Pipeline;
use crate::wsi::{Image, ImageView};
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
                target: None, vertices: (0, 0), viewport: None,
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
    });
    b.words.extend_from_slice(&words);
}

/// The queue runs in order and every submission ends with a wait for
/// idle, so a barrier between commands has nothing to add yet.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdPipelineBarrier(
    _cb: vk::CommandBuffer, _src: vk::PipelineStageFlags, _dst: vk::PipelineStageFlags,
    _dep: vk::DependencyFlags, _m: u32, _mb: *const vk::MemoryBarrier<'_>,
    _b: u32, _bb: *const vk::BufferMemoryBarrier<'_>, _i: u32, _ib: *const vk::ImageMemoryBarrier<'_>,
) {
}
