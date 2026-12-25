//! Layered rendering and geometry shaders on Muninn's Vulkan driver,
//! proved by readback.
//!
//! Every target is an optimal-tiling (block-linear) RGBA8 image of 8x8
//! texels with several layers. Each layer is read back whole through a
//! buffer and compared with what was worked out by hand: a line per
//! layer, wanted and got - the first pixel, and the first wrong one if
//! any - so one boot settles each.
//!
//! - **vertex shader layer, 2D array**: a pass over layers 1-4 of a
//!   six-layer image; a full-screen triangle per instance, the vertex
//!   shader writing gl_Layer (shaderOutputLayer) and gl_ViewportIndex 0
//!   (shaderOutputViewportIndex itself is not reported: one viewport).
//!   Layers 0, 1, 3 of the view are drawn, 2 is not; image layers 0 and
//!   5, outside the view, keep their colours. The pixel shader's colour
//!   names the layer twice - the vertex shader's flat output, and
//!   gl_Layer as the pixel shader reads it.
//! - **layered clears and depth**: four colour layers and four D32
//!   layers, both cleared by the pass's load op in every layer; a draw
//!   into layers 0 and 2 at depth 0.5, then a second draw into layers 0
//!   and 1 that the depth test must refuse in layer 0 only; then
//!   vkCmdClearAttachments of the left half of layers 1 and 2. Depth is
//!   read back too.
//! - **cube, level 1**: the six faces of a cube's second level drawn as
//!   a six-layer pass, level 0 untouched.
//! - **geometry shader, points to quads**: four points, each made two
//!   quads (two invocations) in the layer the point names.
//! - **geometry shader, pass-through in a loop**: two triangles, each
//!   sent to the layer one past its primitive id.
//!
//! Exit codes: 0 every case right; 3 no card or no desktop; 5 a case
//! came back wrong; 10 and up name the call that failed.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::vec::Vec;
use ash::vk;
use core::ffi::c_void;

type Handle = *mut c_void;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetStdHandle(which: u32) -> Handle;
    fn WriteConsoleA(handle: Handle, buffer: *const u8, to_write: u32,
                     written: *mut u32, reserved: *mut c_void) -> i32;
    fn ExitProcess(code: u32) -> !;
    fn GetProcessHeap() -> Handle;
    fn HeapAlloc(heap: Handle, flags: u32, bytes: usize) -> *mut c_void;
    fn HeapFree(heap: Handle, flags: u32, at: *mut c_void) -> i32;
}

type Cb = *const c_void;

