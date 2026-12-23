//! Depth and stencil on Muninn's Vulkan driver, proved by readback.
//!
//! Off screen, a 64x64 colour image and a depth image of each format
//! the driver offers - D32_SFLOAT, D24_UNORM_S8_UINT, D32_SFLOAT_S8_UINT,
//! D16_UNORM - and for each, five passes whose pixels are read back and
//! compared with values worked out by hand. Every line says what was
//! wanted and what came back, so one boot settles it.
//!
//! - clear: depth cleared to 0.25 (stencil to 0x5a) and nothing drawn,
//!   the depth image's raw words read: for D32 every word must be
//!   0x3e800000 (0.25); for the others the words are printed.
//! - order: depth cleared to 1, test LESS (the compare op set
//!   dynamically) with writes. A red quad at z 0.75 over everything,
//!   then green at 0.25 on the left half, then blue at 0.5 on the top
//!   half - drawn last but behind the green: top-left green, top-right
//!   blue, bottom-left green, bottom-right red.
//! - writes: depth cleared to 0.5. Red at 0.6 everywhere fails (bottom
//!   stays black - the clear value is what it was told); blue at 0.4 on
//!   the top half with writes off (set dynamically) passes but leaves
//!   0.5; green at 0.45 on the top-right quadrant then passes too:
//!   top-left blue, top-right green, bottom black.
//! - stencil (formats with stencil): stencil cleared to 0. Red on the
//!   left half, stencil ALWAYS/REPLACE with reference 1, depth test off;
//!   then green everywhere where stencil EQUALs 1 (reference set
//!   dynamically): left green, right black.
//! - clamp: depth cleared to 1. Red everywhere at z 1.5 with depth clamp
//!   on and depth clip off (VK_EXT_depth_clip_enable), LESS_OR_EQUAL:
//!   clamped to 1.0, it passes; then green everywhere at z 1.5, clip on,
//!   no clamp: clipped away. All red.
//!
//! Pixels are probed at (16, 16), (48, 16), (16, 48), (48, 48): one in
//! each quadrant. A colour within 2 of the wanted value is right.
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
    fn vkGetPhysicalDeviceFormatProperties(p: vk::PhysicalDevice, f: vk::Format, out: *mut vk::FormatProperties);
    fn vkCreateDevice(p: vk::PhysicalDevice, info: *const vk::DeviceCreateInfo<'_>, cb: Cb,
                      out: *mut vk::Device) -> vk::Result;
    fn vkGetDeviceQueue(d: vk::Device, family: u32, index: u32, out: *mut vk::Queue);
    fn vkCreateImageView(d: vk::Device, info: *const vk::ImageViewCreateInfo<'_>, cb: Cb,
                         out: *mut vk::ImageView) -> vk::Result;
    fn vkDestroyImageView(d: vk::Device, v: vk::ImageView, cb: Cb);
    fn vkCreateShaderModule(d: vk::Device, info: *const vk::ShaderModuleCreateInfo<'_>, cb: Cb,
                            out: *mut vk::ShaderModule) -> vk::Result;
    fn vkCreatePipelineLayout(d: vk::Device, info: *const vk::PipelineLayoutCreateInfo<'_>, cb: Cb,
                              out: *mut vk::PipelineLayout) -> vk::Result;
    fn vkCreateGraphicsPipelines(d: vk::Device, cache: vk::PipelineCache, n: u32,
                                 infos: *const vk::GraphicsPipelineCreateInfo<'_>, cb: Cb,
                                 out: *mut vk::Pipeline) -> vk::Result;
    fn vkDestroyPipeline(d: vk::Device, p: vk::Pipeline, cb: Cb);
    fn vkCreateBuffer(d: vk::Device, info: *const vk::BufferCreateInfo<'_>, cb: Cb, out: *mut vk::Buffer) -> vk::Result;
    fn vkGetBufferMemoryRequirements(d: vk::Device, b: vk::Buffer, out: *mut vk::MemoryRequirements);
    fn vkAllocateMemory(d: vk::Device, info: *const vk::MemoryAllocateInfo<'_>, cb: Cb,
                        out: *mut vk::DeviceMemory) -> vk::Result;
    fn vkFreeMemory(d: vk::Device, m: vk::DeviceMemory, cb: Cb);
    fn vkBindBufferMemory(d: vk::Device, b: vk::Buffer, m: vk::DeviceMemory, offset: u64) -> vk::Result;
    fn vkMapMemory(d: vk::Device, m: vk::DeviceMemory, offset: u64, size: u64, flags: vk::MemoryMapFlags,
                   out: *mut *mut c_void) -> vk::Result;
    fn vkCreateCommandPool(d: vk::Device, info: *const vk::CommandPoolCreateInfo<'_>, cb: Cb,
                           out: *mut vk::CommandPool) -> vk::Result;
    fn vkAllocateCommandBuffers(d: vk::Device, info: *const vk::CommandBufferAllocateInfo<'_>,
                                out: *mut vk::CommandBuffer) -> vk::Result;
    fn vkBeginCommandBuffer(c: vk::CommandBuffer, info: *const vk::CommandBufferBeginInfo<'_>) -> vk::Result;
    fn vkEndCommandBuffer(c: vk::CommandBuffer) -> vk::Result;
    fn vkCmdBeginRendering(c: vk::CommandBuffer, info: *const vk::RenderingInfo<'_>);
    fn vkCmdEndRendering(c: vk::CommandBuffer);
    fn vkCmdBindPipeline(c: vk::CommandBuffer, point: vk::PipelineBindPoint, p: vk::Pipeline);
    fn vkCmdSetViewport(c: vk::CommandBuffer, first: u32, n: u32, v: *const vk::Viewport);
    fn vkCmdSetScissor(c: vk::CommandBuffer, first: u32, n: u32, r: *const vk::Rect2D);
    fn vkCmdSetDepthCompareOp(c: vk::CommandBuffer, op: vk::CompareOp);
    fn vkCmdSetDepthWriteEnable(c: vk::CommandBuffer, on: vk::Bool32);
    fn vkCmdSetStencilReference(c: vk::CommandBuffer, faces: vk::StencilFaceFlags, reference: u32);
    fn vkCmdBindVertexBuffers(c: vk::CommandBuffer, first: u32, n: u32, b: *const vk::Buffer, o: *const u64);
    fn vkCmdDraw(c: vk::CommandBuffer, vertices: u32, instances: u32, first: u32, first_instance: u32);
    fn vkQueueSubmit(q: vk::Queue, n: u32, s: *const vk::SubmitInfo<'_>, fence: vk::Fence) -> vk::Result;
    fn vkQueueWaitIdle(q: vk::Queue) -> vk::Result;
    fn vkCreateImage(d: vk::Device, info: *const vk::ImageCreateInfo<'_>, cb: Cb, out: *mut vk::Image) -> vk::Result;
    fn vkDestroyImage(d: vk::Device, i: vk::Image, cb: Cb);
    fn vkGetImageMemoryRequirements(d: vk::Device, i: vk::Image, out: *mut vk::MemoryRequirements);
    fn vkBindImageMemory(d: vk::Device, i: vk::Image, m: vk::DeviceMemory, offset: u64) -> vk::Result;
    fn vkGetImageSubresourceLayout(d: vk::Device, i: vk::Image, s: *const vk::ImageSubresource,
                                   out: *mut vk::SubresourceLayout);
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

static VERT: &[u8] = include_bytes!("../shaders/depth.vert.spv");
static FRAG: &[u8] = include_bytes!("../shaders/depth.frag.spv");

const SIDE: u32 = 64;
const COLOUR: vk::Format = vk::Format::B8G8R8A8_UNORM;

const RED: [f32; 3] = [1.0, 0.0, 0.0];
const GREEN: [f32; 3] = [0.0, 1.0, 0.0];
const BLUE: [f32; 3] = [0.0, 0.0, 1.0];

/// The quads every case draws from, by index: (x0, y0, x1, y1) in clip
/// space (y down, as Vulkan's), depth, colour.
const FULL: (f32, f32, f32, f32) = (-1.0, -1.0, 1.0, 1.0);
const LEFT: (f32, f32, f32, f32) = (-1.0, -1.0, 0.0, 1.0);
const TOP: (f32, f32, f32, f32) = (-1.0, -1.0, 1.0, 0.0);
const TOP_RIGHT: (f32, f32, f32, f32) = (0.0, -1.0, 1.0, 0.0);
const QUADS: [((f32, f32, f32, f32), f32, [f32; 3]); 10] = [
    // order
    (FULL, 0.75, RED), (LEFT, 0.25, GREEN), (TOP, 0.5, BLUE),
    // writes
    (FULL, 0.6, RED), (TOP, 0.4, BLUE), (TOP_RIGHT, 0.45, GREEN),
    // stencil
    (LEFT, 0.5, RED), (FULL, 0.5, GREEN),
    // clamp
    (FULL, 1.5, RED), (FULL, 1.5, GREEN),
];

/// The four probes: one pixel in each quadrant.
const PROBES: [(u32, u32, &[u8]); 4] = [(16, 16, b"top-left"), (48, 16, b"top-right"),
                                        (16, 48, b"bottom-left"), (48, 48, b"bottom-right")];

const R: [u8; 3] = [255, 0, 0];
const G: [u8; 3] = [0, 255, 0];
const B: [u8; 3] = [0, 0, 255];
const K: [u8; 3] = [0, 0, 0];

/// What one recorded step of a case does.
#[derive(Clone, Copy)]
enum Step {
    Bind(usize),
    Compare(vk::CompareOp),
    Writes(bool),
    Reference(u32),
    Quad(usize),
}

unsafe fn memory_for(device: vk::Device, req: &vk::MemoryRequirements, code: u32) -> vk::DeviceMemory {
    let mut m = vk::DeviceMemory::null();
    unsafe {
        check(vkAllocateMemory(device, &vk::MemoryAllocateInfo {
            allocation_size: req.size, memory_type_index: 0, ..Default::default() }, core::ptr::null(), &mut m),
              code, b"vkAllocateMemory");
    }
    m
}

struct World {
    queue: vk::Queue,
    cmd: vk::CommandBuffer,
    vb: vk::Buffer,
    colour_view: vk::ImageView,
    colour_pixels: *const u8,
    colour_pitch: u64,
}

/// One pass: the colour cleared to black, depth (and stencil) to the
/// values given, the steps, then the four probes read back.
unsafe fn pass(w: &World, depth_view: vk::ImageView, stencil: bool, depth: f32, stencil_value: u32,
               pipelines: &[vk::Pipeline], steps: &[Step]) -> [[u8; 3]; 4] {
    let null = core::ptr::null();
    unsafe {
        check(vkBeginCommandBuffer(w.cmd, &vk::CommandBufferBeginInfo::default()), 30, b"vkBeginCommandBuffer");
        let colour = vk::RenderingAttachmentInfo {
            image_view: w.colour_view, image_layout: vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
            load_op: vk::AttachmentLoadOp::CLEAR, store_op: vk::AttachmentStoreOp::STORE,
            clear_value: vk::ClearValue { color: vk::ClearColorValue { float32: [0.0, 0.0, 0.0, 1.0] } },
            ..Default::default()
        };
        let zs = vk::RenderingAttachmentInfo {
            image_view: depth_view, image_layout: vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL,
            load_op: vk::AttachmentLoadOp::CLEAR, store_op: vk::AttachmentStoreOp::STORE,
            clear_value: vk::ClearValue {
                depth_stencil: vk::ClearDepthStencilValue { depth, stencil: stencil_value },
            },
            ..Default::default()
        };
        let area = vk::Rect2D { offset: vk::Offset2D { x: 0, y: 0 }, extent: vk::Extent2D { width: SIDE, height: SIDE } };
        vkCmdBeginRendering(w.cmd, &vk::RenderingInfo {
            render_area: area, layer_count: 1, color_attachment_count: 1, p_color_attachments: &colour,
            p_depth_attachment: &zs, p_stencil_attachment: if stencil { &zs } else { null },
            ..Default::default()
        });
        vkCmdSetViewport(w.cmd, 0, 1, &vk::Viewport {
            x: 0.0, y: 0.0, width: SIDE as f32, height: SIDE as f32, min_depth: 0.0, max_depth: 1.0 });
        vkCmdSetScissor(w.cmd, 0, 1, &area);
        let zero = 0u64;
        vkCmdBindVertexBuffers(w.cmd, 0, 1, &w.vb, &zero);
        for s in steps {
            match *s {
                Step::Bind(p) => vkCmdBindPipeline(w.cmd, vk::PipelineBindPoint::GRAPHICS, pipelines[p]),
                Step::Compare(op) => vkCmdSetDepthCompareOp(w.cmd, op),
                Step::Writes(on) => vkCmdSetDepthWriteEnable(w.cmd, on as vk::Bool32),
                Step::Reference(r) => vkCmdSetStencilReference(w.cmd, vk::StencilFaceFlags::FRONT_AND_BACK, r),
                Step::Quad(q) => vkCmdDraw(w.cmd, 6, 1, q as u32 * 6, 0),
            }
        }
        vkCmdEndRendering(w.cmd);
        check(vkEndCommandBuffer(w.cmd), 31, b"vkEndCommandBuffer");
        check(vkQueueSubmit(w.queue, 1, &vk::SubmitInfo {
            command_buffer_count: 1, p_command_buffers: &w.cmd, ..Default::default() }, vk::Fence::null()),
              32, b"vkQueueSubmit");
        check(vkQueueWaitIdle(w.queue), 33, b"vkQueueWaitIdle");
        let mut got = [[0u8; 3]; 4];
        for (k, (x, y, _)) in PROBES.iter().enumerate() {
            let at = w.colour_pixels.add((*y as u64 * w.colour_pitch + *x as u64 * 4) as usize);
            // B, G, R, A in memory.
            got[k] = [at.add(2).read_volatile(), at.add(1).read_volatile(), at.read_volatile()];
        }
        got
    }
}

/// A case's line: each probe's wanted and got, and the verdict.
fn verdict(format: &[u8], case: &[u8], what: &[u8], want: [[u8; 3]; 4], got: [[u8; 3]; 4]) -> bool {
    say(b"  ");
    say(format);
    say(b" ");
    say(case);
    say(b" (");
    say(what);
    say(b"):");
    let mut right = true;
    for k in 0..4 {
        let near = (0..3).all(|c| (got[k][c] as i32 - want[k][c] as i32).abs() <= 2);
        right &= near;
        say(b" ");
        say(PROBES[k].2);
        say(b" want");
        for c in want[k] {
            say(b" ");
            number(c as u64);
        }
        say(b" got");
        for c in got[k] {
            say(b" ");
            number(c as u64);
        }
        say(if near { b";" } else { b" (WRONG);" });
    }
    say(if right { b" - right\n" } else { b" - WRONG\n" });
    right
}

/// The pipelines a depth format's cases use, made for that format:
/// 0 depth test with writes, compare op dynamic; 1 depth test, writes
/// dynamic, LESS; 2 stencil REPLACE ref 1, no depth test; 3 stencil
/// EQUAL, reference dynamic; 4 clamp on clip off, LEQUAL; 5 clip on no
/// clamp, LEQUAL.
unsafe fn pipelines(device: vk::Device, layout: vk::PipelineLayout, stages: &[vk::PipelineShaderStageCreateInfo<'_>; 2],
                    depth_format: vk::Format, stencil: bool) -> Vec<vk::Pipeline> {
    let binding = vk::VertexInputBindingDescription { binding: 0, stride: 24, input_rate: vk::VertexInputRate::VERTEX };
    let attributes = [
        vk::VertexInputAttributeDescription { location: 0, binding: 0, format: vk::Format::R32G32B32_SFLOAT, offset: 0 },
        vk::VertexInputAttributeDescription { location: 1, binding: 0, format: vk::Format::R32G32B32_SFLOAT, offset: 12 },
    ];
    let vertex_input = vk::PipelineVertexInputStateCreateInfo {
        vertex_binding_description_count: 1, p_vertex_binding_descriptions: &binding,
        vertex_attribute_description_count: 2, p_vertex_attribute_descriptions: attributes.as_ptr(),
        ..Default::default()
    };
    let assembly = vk::PipelineInputAssemblyStateCreateInfo {
        topology: vk::PrimitiveTopology::TRIANGLE_LIST, ..Default::default()
    };
    let viewport_state = vk::PipelineViewportStateCreateInfo { viewport_count: 1, scissor_count: 1, ..Default::default() };
    let multisample = vk::PipelineMultisampleStateCreateInfo {
        rasterization_samples: vk::SampleCountFlags::TYPE_1, ..Default::default()
    };
    let blend_attachment = vk::PipelineColorBlendAttachmentState {
        color_write_mask: vk::ColorComponentFlags::RGBA, ..Default::default()
    };
    let blend = vk::PipelineColorBlendStateCreateInfo {
        attachment_count: 1, p_attachments: &blend_attachment, ..Default::default()
    };
    let colour = COLOUR;
    let mut out = Vec::new();
    let keep = vk::StencilOpState {
        fail_op: vk::StencilOp::KEEP, pass_op: vk::StencilOp::KEEP, depth_fail_op: vk::StencilOp::KEEP,
        compare_op: vk::CompareOp::ALWAYS, compare_mask: 0xff, write_mask: 0xff, reference: 0,
    };
    for k in 0..6 {
        let mut dynamic = alloc::vec![vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR];
        let mut ds = vk::PipelineDepthStencilStateCreateInfo {
            depth_test_enable: vk::TRUE, depth_write_enable: vk::TRUE, depth_compare_op: vk::CompareOp::LESS,
            front: keep, back: keep, min_depth_bounds: 0.0, max_depth_bounds: 1.0, ..Default::default()
        };
        let (mut clamp, mut clip_off) = (false, false);
        match k {
            0 => {
                // Static NEVER, so a draw that missed the dynamic LESS
                // draws nothing at all.
                ds.depth_compare_op = vk::CompareOp::NEVER;
                dynamic.push(vk::DynamicState::DEPTH_COMPARE_OP);
            }
            1 => dynamic.push(vk::DynamicState::DEPTH_WRITE_ENABLE),
            2 => {
                ds.depth_test_enable = vk::FALSE;
                ds.depth_write_enable = vk::FALSE;
                ds.stencil_test_enable = vk::TRUE;
                let set = vk::StencilOpState { pass_op: vk::StencilOp::REPLACE, reference: 1, ..keep };
                ds.front = set;
                ds.back = set;
            }
            3 => {
                ds.depth_test_enable = vk::FALSE;
                ds.depth_write_enable = vk::FALSE;
                ds.stencil_test_enable = vk::TRUE;
                let equal = vk::StencilOpState { compare_op: vk::CompareOp::EQUAL, reference: 0, ..keep };
                ds.front = equal;
                ds.back = equal;
                dynamic.push(vk::DynamicState::STENCIL_REFERENCE);
            }
            4 => {
                ds.depth_compare_op = vk::CompareOp::LESS_OR_EQUAL;
                clamp = true;
                clip_off = true;
            }
            _ => ds.depth_compare_op = vk::CompareOp::LESS_OR_EQUAL,
        }
        let clip = vk::PipelineRasterizationDepthClipStateCreateInfoEXT {
            depth_clip_enable: vk::FALSE, ..Default::default()
        };
        let raster = vk::PipelineRasterizationStateCreateInfo {
            p_next: if clip_off { &clip as *const _ as *const c_void } else { core::ptr::null() },
            polygon_mode: vk::PolygonMode::FILL, cull_mode: vk::CullModeFlags::NONE, line_width: 1.0,
            depth_clamp_enable: clamp as vk::Bool32, ..Default::default()
        };
        let dynamic_state = vk::PipelineDynamicStateCreateInfo {
            dynamic_state_count: dynamic.len() as u32, p_dynamic_states: dynamic.as_ptr(), ..Default::default()
        };
        let mut rendering = vk::PipelineRenderingCreateInfo {
            color_attachment_count: 1, p_color_attachment_formats: &colour,
            depth_attachment_format: depth_format,
            stencil_attachment_format: if stencil { depth_format } else { vk::Format::UNDEFINED },
            ..Default::default()
        };
        let info = vk::GraphicsPipelineCreateInfo {
            p_next: &mut rendering as *mut _ as *const c_void,
            stage_count: 2, p_stages: stages.as_ptr(),
            p_vertex_input_state: &vertex_input, p_input_assembly_state: &assembly,
            p_viewport_state: &viewport_state, p_rasterization_state: &raster,
            p_multisample_state: &multisample, p_depth_stencil_state: &ds, p_color_blend_state: &blend,
            p_dynamic_state: &dynamic_state, layout,
            ..Default::default()
        };
        let mut p = vk::Pipeline::null();
        unsafe {
            check(vkCreateGraphicsPipelines(device, vk::PipelineCache::null(), 1, &info, core::ptr::null(), &mut p),
                  20, b"vkCreateGraphicsPipelines");
        }
        out.push(p);
    }
    out
}

#[unsafe(no_mangle)]
pub extern "win64" fn start() -> ! {
    say(b"vkdepth: depth and stencil through Muninn's driver - every case read back\n");
    let null = core::ptr::null();
    unsafe {
        let app = vk::ApplicationInfo {
            p_application_name: c"vkdepth".as_ptr(),
            api_version: vk::make_api_version(0, 1, 3, 0),
            ..Default::default()
        };
        let mut instance = vk::Instance::null();
        check(vkCreateInstance(&vk::InstanceCreateInfo { p_application_info: &app, ..Default::default() },
                               null, &mut instance), 10, b"vkCreateInstance");
        let mut n = 1u32;
        let mut physical = vk::PhysicalDevice::null();
        check(vkEnumeratePhysicalDevices(instance, &mut n, &mut physical), 11, b"vkEnumeratePhysicalDevices");

        let priority = [1.0f32];
        let qinfo = vk::DeviceQueueCreateInfo {
            queue_family_index: 0, queue_count: 1, p_queue_priorities: priority.as_ptr(), ..Default::default()
        };
        let mut clip_feature = vk::PhysicalDeviceDepthClipEnableFeaturesEXT {
            depth_clip_enable: vk::TRUE, ..Default::default()
        };
        let mut v13 = vk::PhysicalDeviceVulkan13Features {
            p_next: &mut clip_feature as *mut _ as *mut c_void,
            dynamic_rendering: vk::TRUE, ..Default::default()
        };
        let features = vk::PhysicalDeviceFeatures { depth_clamp: vk::TRUE, ..Default::default() };
        let dext = [c"VK_EXT_depth_clip_enable".as_ptr()];
        let dinfo = vk::DeviceCreateInfo {
            p_next: &mut v13 as *mut _ as *const c_void,
            queue_create_info_count: 1, p_queue_create_infos: &qinfo,
            enabled_extension_count: 1, pp_enabled_extension_names: dext.as_ptr(),
            p_enabled_features: &features,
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

        // ---- the quads ------------------------------------------------
        let bytes = (QUADS.len() * 6 * 24) as u64;
        let mut vb = vk::Buffer::null();
        check(vkCreateBuffer(device, &vk::BufferCreateInfo {
            size: bytes, usage: vk::BufferUsageFlags::VERTEX_BUFFER, ..Default::default() }, null, &mut vb),
              15, b"vkCreateBuffer");
        let mut req = vk::MemoryRequirements::default();
        vkGetBufferMemoryRequirements(device, vb, &mut req);
        let vmem = memory_for(device, &req, 16);
        check(vkBindBufferMemory(device, vb, vmem, 0), 17, b"vkBindBufferMemory");
        let mut mapped: *mut c_void = core::ptr::null_mut();
        check(vkMapMemory(device, vmem, 0, bytes, vk::MemoryMapFlags::empty(), &mut mapped), 18, b"vkMapMemory");
        let verts = mapped as *mut f32;
        let mut k = 0;
        for ((x0, y0, x1, y1), z, c) in QUADS {
            for (x, y) in [(x0, y0), (x1, y0), (x0, y1), (x1, y0), (x1, y1), (x0, y1)] {
                for v in [x, y, z, c[0], c[1], c[2]] {
                    verts.add(k).write_volatile(v);
                    k += 1;
                }
            }
        }

        // ---- the shaders and the layout -------------------------------
        let (vcode, fcode) = (words(VERT), words(FRAG));
        let mut vmod = vk::ShaderModule::null();
        let mut fmod = vk::ShaderModule::null();
        check(vkCreateShaderModule(device, &vk::ShaderModuleCreateInfo {
            code_size: VERT.len(), p_code: vcode.as_ptr(), ..Default::default() }, null, &mut vmod),
              19, b"vkCreateShaderModule (vertex)");
        check(vkCreateShaderModule(device, &vk::ShaderModuleCreateInfo {
            code_size: FRAG.len(), p_code: fcode.as_ptr(), ..Default::default() }, null, &mut fmod),
              19, b"vkCreateShaderModule (fragment)");
        let mut layout = vk::PipelineLayout::null();
        check(vkCreatePipelineLayout(device, &vk::PipelineLayoutCreateInfo::default(), null, &mut layout),
              19, b"vkCreatePipelineLayout");
        let stages = [
            vk::PipelineShaderStageCreateInfo {
                stage: vk::ShaderStageFlags::VERTEX, module: vmod, p_name: c"main".as_ptr(), ..Default::default()
            },
            vk::PipelineShaderStageCreateInfo {
                stage: vk::ShaderStageFlags::FRAGMENT, module: fmod, p_name: c"main".as_ptr(), ..Default::default()
            },
        ];

        // ---- the colour image, read back after every pass -------------
        let mut colour = vk::Image::null();
        check(vkCreateImage(device, &vk::ImageCreateInfo {
            image_type: vk::ImageType::TYPE_2D, format: COLOUR,
            extent: vk::Extent3D { width: SIDE, height: SIDE, depth: 1 },
            mip_levels: 1, array_layers: 1, samples: vk::SampleCountFlags::TYPE_1,
            tiling: vk::ImageTiling::OPTIMAL, usage: vk::ImageUsageFlags::COLOR_ATTACHMENT,
            ..Default::default() }, null, &mut colour), 21, b"vkCreateImage (colour)");
        vkGetImageMemoryRequirements(device, colour, &mut req);
        let cmem = memory_for(device, &req, 22);
        check(vkBindImageMemory(device, colour, cmem, 0), 23, b"vkBindImageMemory (colour)");
        let range = |aspect| vk::ImageSubresourceRange {
            aspect_mask: aspect, base_mip_level: 0, level_count: 1, base_array_layer: 0, layer_count: 1,
        };
        let mut colour_view = vk::ImageView::null();
        check(vkCreateImageView(device, &vk::ImageViewCreateInfo {
            image: colour, view_type: vk::ImageViewType::TYPE_2D, format: COLOUR,
            subresource_range: range(vk::ImageAspectFlags::COLOR), ..Default::default() }, null, &mut colour_view),
              24, b"vkCreateImageView (colour)");
        let mut cl = vk::SubresourceLayout::default();
        vkGetImageSubresourceLayout(device, colour, &vk::ImageSubresource {
            aspect_mask: vk::ImageAspectFlags::COLOR, mip_level: 0, array_layer: 0 }, &mut cl);
        let mut cp: *mut c_void = core::ptr::null_mut();
        check(vkMapMemory(device, cmem, 0, req.size, vk::MemoryMapFlags::empty(), &mut cp), 25,
              b"vkMapMemory (colour)");
        let world = World {
            queue, cmd, vb, colour_view,
            colour_pixels: (cp as *const u8).add(cl.offset as usize), colour_pitch: cl.row_pitch,
        };

        // ---- each depth format ----------------------------------------
        let formats: [(vk::Format, &[u8], bool, u64); 4] = [
            (vk::Format::D32_SFLOAT, b"D32_SFLOAT", false, 4),
            (vk::Format::D24_UNORM_S8_UINT, b"D24_UNORM_S8_UINT", true, 4),
            (vk::Format::D32_SFLOAT_S8_UINT, b"D32_SFLOAT_S8_UINT", true, 8),
            (vk::Format::D16_UNORM, b"D16_UNORM", false, 2),
        ];
        let mut all_right = true;
        for (format, name, stencil, texel) in formats {
            let mut props = vk::FormatProperties::default();
            vkGetPhysicalDeviceFormatProperties(physical, format, &mut props);
            if !props.optimal_tiling_features.contains(vk::FormatFeatureFlags::DEPTH_STENCIL_ATTACHMENT) {
                say(b"  ");
                say(name);
                say(b": WRONG - not offered as a depth attachment\n");
                all_right = false;
                continue;
            }
            let mut image = vk::Image::null();
            check(vkCreateImage(device, &vk::ImageCreateInfo {
                image_type: vk::ImageType::TYPE_2D, format,
                extent: vk::Extent3D { width: SIDE, height: SIDE, depth: 1 },
                mip_levels: 1, array_layers: 1, samples: vk::SampleCountFlags::TYPE_1,
                tiling: vk::ImageTiling::OPTIMAL, usage: vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT,
                ..Default::default() }, null, &mut image), 40, b"vkCreateImage (depth)");
            let mut dreq = vk::MemoryRequirements::default();
            vkGetImageMemoryRequirements(device, image, &mut dreq);
            let dmem = memory_for(device, &dreq, 41);
            check(vkBindImageMemory(device, image, dmem, 0), 42, b"vkBindImageMemory (depth)");
            let aspect = if stencil { vk::ImageAspectFlags::DEPTH | vk::ImageAspectFlags::STENCIL }
                         else { vk::ImageAspectFlags::DEPTH };
            let mut view = vk::ImageView::null();
            check(vkCreateImageView(device, &vk::ImageViewCreateInfo {
                image, view_type: vk::ImageViewType::TYPE_2D, format, subresource_range: range(aspect),
                ..Default::default() }, null, &mut view), 43, b"vkCreateImageView (depth)");
            // nil's layout for 64x64: 64 rows choose an 8-GOB block,
            // 64 * texel bytes a row, 64 rows - a block is 4 KiB.
            say(b"  ");
            say(name);
            say(b": ");
            number(dreq.size);
            say(b" bytes, aligned ");
            number(dreq.alignment);
            say(b" - want ");
            number(64 * 64 * texel);
            say(b" and 4096\n");
            let p = pipelines(device, layout, &stages, format, stencil);

            // clear: the raw words of a cleared depth image.
            pass(&world, view, stencil, 0.25, 0x5a, &p, &[]);
            let mut dp: *mut c_void = core::ptr::null_mut();
            check(vkMapMemory(device, dmem, 0, dreq.size, vk::MemoryMapFlags::empty(), &mut dp), 44,
                  b"vkMapMemory (depth)");
            let raw = dp as *const u32;
            let count = (64 * 64 * texel / 4) as usize;
            let first = raw.read_volatile();
            let same = (0..count).filter(|i| raw.add(*i).read_volatile() == first).count();
            say(b"  ");
            say(name);
            say(b" clear (depth 0.25, stencil 0x5a, nothing drawn): words 0..4 of the image");
            for i in 0..4 {
                say(b" ");
                hex(raw.add(i).read_volatile() as u64);
            }
            say(b"; ");
            number(same as u64);
            say(b" of ");
            number(count as u64);
            say(b" words equal the first");
            if format == vk::Format::D32_SFLOAT {
                let right = first == 0x3e80_0000 && same == count;
                say(b" - want 0x3e800000 in every word");
                say(if right { b" - right\n" } else { b" - WRONG\n" });
                all_right &= right;
            } else {
                say(b"\n");
            }

            // order: LESS by the dynamic compare op.
            let got = pass(&world, view, stencil, 1.0, 0, &p,
                           &[Step::Bind(0), Step::Compare(vk::CompareOp::LESS), Step::Quad(0), Step::Quad(1), Step::Quad(2)]);
            all_right &= verdict(name, b"order", b"LESS: red 0.75 all, green 0.25 left, blue 0.5 top last",
                                 [G, B, G, R], got);

            // writes: the clear value, and writes turned off dynamically.
            let got = pass(&world, view, stencil, 0.5, 0, &p,
                           &[Step::Bind(1), Step::Writes(true), Step::Quad(3), Step::Writes(false), Step::Quad(4),
                             Step::Writes(true), Step::Quad(5)]);
            all_right &= verdict(name, b"writes", b"clear 0.5: red 0.6 all fails, blue 0.4 top unwritten, \
                                                    green 0.45 top-right", [B, G, K, K], got);

            // stencil: REPLACE on the left, then EQUAL 1 everywhere.
            if stencil {
                let got = pass(&world, view, stencil, 1.0, 0, &p,
                               &[Step::Bind(2), Step::Quad(6), Step::Bind(3), Step::Reference(1), Step::Quad(7)]);
                all_right &= verdict(name, b"stencil", b"red left sets 1, green where 1", [G, K, G, K], got);
            }

            // clamp: z 1.5 clamped and drawn, then clipped and not.
            let got = pass(&world, view, stencil, 1.0, 0, &p, &[Step::Bind(4), Step::Quad(8), Step::Bind(5), Step::Quad(9)]);
            all_right &= verdict(name, b"clamp", b"red z 1.5 clamped to 1 passes LEQUAL, green z 1.5 clipped",
                                 [R, R, R, R], got);

            for pipeline in p {
                vkDestroyPipeline(device, pipeline, null);
            }
            vkDestroyImageView(device, view, null);
            vkDestroyImage(device, image, null);
            vkFreeMemory(device, dmem, null);
        }
        vkDestroyDevice(device, null);
        if all_right {
            say(b"  every depth and stencil case as worked out by hand\n");
            ExitProcess(0)
        }
        say(b"  WRONG: a depth or stencil case came back other than worked out - see the lines above\n");
        ExitProcess(5)
    }
}