#[link(name = "vulkan-1", kind = "raw-dylib")]
unsafe extern "system" {
    fn vkCreateInstance(info: *const vk::InstanceCreateInfo<'_>, cb: Cb, out: *mut vk::Instance) -> vk::Result;
    fn vkEnumeratePhysicalDevices(i: vk::Instance, n: *mut u32, out: *mut vk::PhysicalDevice) -> vk::Result;
    fn vkGetPhysicalDeviceFeatures2(p: vk::PhysicalDevice, out: *mut vk::PhysicalDeviceFeatures2<'_>);
    fn vkGetPhysicalDeviceProperties(p: vk::PhysicalDevice, out: *mut vk::PhysicalDeviceProperties);
    fn vkCreateDevice(p: vk::PhysicalDevice, info: *const vk::DeviceCreateInfo<'_>, cb: Cb,
                      out: *mut vk::Device) -> vk::Result;
    fn vkGetDeviceQueue(d: vk::Device, family: u32, index: u32, out: *mut vk::Queue);
    fn vkCreateImage(d: vk::Device, info: *const vk::ImageCreateInfo<'_>, cb: Cb, out: *mut vk::Image) -> vk::Result;
    fn vkGetImageMemoryRequirements(d: vk::Device, i: vk::Image, out: *mut vk::MemoryRequirements);
    fn vkBindImageMemory(d: vk::Device, i: vk::Image, m: vk::DeviceMemory, offset: u64) -> vk::Result;
    fn vkCreateImageView(d: vk::Device, info: *const vk::ImageViewCreateInfo<'_>, cb: Cb,
                         out: *mut vk::ImageView) -> vk::Result;
    fn vkCreateBuffer(d: vk::Device, info: *const vk::BufferCreateInfo<'_>, cb: Cb, out: *mut vk::Buffer) -> vk::Result;
    fn vkGetBufferMemoryRequirements(d: vk::Device, b: vk::Buffer, out: *mut vk::MemoryRequirements);
    fn vkAllocateMemory(d: vk::Device, info: *const vk::MemoryAllocateInfo<'_>, cb: Cb,
                        out: *mut vk::DeviceMemory) -> vk::Result;
    fn vkBindBufferMemory(d: vk::Device, b: vk::Buffer, m: vk::DeviceMemory, offset: u64) -> vk::Result;
    fn vkMapMemory(d: vk::Device, m: vk::DeviceMemory, offset: u64, size: u64, flags: vk::MemoryMapFlags,
                   out: *mut *mut c_void) -> vk::Result;
    fn vkCreateShaderModule(d: vk::Device, info: *const vk::ShaderModuleCreateInfo<'_>, cb: Cb,
                            out: *mut vk::ShaderModule) -> vk::Result;
    fn vkCreatePipelineLayout(d: vk::Device, info: *const vk::PipelineLayoutCreateInfo<'_>, cb: Cb,
                              out: *mut vk::PipelineLayout) -> vk::Result;
    fn vkCreateGraphicsPipelines(d: vk::Device, cache: vk::PipelineCache, n: u32,
                                 infos: *const vk::GraphicsPipelineCreateInfo<'_>, cb: Cb,
                                 out: *mut vk::Pipeline) -> vk::Result;
    fn vkCreateCommandPool(d: vk::Device, info: *const vk::CommandPoolCreateInfo<'_>, cb: Cb,
                           out: *mut vk::CommandPool) -> vk::Result;
    fn vkAllocateCommandBuffers(d: vk::Device, info: *const vk::CommandBufferAllocateInfo<'_>,
                                out: *mut vk::CommandBuffer) -> vk::Result;
    fn vkBeginCommandBuffer(c: vk::CommandBuffer, info: *const vk::CommandBufferBeginInfo<'_>) -> vk::Result;
    fn vkEndCommandBuffer(c: vk::CommandBuffer) -> vk::Result;
    fn vkCmdCopyImageToBuffer(c: vk::CommandBuffer, i: vk::Image, l: vk::ImageLayout, b: vk::Buffer, n: u32,
                              r: *const vk::BufferImageCopy);
    fn vkCmdClearColorImage(c: vk::CommandBuffer, i: vk::Image, l: vk::ImageLayout, v: *const vk::ClearColorValue,
                            n: u32, r: *const vk::ImageSubresourceRange);
    fn vkCmdClearAttachments(c: vk::CommandBuffer, n: u32, a: *const vk::ClearAttachment, rn: u32,
                             r: *const vk::ClearRect);
    fn vkCmdPipelineBarrier(c: vk::CommandBuffer, src: vk::PipelineStageFlags, dst: vk::PipelineStageFlags,
                            dep: vk::DependencyFlags, m: u32, mb: *const vk::MemoryBarrier<'_>, b: u32,
                            bb: *const vk::BufferMemoryBarrier<'_>, i: u32, ib: *const vk::ImageMemoryBarrier<'_>);
    fn vkCmdBeginRendering(c: vk::CommandBuffer, info: *const vk::RenderingInfo<'_>);
    fn vkCmdEndRendering(c: vk::CommandBuffer);
    fn vkCmdBindPipeline(c: vk::CommandBuffer, point: vk::PipelineBindPoint, p: vk::Pipeline);
    fn vkCmdPushConstants(c: vk::CommandBuffer, layout: vk::PipelineLayout, stages: vk::ShaderStageFlags,
                          offset: u32, size: u32, values: *const c_void);
    fn vkCmdSetViewport(c: vk::CommandBuffer, first: u32, n: u32, v: *const vk::Viewport);
    fn vkCmdSetScissor(c: vk::CommandBuffer, first: u32, n: u32, r: *const vk::Rect2D);
    fn vkCmdDraw(c: vk::CommandBuffer, vertices: u32, instances: u32, first: u32, first_instance: u32);
    fn vkQueueSubmit(q: vk::Queue, n: u32, s: *const vk::SubmitInfo<'_>, fence: vk::Fence) -> vk::Result;
    fn vkQueueWaitIdle(q: vk::Queue) -> vk::Result;
    fn vkDestroyDevice(d: vk::Device, cb: Cb);
}

// ---- the runtime this program brings ---------------------------------------

struct Heap;
unsafe impl core::alloc::GlobalAlloc for Heap {
    unsafe fn alloc(&self, l: core::alloc::Layout) -> *mut u8 {
        unsafe { HeapAlloc(GetProcessHeap(), 0, l.size().max(1)) as *mut u8 }
    }
    unsafe fn dealloc(&self, at: *mut u8, _: core::alloc::Layout) {
        unsafe { HeapFree(GetProcessHeap(), 0, at as *mut c_void) };
    }
}
#[global_allocator]
static HEAP: Heap = Heap;

#[unsafe(no_mangle)]
pub unsafe extern "C" fn memset(dst: *mut c_void, value: i32, n: usize) -> *mut c_void {
    let d = dst as *mut u8;
    unsafe { for i in 0..n { d.add(i).write_volatile(value as u8); } }
    dst
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn memcpy(dst: *mut c_void, src: *const c_void, n: usize) -> *mut c_void {
    let (d, s) = (dst as *mut u8, src as *const u8);
    unsafe { for i in 0..n { d.add(i).write_volatile(s.add(i).read_volatile()); } }
    dst
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn memcmp(a: *const c_void, b: *const c_void, n: usize) -> i32 {
    let (a, b) = (a as *const u8, b as *const u8);
    unsafe {
        for i in 0..n {
            let (x, y) = (a.add(i).read_volatile(), b.add(i).read_volatile());
            if x != y {
                return x as i32 - y as i32;
            }
        }
    }
    0
}

#[unsafe(no_mangle)]
pub static _fltused: i32 = 0;

#[unsafe(no_mangle)]
pub unsafe extern "C" fn strlen(s: *const core::ffi::c_char) -> usize {
    let mut n = 0;
    unsafe { while s.add(n).read_volatile() != 0 { n += 1; } }
    n
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __CxxFrameHandler3() -> ! {
    unsafe { ExitProcess(103) }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    unsafe { ExitProcess(101) }
}


fn say(text: &[u8]) {
    let mut written = 0u32;
    unsafe {
        WriteConsoleA(GetStdHandle(-11i32 as u32), text.as_ptr(), text.len() as u32,
                      &mut written, core::ptr::null_mut());
    }
}

fn number(mut v: u64) {
    let mut b = [0u8; 20];
    let mut n = b.len();
    loop {
        n -= 1;
        b[n] = b'0' + (v % 10) as u8;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    say(&b[n..]);
}

fn hex(v: u64) {
    let mut b = [0u8; 16];
    let mut n = b.len();
    let mut v = v;
    loop {
        n -= 1;
        let d = (v & 0xf) as u8;
        b[n] = if d < 10 { b'0' + d } else { b'a' + d - 10 };
        v >>= 4;
        if v == 0 {
            break;
        }
    }
    say(b"0x");
    say(&b[n..]);
}

/// A call that must succeed, or the program says which and stops.
fn check(r: vk::Result, code: u32, what: &[u8]) {
    if r != vk::Result::SUCCESS {
        say(b"  WRONG: ");
        say(what);
        say(b" returned ");
        number(r.as_raw() as i64 as u64 & 0xffff_ffff);
        say(b"\n");
        unsafe { ExitProcess(code) }
    }
}

fn words(bytes: &[u8]) -> Vec<u32> {
    bytes.chunks(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
}

// ---- what is drawn -----------------------------------------------------------

static LAYER_VERT: &[u8] = include_bytes!("../shaders/layer.vert.spv");
static LAYER_FRAG: &[u8] = include_bytes!("../shaders/layer.frag.spv");
static POINT_VERT: &[u8] = include_bytes!("../shaders/point.vert.spv");
static QUAD_GEOM: &[u8] = include_bytes!("../shaders/quad.geom.spv");
static TRI_VERT: &[u8] = include_bytes!("../shaders/tri.vert.spv");
static LOOP_GEOM: &[u8] = include_bytes!("../shaders/loop.geom.spv");
static COLOR_FRAG: &[u8] = include_bytes!("../shaders/color.frag.spv");

const RGBA8: vk::Format = vk::Format::R8G8B8A8_UNORM;
const D32: vk::Format = vk::Format::D32_SFLOAT;
const COLOR: vk::ImageAspectFlags = vk::ImageAspectFlags::COLOR;
const DEPTH: vk::ImageAspectFlags = vk::ImageAspectFlags::DEPTH;
/// Every target is 8x8.
const N: u32 = 8;
const LAYER_BYTES: u64 = (N * N * 4) as u64;

/// What layer.frag writes for the vertex shader's layer `l` (with its
/// mode's 8 per mode added) and gl_Layer `g`.
const fn drawn(l: u32, g: u32) -> [u8; 4] {
    [(16 + l) as u8, (32 + g) as u8, 200, 255]
}

/// A colour each untouched layer starts as: layer k's own.
const fn mark(k: u32) -> [u8; 4] {
    [(150 + 9 * k) as u8, (90 + 5 * k) as u8, (30 + 13 * k) as u8, 255]
}

fn clear(c: [u8; 4]) -> vk::ClearColorValue {
    vk::ClearColorValue { float32: [c[0] as f32 / 255.0, c[1] as f32 / 255.0, c[2] as f32 / 255.0,
                                    c[3] as f32 / 255.0] }
}

// ---- the plumbing ------------------------------------------------------------

struct Gpu {
    device: vk::Device,
    queue: vk::Queue,
    cmd: vk::CommandBuffer,
    layout: vk::PipelineLayout,
}

unsafe fn memory_for(g: &Gpu, req: &vk::MemoryRequirements, code: u32) -> vk::DeviceMemory {
    let mut m = vk::DeviceMemory::null();
    unsafe {
        check(vkAllocateMemory(g.device, &vk::MemoryAllocateInfo {
            allocation_size: req.size, memory_type_index: 0, ..Default::default() }, core::ptr::null(), &mut m),
              code, b"vkAllocateMemory");
    }
    m
}

/// A buffer both sides see: the buffer and where the program sees it.
unsafe fn host_buffer(g: &Gpu, bytes: u64) -> (vk::Buffer, *mut u8) {
    let null = core::ptr::null();
    let mut b = vk::Buffer::null();
    unsafe {
        check(vkCreateBuffer(g.device, &vk::BufferCreateInfo {
            size: bytes, usage: vk::BufferUsageFlags::TRANSFER_SRC | vk::BufferUsageFlags::TRANSFER_DST,
            ..Default::default() }, null, &mut b), 15, b"vkCreateBuffer");
        let mut req = vk::MemoryRequirements::default();
        vkGetBufferMemoryRequirements(g.device, b, &mut req);
        let m = memory_for(g, &req, 16);
        check(vkBindBufferMemory(g.device, b, m, 0), 17, b"vkBindBufferMemory");
        let mut p: *mut c_void = core::ptr::null_mut();
        check(vkMapMemory(g.device, m, 0, bytes, vk::MemoryMapFlags::empty(), &mut p), 18, b"vkMapMemory");
        (b, p as *mut u8)
    }
}

/// An 8x8 image of optimal tiling, its memory bound.
unsafe fn image(g: &Gpu, format: vk::Format, levels: u32, layers: u32, flags: vk::ImageCreateFlags,
                usage: vk::ImageUsageFlags) -> vk::Image {
    let null = core::ptr::null();
    let mut i = vk::Image::null();
    unsafe {
        check(vkCreateImage(g.device, &vk::ImageCreateInfo {
            flags, image_type: vk::ImageType::TYPE_2D, format,
            extent: vk::Extent3D { width: N, height: N, depth: 1 },
            mip_levels: levels, array_layers: layers, samples: vk::SampleCountFlags::TYPE_1,
            tiling: vk::ImageTiling::OPTIMAL, usage, ..Default::default() }, null, &mut i), 20, b"vkCreateImage");
        let mut req = vk::MemoryRequirements::default();
        vkGetImageMemoryRequirements(g.device, i, &mut req);
        let m = memory_for(g, &req, 21);
        check(vkBindImageMemory(g.device, i, m, 0), 22, b"vkBindImageMemory");
    }
    i
}

const TARGET: vk::ImageUsageFlags = vk::ImageUsageFlags::from_raw(
    vk::ImageUsageFlags::COLOR_ATTACHMENT.as_raw() | vk::ImageUsageFlags::TRANSFER_DST.as_raw()
        | vk::ImageUsageFlags::TRANSFER_SRC.as_raw());
const DEPTH_TARGET: vk::ImageUsageFlags = vk::ImageUsageFlags::from_raw(
    vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT.as_raw() | vk::ImageUsageFlags::TRANSFER_SRC.as_raw());

/// A 2D-array view of `layers` (first, count) of level `level`.
unsafe fn view(g: &Gpu, image: vk::Image, format: vk::Format, aspect: vk::ImageAspectFlags, level: u32,
               layers: (u32, u32)) -> vk::ImageView {
    let mut v = vk::ImageView::null();
    unsafe {
        check(vkCreateImageView(g.device, &vk::ImageViewCreateInfo {
            image, view_type: vk::ImageViewType::TYPE_2D_ARRAY, format,
            subresource_range: range(aspect, (level, 1), layers),
            ..Default::default() }, core::ptr::null(), &mut v), 23, b"vkCreateImageView");
    }
    v
}

fn range(aspect: vk::ImageAspectFlags, levels: (u32, u32), layers: (u32, u32)) -> vk::ImageSubresourceRange {
    vk::ImageSubresourceRange {
        aspect_mask: aspect, base_mip_level: levels.0, level_count: levels.1,
        base_array_layer: layers.0, layer_count: layers.1,
    }
}

/// Everything since the last barrier is done and seen by what follows.
unsafe fn barrier(g: &Gpu) {
    let mb = vk::MemoryBarrier {
        src_access_mask: vk::AccessFlags::MEMORY_WRITE, dst_access_mask: vk::AccessFlags::MEMORY_READ,
        ..Default::default()
    };
    unsafe {
        vkCmdPipelineBarrier(g.cmd, vk::PipelineStageFlags::ALL_COMMANDS, vk::PipelineStageFlags::ALL_COMMANDS,
                             vk::DependencyFlags::empty(), 1, &mb, 0, core::ptr::null(), 0, core::ptr::null());
    }
}

unsafe fn begin(g: &Gpu) {
    unsafe {
        check(vkBeginCommandBuffer(g.cmd, &vk::CommandBufferBeginInfo::default()), 30, b"vkBeginCommandBuffer");
    }
}

unsafe fn submit(g: &Gpu) {
    unsafe {
        check(vkEndCommandBuffer(g.cmd), 31, b"vkEndCommandBuffer");
        check(vkQueueSubmit(g.queue, 1, &vk::SubmitInfo {
            command_buffer_count: 1, p_command_buffers: &g.cmd, ..Default::default() }, vk::Fence::null()),
              32, b"vkQueueSubmit");
        check(vkQueueWaitIdle(g.queue), 33, b"vkQueueWaitIdle");
    }
}

/// Every layer of `layers` of level `level` (whose side is `side`) into
/// the buffer at `offset`, layer after layer, `texel` bytes a texel.
unsafe fn read_back(g: &Gpu, image: vk::Image, aspect: vk::ImageAspectFlags, level: u32, layers: u32, side: u32,
                    buffer: vk::Buffer, offset: u64) {
    let r = vk::BufferImageCopy {
        buffer_offset: offset, buffer_row_length: 0, buffer_image_height: 0,
        image_subresource: vk::ImageSubresourceLayers {
            aspect_mask: aspect, mip_level: level, base_array_layer: 0, layer_count: layers,
        },
        image_offset: vk::Offset3D::default(),
        image_extent: vk::Extent3D { width: side, height: side, depth: 1 },
    };
    unsafe { vkCmdCopyImageToBuffer(g.cmd, image, vk::ImageLayout::TRANSFER_SRC_OPTIMAL, buffer, 1, &r) };
}

/// Each layer of an image cleared to its own mark, outside any pass.
unsafe fn mark_layers(g: &Gpu, image: vk::Image, levels: u32, layers: u32) {
    for k in 0..layers {
        let c = clear(mark(k));
        let r = range(COLOR, (0, levels), (k, 1));
        unsafe { vkCmdClearColorImage(g.cmd, image, vk::ImageLayout::TRANSFER_DST_OPTIMAL, &c, 1, &r) };
    }
}

/// One layer of a readback against what it should be, pixel by pixel:
/// a line naming the layer, how many pixels are right, the first
/// pixel wanted and got, and the first wrong one if there is one.
/// Pixels `want` gives None for are not judged (on a triangle's edge).
unsafe fn judge(name: &[u8], layer: u32, at: *const u8, side: u32, want: &dyn Fn(u32, u32) -> Option<[u8; 4]>) -> bool {
    let got = |x: u32, y: u32| -> [u8; 4] {
        let p = unsafe { at.add(((y * side + x) * 4) as usize) };
        unsafe { [p.read_volatile(), p.add(1).read_volatile(), p.add(2).read_volatile(), p.add(3).read_volatile()] }
    };
    let (mut right, mut judged) = (0u32, 0u32);
    let mut wrong: Option<(u32, u32, [u8; 4], [u8; 4])> = None;
    for y in 0..side {
        for x in 0..side {
            let Some(w) = want(x, y) else { continue };
            judged += 1;
            let g = got(x, y);
            if g == w {
                right += 1;
            } else if wrong.is_none() {
                wrong = Some((x, y, w, g));
            }
        }
    }
    let px = |c: [u8; 4]| for v in c { say(b" "); number(v as u64); };
    say(b"  ");
    say(name);
    say(b", layer ");
    number(layer as u64);
    say(b": ");
    number(right as u64);
    say(b" of ");
    number(judged as u64);
    say(b" pixels; (0,0) want");
    match want(0, 0) {
        Some(w) => px(w),
        None => say(b" (not judged)"),
    }
    say(b" got");
    px(got(0, 0));
    if let Some((x, y, w, g)) = wrong {
        say(b"; first wrong (");
        number(x as u64);
        say(b",");
        number(y as u64);
        say(b") want");
        px(w);
        say(b" got");
        px(g);
    }
    let ok = right == judged;
    say(if ok { b" - ok\n" } else { b" - WRONG\n" });
    ok
}

unsafe fn module(g: &Gpu, code: &[u8], what: &[u8]) -> vk::ShaderModule {
    let w = words(code);
    let mut m = vk::ShaderModule::null();
    unsafe {
        check(vkCreateShaderModule(g.device, &vk::ShaderModuleCreateInfo {
            code_size: code.len(), p_code: w.as_ptr(), ..Default::default() }, core::ptr::null(), &mut m),
              48, what);
    }
    m
}

/// A pipeline of a vertex shader, perhaps a geometry shader, and a pixel
/// shader, drawing `topology` into RGBA8 - and with `depth`, into D32
/// with the test LESS and writes on. None, said, if it is refused.
unsafe fn pipeline(g: &Gpu, name: &[u8], vs: &[u8], gs: Option<&[u8]>, fs: &[u8], topology: vk::PrimitiveTopology,
                   depth: bool) -> Option<vk::Pipeline> {
    let null = core::ptr::null();
    let vertex_input = vk::PipelineVertexInputStateCreateInfo::default();
    let assembly = vk::PipelineInputAssemblyStateCreateInfo { topology, ..Default::default() };
    let viewport_state = vk::PipelineViewportStateCreateInfo { viewport_count: 1, scissor_count: 1, ..Default::default() };
    let raster = vk::PipelineRasterizationStateCreateInfo {
        polygon_mode: vk::PolygonMode::FILL, cull_mode: vk::CullModeFlags::NONE, line_width: 1.0, ..Default::default()
    };
    let multisample = vk::PipelineMultisampleStateCreateInfo {
        rasterization_samples: vk::SampleCountFlags::TYPE_1, ..Default::default()
    };
    let blend_attachment = vk::PipelineColorBlendAttachmentState {
        color_write_mask: vk::ColorComponentFlags::RGBA, ..Default::default()
    };
    let blend = vk::PipelineColorBlendStateCreateInfo {
        attachment_count: 1, p_attachments: &blend_attachment, ..Default::default()
    };
    let ds = vk::PipelineDepthStencilStateCreateInfo {
        depth_test_enable: depth as u32, depth_write_enable: depth as u32,
        depth_compare_op: vk::CompareOp::LESS, ..Default::default()
    };
    let dynamic = [vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR];
    let dynamic_state = vk::PipelineDynamicStateCreateInfo {
        dynamic_state_count: 2, p_dynamic_states: dynamic.as_ptr(), ..Default::default()
    };
    let mut stages = Vec::new();
    unsafe {
        stages.push(vk::PipelineShaderStageCreateInfo {
            stage: vk::ShaderStageFlags::VERTEX, module: module(g, vs, b"vkCreateShaderModule (vertex)"),
            p_name: c"main".as_ptr(), ..Default::default() });
        if let Some(gs) = gs {
            stages.push(vk::PipelineShaderStageCreateInfo {
                stage: vk::ShaderStageFlags::GEOMETRY, module: module(g, gs, b"vkCreateShaderModule (geometry)"),
                p_name: c"main".as_ptr(), ..Default::default() });
        }
        stages.push(vk::PipelineShaderStageCreateInfo {
            stage: vk::ShaderStageFlags::FRAGMENT, module: module(g, fs, b"vkCreateShaderModule (fragment)"),
            p_name: c"main".as_ptr(), ..Default::default() });
    }
    let colour = RGBA8;
    let mut rendering = vk::PipelineRenderingCreateInfo {
        color_attachment_count: 1, p_color_attachment_formats: &colour,
        depth_attachment_format: if depth { D32 } else { vk::Format::UNDEFINED }, ..Default::default()
    };
    let info = vk::GraphicsPipelineCreateInfo {
        p_next: &mut rendering as *mut _ as *const c_void,
        stage_count: stages.len() as u32, p_stages: stages.as_ptr(),
        p_vertex_input_state: &vertex_input, p_input_assembly_state: &assembly,
        p_viewport_state: &viewport_state, p_rasterization_state: &raster,
        p_multisample_state: &multisample, p_color_blend_state: &blend, p_depth_stencil_state: &ds,
        p_dynamic_state: &dynamic_state, layout: g.layout,
        ..Default::default()
    };
    let mut p = vk::Pipeline::null();
    let r = unsafe { vkCreateGraphicsPipelines(g.device, vk::PipelineCache::null(), 1, &info, null, &mut p) };
    if r != vk::Result::SUCCESS {
        say(b"  WRONG: the ");
        say(name);
        say(b" pipeline was refused - result ");
        number(r.as_raw() as i64 as u64 & 0xffff_ffff);
        say(b"\n");
        return None;
    }
    Some(p)
}

/// A pass over `layers` layers of a colour view (and a depth view), the
/// viewport and scissor its `side`, loading or clearing as given.
unsafe fn pass(g: &Gpu, colour: vk::ImageView, depth: Option<vk::ImageView>, layers: u32, side: u32,
               load: Option<[u8; 4]>) {
    let attachment = vk::RenderingAttachmentInfo {
        image_view: colour, image_layout: vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
        load_op: if load.is_some() { vk::AttachmentLoadOp::CLEAR } else { vk::AttachmentLoadOp::LOAD },
        store_op: vk::AttachmentStoreOp::STORE,
        clear_value: vk::ClearValue { color: clear(load.unwrap_or([0; 4])) },
        ..Default::default()
    };
    let depth_attachment = vk::RenderingAttachmentInfo {
        image_view: depth.unwrap_or(vk::ImageView::null()),
        image_layout: vk::ImageLayout::DEPTH_ATTACHMENT_OPTIMAL,
        load_op: vk::AttachmentLoadOp::CLEAR, store_op: vk::AttachmentStoreOp::STORE,
        clear_value: vk::ClearValue { depth_stencil: vk::ClearDepthStencilValue { depth: 1.0, stencil: 0 } },
        ..Default::default()
    };
    let whole = vk::Rect2D { offset: vk::Offset2D { x: 0, y: 0 }, extent: vk::Extent2D { width: side, height: side } };
    unsafe {
        vkCmdBeginRendering(g.cmd, &vk::RenderingInfo {
            render_area: whole, layer_count: layers, color_attachment_count: 1, p_color_attachments: &attachment,
            p_depth_attachment: if depth.is_some() { &depth_attachment } else { core::ptr::null() },
            ..Default::default()
        });
        vkCmdSetViewport(g.cmd, 0, 1, &vk::Viewport {
            x: 0.0, y: 0.0, width: side as f32, height: side as f32, min_depth: 0.0, max_depth: 1.0 });
        vkCmdSetScissor(g.cmd, 0, 1, &whole);
    }
}

/// The full-screen triangle into `count` layers from `base`, in `mode`.
unsafe fn layers_draw(g: &Gpu, base: u32, count: u32, mode: u32) {
    let push = [base, mode];
    unsafe {
        vkCmdPushConstants(g.cmd, g.layout, vk::ShaderStageFlags::VERTEX, 0, 8, push.as_ptr() as *const c_void);
        vkCmdDraw(g.cmd, 3, count, 0, 0);
    }
}

// ---- the cases ---------------------------------------------------------------

/// The vertex shader's layer into a view of layers 1-4 of six; the
/// cube's second level; layered clears and depth.
#[inline(never)]
unsafe fn vertex_layers(g: &Gpu) -> bool {
    let mut right = true;
    unsafe {
        let Some(p) = pipeline(g, b"layer", LAYER_VERT, None, LAYER_FRAG, vk::PrimitiveTopology::TRIANGLE_LIST, false)
        else { return false };
        let Some(pd) = pipeline(g, b"layer with depth", LAYER_VERT, None, LAYER_FRAG,
                                vk::PrimitiveTopology::TRIANGLE_LIST, true)
        else { return false };
        let (rb, at) = host_buffer(g, 64 * 1024);
        let arr = image(g, RGBA8, 1, 6, vk::ImageCreateFlags::empty(), TARGET);
        let cube = image(g, RGBA8, 2, 6, vk::ImageCreateFlags::CUBE_COMPATIBLE, TARGET);
        let four = image(g, RGBA8, 1, 4, vk::ImageCreateFlags::empty(), TARGET);
        let depth = image(g, D32, 1, 4, vk::ImageCreateFlags::empty(), DEPTH_TARGET);

        begin(g);
        mark_layers(g, arr, 1, 6);
        mark_layers(g, cube, 2, 6);
        barrier(g);
        // Layers 1-4 of the array: view layers 0 and 1, then 3.
        pass(g, view(g, arr, RGBA8, COLOR, 0, (1, 4)), None, 4, N, None);
        vkCmdBindPipeline(g.cmd, vk::PipelineBindPoint::GRAPHICS, p);
        layers_draw(g, 0, 2, 0);
        layers_draw(g, 3, 1, 0);
        vkCmdEndRendering(g.cmd);
        // The cube's level 1, every face.
        pass(g, view(g, cube, RGBA8, COLOR, 1, (0, 6)), None, 6, N / 2, None);
        layers_draw(g, 0, 6, 0);
        vkCmdEndRendering(g.cmd);
        // Four layers cleared by the load op, colour and depth; drawn,
        // depth-tested, partly cleared again.
        pass(g, view(g, four, RGBA8, COLOR, 0, (0, 4)), Some(view(g, depth, D32, DEPTH, 0, (0, 4))), 4, N,
             Some([10, 20, 30, 40]));
        vkCmdBindPipeline(g.cmd, vk::PipelineBindPoint::GRAPHICS, pd);
        layers_draw(g, 0, 1, 0);
        layers_draw(g, 2, 1, 0);
        layers_draw(g, 0, 2, 1);
        let ca = vk::ClearAttachment { aspect_mask: COLOR, color_attachment: 0,
                                       clear_value: vk::ClearValue { color: clear([70, 80, 90, 100]) } };
        let cr = vk::ClearRect {
            rect: vk::Rect2D { offset: vk::Offset2D { x: 0, y: 0 }, extent: vk::Extent2D { width: N / 2, height: N } },
            base_array_layer: 1, layer_count: 2,
        };
        vkCmdClearAttachments(g.cmd, 1, &ca, 1, &cr);
        vkCmdEndRendering(g.cmd);
        barrier(g);
        read_back(g, arr, COLOR, 0, 6, N, rb, 0);
        read_back(g, cube, COLOR, 0, 6, N, rb, 6 * LAYER_BYTES);
        read_back(g, cube, COLOR, 1, 6, N / 2, rb, 12 * LAYER_BYTES);
        read_back(g, four, COLOR, 0, 4, N, rb, 16 * LAYER_BYTES);
        read_back(g, depth, DEPTH, 0, 4, N, rb, 20 * LAYER_BYTES);
        submit(g);

        let layer = |k: u64| at.add((k * LAYER_BYTES) as usize) as *const u8;
        // The array: image layer k is view layer k - 1.
        for k in 0..6u32 {
            let want = match k {
                1 | 2 | 4 => drawn(k - 1, k - 1),
                _ => mark(k),
            };
            right &= judge(b"vertex shader layer, 2D array (view of layers 1-4)", k, layer(k as u64), N,
                           &|_, _| Some(want));
        }
        for k in 0..6u32 {
            right &= judge(b"cube level 0, untouched", k, layer(6 + k as u64), N, &|_, _| Some(mark(k)));
        }
        let small = |k: u32| at.add((12 * LAYER_BYTES + (k * (N / 2) * (N / 2) * 4) as u64) as usize) as *const u8;
        for k in 0..6u32 {
            right &= judge(b"cube level 1, the face the vertex shader named", k, small(k), N / 2,
                           &|_, _| Some(drawn(k, k)));
        }
        let c = [10u8, 20, 30, 40];
        let d = [70u8, 80, 90, 100];
        for k in 0..4u32 {
            let want = move |x: u32, _y: u32| -> Option<[u8; 4]> {
                Some(match (k, x < N / 2) {
                    (0, _) => drawn(0, 0),
                    (1, true) | (2, true) => d,
                    (1, false) => drawn(9, 1),
                    (2, false) => drawn(2, 2),
                    _ => c,
                })
            };
            right &= judge(b"load-op clear, depth-tested draws, vkCmdClearAttachments", k, layer(16 + k as u64), N,
                           &want);
        }
        // Depth: 0.5 where a draw passed (layers 0, 1, 2), 1.0 in layer 3.
        for k in 0..4u32 {
            let p = at.add((20 * LAYER_BYTES + (k * N * N * 4) as u64) as usize) as *const u8;
            let v = u32::from_le_bytes([p.read_volatile(), p.add(1).read_volatile(), p.add(2).read_volatile(),
                                        p.add(3).read_volatile()]);
            let mut same = true;
            for i in 0..(N * N) as usize {
                let q = p.add(4 * i);
                let w = u32::from_le_bytes([q.read_volatile(), q.add(1).read_volatile(), q.add(2).read_volatile(),
                                            q.add(3).read_volatile()]);
                same &= w == v;
            }
            let want = if k == 3 { 1.0f32 } else { 0.5 }.to_bits();
            let ok = same && v == want;
            say(b"  layered depth, layer ");
            number(k as u64);
            say(b": want ");
            hex(want as u64);
            say(b" in every pixel, got ");
            hex(v as u64);
            say(if same { b" in every pixel" } else { b" at (0,0), others differ" });
            say(if ok { b" - ok\n" } else { b" - WRONG\n" });
            right &= ok;
        }
    }
    right
}

/// The geometry shaders: points to quads with two invocations, and a
/// pass-through in a loop that routes primitives to layers.
#[inline(never)]
unsafe fn geometry(g: &Gpu) -> bool {
    let mut right = true;
    unsafe {
        let Some(quads) = pipeline(g, b"points-to-quads geometry", POINT_VERT, Some(QUAD_GEOM), COLOR_FRAG,
                                   vk::PrimitiveTopology::POINT_LIST, false)
        else { return false };
        let Some(through) = pipeline(g, b"pass-through geometry", TRI_VERT, Some(LOOP_GEOM), COLOR_FRAG,
                                     vk::PrimitiveTopology::TRIANGLE_LIST, false)
        else { return false };
        let (rb, at) = host_buffer(g, 16 * 1024);
        let a = image(g, RGBA8, 1, 4, vk::ImageCreateFlags::empty(), TARGET);
        let b = image(g, RGBA8, 1, 4, vk::ImageCreateFlags::empty(), TARGET);
        begin(g);
        pass(g, view(g, a, RGBA8, COLOR, 0, (0, 4)), None, 4, N, Some([0, 0, 0, 0]));
        vkCmdBindPipeline(g.cmd, vk::PipelineBindPoint::GRAPHICS, quads);
        vkCmdDraw(g.cmd, 4, 1, 0, 0);
        vkCmdEndRendering(g.cmd);
        pass(g, view(g, b, RGBA8, COLOR, 0, (0, 4)), None, 4, N, Some(mark(7)));
        vkCmdBindPipeline(g.cmd, vk::PipelineBindPoint::GRAPHICS, through);
        vkCmdDraw(g.cmd, 6, 1, 0, 0);
        vkCmdEndRendering(g.cmd);
        barrier(g);
        read_back(g, a, COLOR, 0, 4, N, rb, 0);
        read_back(g, b, COLOR, 0, 4, N, rb, 4 * LAYER_BYTES);
        submit(g);

        let layer = |k: u64| at.add((k * LAYER_BYTES) as usize) as *const u8;
        // Point k (quadrant: x half bit 0, y half bit 1) in layer k: the
        // first invocation's quad over pixels 0-1 of the quadrant on
        // both axes, the second's over 2-3; the rest black.
        for k in 0..4u32 {
            let want = move |x: u32, y: u32| -> Option<[u8; 4]> {
                let (qx, qy) = ((k & 1) * 4, ((k >> 1) & 1) * 4);
                if x < qx || x >= qx + 4 || y < qy || y >= qy + 4 {
                    return Some([0; 4]);
                }
                let (lx, ly) = (x - qx, y - qy);
                Some(match (lx / 2, ly / 2) {
                    (0, 0) => [(40 + 10 * k) as u8, (100 + k) as u8, 60, 255],
                    (1, 1) => [(40 + 10 * k) as u8, (100 + k) as u8, 160, 255],
                    _ => [0; 4],
                })
            };
            right &= judge(b"geometry shader, points to quads, two invocations", k, layer(k as u64), N, &want);
        }
        // Triangle 0 (above the diagonal) to layer 1, triangle 1 to
        // layer 2; layers 0 and 3 untouched. Pixels whose centre is on
        // the diagonal are not judged.
        for k in 0..4u32 {
            let want = move |x: u32, y: u32| -> Option<[u8; 4]> {
                let first = x + y < 7;
                if x + y == 7 && (k == 1 || k == 2) {
                    return None;
                }
                Some(match (k, first) {
                    (1, true) => [3, 0, 80, 255],
                    (2, false) => [10, 0, 100, 255],
                    _ => mark(7),
                })
            };
            right &= judge(b"geometry shader, pass-through loop, primitive n to layer n + 1", k,
                           layer(4 + k as u64), N, &want);
        }
    }
    right
}

#[unsafe(no_mangle)]
pub extern "win64" fn start() -> ! {
    say(b"vklayer: layers chosen by the vertex and geometry shaders, layered clears and depth - every layer read back\n");
    let null = core::ptr::null();
    unsafe {
        let app = vk::ApplicationInfo {
            p_application_name: c"vklayer".as_ptr(),
            api_version: vk::make_api_version(0, 1, 3, 0),
            ..Default::default()
        };
        let mut instance = vk::Instance::null();
        check(vkCreateInstance(&vk::InstanceCreateInfo { p_application_info: &app, ..Default::default() },
                               null, &mut instance), 10, b"vkCreateInstance");
        let mut n = 1u32;
        let mut physical = vk::PhysicalDevice::null();
        check(vkEnumeratePhysicalDevices(instance, &mut n, &mut physical), 11, b"vkEnumeratePhysicalDevices");

        // What the device says it does: the two output features, the
        // geometry stage, and enough framebuffer layers.
        let mut v12q = vk::PhysicalDeviceVulkan12Features::default();
        let mut f2 = vk::PhysicalDeviceFeatures2 { p_next: &mut v12q as *mut _ as *mut c_void, ..Default::default() };
        vkGetPhysicalDeviceFeatures2(physical, &mut f2);
        let mut props = vk::PhysicalDeviceProperties::default();
        vkGetPhysicalDeviceProperties(physical, &mut props);
        // shaderOutputViewportIndex is not reported while only the first
        // viewport is programmed; the shader still writes index 0.
        let offered = v12q.shader_output_layer == vk::TRUE
            && f2.features.geometry_shader == vk::TRUE && props.limits.max_framebuffer_layers >= 6
            && props.limits.max_geometry_output_vertices >= 4 && props.limits.max_geometry_shader_invocations >= 2;
        say(b"  features: shaderOutputLayer ");
        number(v12q.shader_output_layer as u64);
        say(b", shaderOutputViewportIndex ");
        number(v12q.shader_output_viewport_index as u64);
        say(b", geometryShader ");
        number(f2.features.geometry_shader as u64);
        say(b", maxFramebufferLayers ");
        number(props.limits.max_framebuffer_layers as u64);
        say(b", maxGeometryOutputVertices ");
        number(props.limits.max_geometry_output_vertices as u64);
        say(b", maxGeometryShaderInvocations ");
        number(props.limits.max_geometry_shader_invocations as u64);
        say(if offered { b" - want 1 (any) 1, >= 6, >= 4, >= 2 - ok\n" } else { b" - want 1 (any) 1, >= 6, >= 4, >= 2 - WRONG\n" });

        let priority = [1.0f32];
        let qinfo = vk::DeviceQueueCreateInfo {
            queue_family_index: 0, queue_count: 1, p_queue_priorities: priority.as_ptr(), ..Default::default()
        };
        let mut v13 = vk::PhysicalDeviceVulkan13Features { dynamic_rendering: vk::TRUE, ..Default::default() };
        let mut v12 = vk::PhysicalDeviceVulkan12Features {
            p_next: &mut v13 as *mut _ as *mut c_void,
            shader_output_layer: vk::TRUE, ..Default::default()
        };
        let features = vk::PhysicalDeviceFeatures { geometry_shader: vk::TRUE, ..Default::default() };
        let dinfo = vk::DeviceCreateInfo {
            p_next: &mut v12 as *mut _ as *const c_void,
            queue_create_info_count: 1, p_queue_create_infos: &qinfo, p_enabled_features: &features,
            ..Default::default()
        };
        let mut device = vk::Device::null();
        let r = vkCreateDevice(physical, &dinfo, null, &mut device);
        if r == vk::Result::ERROR_INITIALIZATION_FAILED {
            say(b"  no device - no card here, or no desktop on it.\n");
            ExitProcess(3);
        }
        check(r, 12, b"vkCreateDevice");
        let mut queue = vk::Queue::null();
        vkGetDeviceQueue(device, 0, 0, &mut queue);
        let mut pool = vk::CommandPool::null();
        check(vkCreateCommandPool(device, &vk::CommandPoolCreateInfo::default(), null, &mut pool),
              13, b"vkCreateCommandPool");
        let mut cmd = vk::CommandBuffer::null();
        check(vkAllocateCommandBuffers(device, &vk::CommandBufferAllocateInfo {
            command_pool: pool, level: vk::CommandBufferLevel::PRIMARY, command_buffer_count: 1,
            ..Default::default() }, &mut cmd), 14, b"vkAllocateCommandBuffers");
        let push = vk::PushConstantRange { stage_flags: vk::ShaderStageFlags::VERTEX, offset: 0, size: 8 };
        let mut layout = vk::PipelineLayout::null();
        check(vkCreatePipelineLayout(device, &vk::PipelineLayoutCreateInfo {
            push_constant_range_count: 1, p_push_constant_ranges: &push, ..Default::default() }, null, &mut layout),
              19, b"vkCreatePipelineLayout");
        let g = Gpu { device, queue, cmd, layout };

        let layered = vertex_layers(&g);
        let geom = geometry(&g);
        vkDestroyDevice(device, null);
        if offered && layered && geom {
            say(b"  every layer as worked out by hand\n");
            ExitProcess(0)
        }
        say(b"  WRONG: a layer came back other than worked out - see the lines above\n");
        ExitProcess(5)
    }
}
