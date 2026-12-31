//! Four samples a pixel on Muninn's Vulkan driver, proved by readback.
//!
//! Off screen, 64x64, for each of two depth formats (D32_SFLOAT and
//! D24_UNORM_S8_UINT). Every line says what was wanted and what came
//! back, so one boot settles it.
//!
//! The scene, drawn into a colour image and a depth image of four
//! samples, both cleared (blue; depth 1, stencil 0x5a):
//!
//! - a red triangle at depth 0.25 over the upper left half - corners at
//!   pixels (0,0), (64,0), (0,64), so its slanted edge is x + y = 64 -
//!   depth test LESS, writing depth;
//! - then green over everything at depth 0.5, depth test GREATER and no
//!   writes: it lands exactly on the samples the red triangle wrote
//!   depth to. Where it is, the multisampled depth buffer worked.
//!
//! So a sample inside the triangle is green and one outside is blue. With
//! Vulkan's standard sample locations - (0.375, 0.125), (0.875, 0.375),
//! (0.125, 0.625), (0.625, 0.875) - a pixel with x + y = 63 has samples
//! 0 and 2 inside and 1 and 3 outside: half green, half blue. Pixels with
//! x + y <= 62 are all inside, with x + y >= 64 all outside.
//!
//! What is checked:
//!
//! - offered: the device says four samples for the colour format as a
//!   colour attachment and each depth format as a depth attachment, and
//!   never two or eight; the limits' framebuffer and sampled-image
//!   counts say one and four.
//! - pass resolve: the colour attachment's resolve view (AVERAGE, a
//!   linear image the program reads) after the pass - (10,10) green,
//!   (50,50) blue, every pixel of the edge strictly between the two and
//!   (20,43) half of each.
//! - vkCmdResolveImage of the same image into a second linear image: the
//!   same three checks, and every pixel equal to the pass's resolve.
//! - copy: vkCmdCopyImage of the four-sample image to another of four
//!   samples, resolved in turn: every pixel equal to the first resolve.
//! - samples: a pixel shader fetching each sample of pixel (20,43) with
//!   texelFetch, from the image and from its copy - samples 0 and 2
//!   green, 1 and 3 blue (so a covered and an uncovered sample differ),
//!   their mean the resolved pixel; textureSamples 4, textureSize 64x64.
//! - depth resolve: the depth attachment's resolve view (SAMPLE_ZERO),
//!   copied to a buffer - (10,10) 0.25, (50,50) 1, (20,43) 0.25 (its
//!   sample zero is inside), (21,43) 1; for D24_UNORM_S8_UINT the
//!   stencil byte 0x5a beside it. And, for that format, the depth alone
//!   resolved into an image cleared to depth 0 and stencil 0x33: the
//!   depths as before, every stencil still 0x33.
//!
//! Then the pixel shader and its samples, each case drawn over the whole
//! four-sample colour image (cleared to blue) and each sample of one
//! pixel read back by texelFetch:
//!
//! - gl_SampleID and gl_SamplePosition: a shader writing its sample's
//!   number and its place in sixteenths. Sample s of pixel (30,30) holds
//!   s, and (6,2), (14,6), (2,10), (10,14) - the shader ran once for
//!   each sample, and each run wrote its own.
//! - gl_SampleMask written as 0x5: samples 0 and 2 take the colour, 1
//!   and 3 keep the clear.
//! - a `sample` input beside a plain one, both given pixel coordinates:
//!   the fraction of the first is the sample's place in its pixel -
//!   four different values - and of the second a half in every sample.
//! - a `centroid` input on the triangle's edge: the centre of pixel
//!   (20,43) is on the edge itself, and the centroid's fractions are a
//!   place inside the triangle.
//! - sample shading by the pipeline, with a shader that knows nothing of
//!   samples but the mask of those it covers: with none it writes one
//!   value and the mask 15 to all four; with minSampleShading 0.5 two
//!   values, each to the samples its mask names; with 1.0 four, each
//!   the sample's own place, the masks 1, 2, 4, 8.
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
    fn vkGetPhysicalDeviceProperties(p: vk::PhysicalDevice, out: *mut vk::PhysicalDeviceProperties);
    fn vkGetPhysicalDeviceImageFormatProperties(p: vk::PhysicalDevice, f: vk::Format, t: vk::ImageType,
                                                tiling: vk::ImageTiling, usage: vk::ImageUsageFlags,
                                                flags: vk::ImageCreateFlags,
                                                out: *mut vk::ImageFormatProperties) -> vk::Result;
    fn vkCreateDevice(p: vk::PhysicalDevice, info: *const vk::DeviceCreateInfo<'_>, cb: Cb,
                      out: *mut vk::Device) -> vk::Result;
    fn vkGetDeviceQueue(d: vk::Device, family: u32, index: u32, out: *mut vk::Queue);
    fn vkCreateImage(d: vk::Device, info: *const vk::ImageCreateInfo<'_>, cb: Cb, out: *mut vk::Image) -> vk::Result;
    fn vkGetImageMemoryRequirements(d: vk::Device, i: vk::Image, out: *mut vk::MemoryRequirements);
    fn vkBindImageMemory(d: vk::Device, i: vk::Image, m: vk::DeviceMemory, offset: u64) -> vk::Result;
    fn vkGetImageSubresourceLayout(d: vk::Device, i: vk::Image, s: *const vk::ImageSubresource,
                                   out: *mut vk::SubresourceLayout);
    fn vkCreateImageView(d: vk::Device, info: *const vk::ImageViewCreateInfo<'_>, cb: Cb,
                         out: *mut vk::ImageView) -> vk::Result;
    fn vkCreateSampler(d: vk::Device, info: *const vk::SamplerCreateInfo<'_>, cb: Cb,
                       out: *mut vk::Sampler) -> vk::Result;
    fn vkCreateBuffer(d: vk::Device, info: *const vk::BufferCreateInfo<'_>, cb: Cb, out: *mut vk::Buffer) -> vk::Result;
    fn vkGetBufferMemoryRequirements(d: vk::Device, b: vk::Buffer, out: *mut vk::MemoryRequirements);
    fn vkAllocateMemory(d: vk::Device, info: *const vk::MemoryAllocateInfo<'_>, cb: Cb,
                        out: *mut vk::DeviceMemory) -> vk::Result;
    fn vkBindBufferMemory(d: vk::Device, b: vk::Buffer, m: vk::DeviceMemory, offset: u64) -> vk::Result;
    fn vkMapMemory(d: vk::Device, m: vk::DeviceMemory, offset: u64, size: u64, flags: vk::MemoryMapFlags,
                   out: *mut *mut c_void) -> vk::Result;
    fn vkCreateShaderModule(d: vk::Device, info: *const vk::ShaderModuleCreateInfo<'_>, cb: Cb,
                            out: *mut vk::ShaderModule) -> vk::Result;
    fn vkCreateDescriptorSetLayout(d: vk::Device, info: *const vk::DescriptorSetLayoutCreateInfo<'_>, cb: Cb,
                                   out: *mut vk::DescriptorSetLayout) -> vk::Result;
    fn vkCreatePipelineLayout(d: vk::Device, info: *const vk::PipelineLayoutCreateInfo<'_>, cb: Cb,
                              out: *mut vk::PipelineLayout) -> vk::Result;
    fn vkCreateGraphicsPipelines(d: vk::Device, cache: vk::PipelineCache, n: u32,
                                 infos: *const vk::GraphicsPipelineCreateInfo<'_>, cb: Cb,
                                 out: *mut vk::Pipeline) -> vk::Result;
    fn vkCreateDescriptorPool(d: vk::Device, info: *const vk::DescriptorPoolCreateInfo<'_>, cb: Cb,
                              out: *mut vk::DescriptorPool) -> vk::Result;
    fn vkAllocateDescriptorSets(d: vk::Device, info: *const vk::DescriptorSetAllocateInfo<'_>,
                                out: *mut vk::DescriptorSet) -> vk::Result;
    fn vkUpdateDescriptorSets(d: vk::Device, n: u32, w: *const vk::WriteDescriptorSet<'_>, c: u32,
                              copies: *const vk::CopyDescriptorSet<'_>);
    fn vkCreateCommandPool(d: vk::Device, info: *const vk::CommandPoolCreateInfo<'_>, cb: Cb,
                           out: *mut vk::CommandPool) -> vk::Result;
    fn vkAllocateCommandBuffers(d: vk::Device, info: *const vk::CommandBufferAllocateInfo<'_>,
                                out: *mut vk::CommandBuffer) -> vk::Result;
    fn vkBeginCommandBuffer(c: vk::CommandBuffer, info: *const vk::CommandBufferBeginInfo<'_>) -> vk::Result;
    fn vkEndCommandBuffer(c: vk::CommandBuffer) -> vk::Result;
    fn vkCmdBeginRendering(c: vk::CommandBuffer, info: *const vk::RenderingInfo<'_>);
    fn vkCmdEndRendering(c: vk::CommandBuffer);
    fn vkCmdBindPipeline(c: vk::CommandBuffer, point: vk::PipelineBindPoint, p: vk::Pipeline);
    fn vkCmdBindDescriptorSets(c: vk::CommandBuffer, point: vk::PipelineBindPoint, layout: vk::PipelineLayout,
                               first: u32, n: u32, sets: *const vk::DescriptorSet, d: u32, offsets: *const u32);
    fn vkCmdPushConstants(c: vk::CommandBuffer, layout: vk::PipelineLayout, stages: vk::ShaderStageFlags,
                          offset: u32, size: u32, values: *const c_void);
    fn vkCmdSetViewport(c: vk::CommandBuffer, first: u32, n: u32, v: *const vk::Viewport);
    fn vkCmdSetScissor(c: vk::CommandBuffer, first: u32, n: u32, r: *const vk::Rect2D);
    fn vkCmdBindVertexBuffers(c: vk::CommandBuffer, first: u32, n: u32, b: *const vk::Buffer, o: *const u64);
    fn vkCmdDraw(c: vk::CommandBuffer, vertices: u32, instances: u32, first: u32, first_instance: u32);
    fn vkCmdResolveImage(c: vk::CommandBuffer, s: vk::Image, sl: vk::ImageLayout, d: vk::Image, dl: vk::ImageLayout,
                         n: u32, r: *const vk::ImageResolve);
    fn vkCmdCopyImage(c: vk::CommandBuffer, s: vk::Image, sl: vk::ImageLayout, d: vk::Image, dl: vk::ImageLayout,
                      n: u32, r: *const vk::ImageCopy);
    fn vkCmdCopyImageToBuffer(c: vk::CommandBuffer, i: vk::Image, l: vk::ImageLayout, b: vk::Buffer, n: u32,
                              r: *const vk::BufferImageCopy);
    fn vkCmdClearDepthStencilImage(c: vk::CommandBuffer, i: vk::Image, l: vk::ImageLayout,
                                   v: *const vk::ClearDepthStencilValue, n: u32,
                                   r: *const vk::ImageSubresourceRange);
    fn vkCmdPipelineBarrier(c: vk::CommandBuffer, src: vk::PipelineStageFlags, dst: vk::PipelineStageFlags,
                            dep: vk::DependencyFlags, m: u32, mb: *const vk::MemoryBarrier<'_>, b: u32,
                            bb: *const vk::BufferMemoryBarrier<'_>, i: u32, ib: *const vk::ImageMemoryBarrier<'_>);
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

/// A line's verdict.
fn verdict(right: bool) -> bool {
    say(if right { b" - right\n" } else { b" - WRONG\n" });
    right
}

fn words(bytes: &[u8]) -> Vec<u32> {
    bytes.chunks(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
}

static VERT: &[u8] = include_bytes!("../shaders/scene.vert.spv");
static SCENE: &[u8] = include_bytes!("../shaders/scene.frag.spv");
static FETCH: &[u8] = include_bytes!("../shaders/fetch.frag.spv");
static COUNT: &[u8] = include_bytes!("../shaders/count.frag.spv");
static RAMP: &[u8] = include_bytes!("../shaders/ramp.vert.spv");
static SAMPLE_ID: &[u8] = include_bytes!("../shaders/sampleid.frag.spv");
static MASK_OUT: &[u8] = include_bytes!("../shaders/maskout.frag.spv");
static SAMPLE_IN: &[u8] = include_bytes!("../shaders/sample.frag.spv");
static CENTROID_IN: &[u8] = include_bytes!("../shaders/centroid.frag.spv");
static FORCED: &[u8] = include_bytes!("../shaders/forced.frag.spv");

const SIDE: u32 = 64;
/// R, G, B, A bytes in memory: what the linear images are read as.
const COLOUR: vk::Format = vk::Format::R8G8B8A8_UNORM;
const FOUR: vk::SampleCountFlags = vk::SampleCountFlags::TYPE_4;
const ONE: vk::SampleCountFlags = vk::SampleCountFlags::TYPE_1;

const GREEN: [u8; 3] = [0, 255, 0];
const BLUE: [u8; 3] = [0, 0, 255];

/// The probes: a pixel all inside the triangle, one all outside, one on
/// its edge (x + y = 63) and its neighbour just outside (x + y = 64).
const INSIDE: (u32, u32) = (10, 10);
const OUTSIDE: (u32, u32) = (50, 50);
const EDGE: (u32, u32) = (20, 43);
const BEYOND: (u32, u32) = (21, 43);

/// The vertices: the red triangle at depth 0.25, then two triangles of
/// green over everything at 0.5 (which the fetch passes draw with too);
/// then the same two shapes again with pixel coordinates for a colour -
/// (0,0) at the upper left, (64,64) at the lower right - so that what a
/// pixel shader is given there is where it was interpolated.
const VERTICES: [[f32; 6]; 18] = [
    [-1.0, -1.0, 0.25, 1.0, 0.0, 0.0], [1.0, -1.0, 0.25, 1.0, 0.0, 0.0], [-1.0, 1.0, 0.25, 1.0, 0.0, 0.0],
    [-1.0, -1.0, 0.5, 0.0, 1.0, 0.0], [1.0, -1.0, 0.5, 0.0, 1.0, 0.0], [-1.0, 1.0, 0.5, 0.0, 1.0, 0.0],
    [1.0, -1.0, 0.5, 0.0, 1.0, 0.0], [1.0, 1.0, 0.5, 0.0, 1.0, 0.0], [-1.0, 1.0, 0.5, 0.0, 1.0, 0.0],
    [-1.0, -1.0, 0.5, 0.0, 0.0, 0.0], [1.0, -1.0, 0.5, 64.0, 0.0, 0.0], [-1.0, 1.0, 0.5, 0.0, 64.0, 0.0],
    [1.0, -1.0, 0.5, 64.0, 0.0, 0.0], [1.0, 1.0, 0.5, 64.0, 64.0, 0.0], [-1.0, 1.0, 0.5, 0.0, 64.0, 0.0],
    [-1.0, -1.0, 0.5, 0.0, 0.0, 0.0], [1.0, -1.0, 0.5, 64.0, 0.0, 0.0], [-1.0, 1.0, 0.5, 0.0, 64.0, 0.0],
];
/// Where each shape starts in them, and its vertices.
const TRIANGLE: (u32, u32) = (0, 3);
const QUAD: (u32, u32) = (3, 6);
const RAMP_QUAD: (u32, u32) = (9, 6);
const RAMP_TRIANGLE: (u32, u32) = (15, 3);
/// A pixel well inside everything, for the cases that cover the image.
const MIDDLE: (u32, u32) = (30, 30);

struct Gpu {
    device: vk::Device,
    queue: vk::Queue,
    cmd: vk::CommandBuffer,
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

/// An image with its memory, and a 2D view of all of it.
struct Picture {
    image: vk::Image,
    view: vk::ImageView,
    memory: vk::DeviceMemory,
    bytes: u64,
}

unsafe fn picture(g: &Gpu, format: vk::Format, samples: vk::SampleCountFlags, tiling: vk::ImageTiling,
                  usage: vk::ImageUsageFlags, aspect: vk::ImageAspectFlags, width: u32, height: u32) -> Picture {
    let null = core::ptr::null();
    unsafe {
        let mut image = vk::Image::null();
        check(vkCreateImage(g.device, &vk::ImageCreateInfo {
            image_type: vk::ImageType::TYPE_2D, format, extent: vk::Extent3D { width, height, depth: 1 },
            mip_levels: 1, array_layers: 1, samples, tiling, usage, ..Default::default() }, null, &mut image),
              20, b"vkCreateImage");
        let mut req = vk::MemoryRequirements::default();
        vkGetImageMemoryRequirements(g.device, image, &mut req);
        let memory = memory_for(g.device, &req, 21);
        check(vkBindImageMemory(g.device, image, memory, 0), 22, b"vkBindImageMemory");
        let mut view = vk::ImageView::null();
        check(vkCreateImageView(g.device, &vk::ImageViewCreateInfo {
            image, view_type: vk::ImageViewType::TYPE_2D, format,
            subresource_range: vk::ImageSubresourceRange {
                aspect_mask: aspect, base_mip_level: 0, level_count: 1, base_array_layer: 0, layer_count: 1,
            },
            ..Default::default() }, null, &mut view), 23, b"vkCreateImageView");
        Picture { image, view, memory, bytes: req.size }
    }
}

/// A linear colour image the program reads: its pixels and row pitch.
struct Readable {
    picture: Picture,
    mapped: *mut u8,
    pixels: *const u8,
    pitch: u64,
}

impl Readable {
    /// Every byte made 0x77 - no colour the scene has - so that a
    /// resolve or a draw that writes nothing shows, however right what
    /// was there before.
    unsafe fn spoil(&self) {
        unsafe {
            for i in 0..self.picture.bytes as usize {
                self.mapped.add(i).write_volatile(0x77);
            }
        }
    }

    /// R, G, B of pixel (x, y).
    unsafe fn rgb(&self, x: u32, y: u32) -> [u8; 3] {
        unsafe {
            let at = self.pixels.add((y as u64 * self.pitch + x as u64 * 4) as usize);
            [at.read_volatile(), at.add(1).read_volatile(), at.add(2).read_volatile()]
        }
    }
}

unsafe fn readable(g: &Gpu, width: u32, height: u32) -> Readable {
    unsafe {
        let usage = vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::TRANSFER_DST
            | vk::ImageUsageFlags::TRANSFER_SRC;
        let picture = picture(g, COLOUR, ONE, vk::ImageTiling::LINEAR, usage, vk::ImageAspectFlags::COLOR, width,
                              height);
        let mut l = vk::SubresourceLayout::default();
        vkGetImageSubresourceLayout(g.device, picture.image, &vk::ImageSubresource {
            aspect_mask: vk::ImageAspectFlags::COLOR, mip_level: 0, array_layer: 0 }, &mut l);
        let mut p: *mut c_void = core::ptr::null_mut();
        check(vkMapMemory(g.device, picture.memory, 0, picture.bytes, vk::MemoryMapFlags::empty(), &mut p), 24,
              b"vkMapMemory (a linear image)");
        Readable { mapped: p as *mut u8, pixels: (p as *const u8).add(l.offset as usize), pitch: l.row_pitch, picture }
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

const WHOLE: vk::Rect2D = vk::Rect2D {
    offset: vk::Offset2D { x: 0, y: 0 }, extent: vk::Extent2D { width: SIDE, height: SIDE },
};

fn layers(aspect: vk::ImageAspectFlags) -> vk::ImageSubresourceLayers {
    vk::ImageSubresourceLayers { aspect_mask: aspect, mip_level: 0, base_array_layer: 0, layer_count: 1 }
}

/// What a pipeline is made of here.
struct Recipe<'a> {
    fragment: vk::ShaderModule,
    layout: vk::PipelineLayout,
    samples: vk::SampleCountFlags,
    /// The depth format, test and write; None, no depth attachment.
    depth: Option<(vk::Format, bool, vk::CompareOp, bool)>,
    /// Sample shading asked for, with this minSampleShading.
    shading: Option<f32>,
    name: &'a [u8],
}

unsafe fn pipeline(g: &Gpu, vertex: vk::ShaderModule, r: &Recipe<'_>) -> vk::Pipeline {
    let stages = [
        vk::PipelineShaderStageCreateInfo {
            stage: vk::ShaderStageFlags::VERTEX, module: vertex, p_name: c"main".as_ptr(), ..Default::default()
        },
        vk::PipelineShaderStageCreateInfo {
            stage: vk::ShaderStageFlags::FRAGMENT, module: r.fragment, p_name: c"main".as_ptr(), ..Default::default()
        },
    ];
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
    let raster = vk::PipelineRasterizationStateCreateInfo {
        polygon_mode: vk::PolygonMode::FILL, cull_mode: vk::CullModeFlags::NONE, line_width: 1.0, ..Default::default()
    };
    let multisample = vk::PipelineMultisampleStateCreateInfo {
        rasterization_samples: r.samples, sample_shading_enable: r.shading.is_some() as vk::Bool32,
        min_sample_shading: r.shading.unwrap_or(0.0), ..Default::default()
    };
    let blend_attachment = vk::PipelineColorBlendAttachmentState {
        color_write_mask: vk::ColorComponentFlags::RGBA, ..Default::default()
    };
    let blend = vk::PipelineColorBlendStateCreateInfo {
        attachment_count: 1, p_attachments: &blend_attachment, ..Default::default()
    };
    let keep = vk::StencilOpState {
        fail_op: vk::StencilOp::KEEP, pass_op: vk::StencilOp::KEEP, depth_fail_op: vk::StencilOp::KEEP,
        compare_op: vk::CompareOp::ALWAYS, compare_mask: 0xff, write_mask: 0xff, reference: 0,
    };
    let (format, test, compare, write) = r.depth.unwrap_or((vk::Format::UNDEFINED, false, vk::CompareOp::ALWAYS, false));
    let ds = vk::PipelineDepthStencilStateCreateInfo {
        depth_test_enable: test as vk::Bool32, depth_write_enable: write as vk::Bool32, depth_compare_op: compare,
        front: keep, back: keep, min_depth_bounds: 0.0, max_depth_bounds: 1.0, ..Default::default()
    };
    let dynamic = [vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR];
    let dynamic_state = vk::PipelineDynamicStateCreateInfo {
        dynamic_state_count: 2, p_dynamic_states: dynamic.as_ptr(), ..Default::default()
    };
    let colour = COLOUR;
    let stencil = format == vk::Format::D24_UNORM_S8_UINT;
    let mut rendering = vk::PipelineRenderingCreateInfo {
        color_attachment_count: 1, p_color_attachment_formats: &colour, depth_attachment_format: format,
        stencil_attachment_format: if stencil { format } else { vk::Format::UNDEFINED },
        ..Default::default()
    };
    let info = vk::GraphicsPipelineCreateInfo {
        p_next: &mut rendering as *mut _ as *const c_void,
        stage_count: 2, p_stages: stages.as_ptr(),
        p_vertex_input_state: &vertex_input, p_input_assembly_state: &assembly,
        p_viewport_state: &viewport_state, p_rasterization_state: &raster,
        p_multisample_state: &multisample, p_depth_stencil_state: &ds, p_color_blend_state: &blend,
        p_dynamic_state: &dynamic_state, layout: r.layout,
        ..Default::default()
    };
    let mut p = vk::Pipeline::null();
    unsafe {
        let made = vkCreateGraphicsPipelines(g.device, vk::PipelineCache::null(), 1, &info, core::ptr::null(), &mut p);
        if made != vk::Result::SUCCESS {
            say(b"  the pipeline that ");
            say(r.name);
            say(b":\n");
        }
        check(made, 40, b"vkCreateGraphicsPipelines");
    }
    p
}

/// A resolved colour image against the scene: inside green, outside
/// blue, every pixel of the edge strictly between, the edge probe half
/// of each. One line.
unsafe fn resolved(tag: &[u8], what: &[u8], image: &Readable) -> bool {
    unsafe {
        let near = |got: [u8; 3], want: [u8; 3]| (0..3).all(|c| (got[c] as i32 - want[c] as i32).abs() <= 2);
        let (inside, outside, edge) = (image.rgb(INSIDE.0, INSIDE.1), image.rgb(OUTSIDE.0, OUTSIDE.1),
                                       image.rgb(EDGE.0, EDGE.1));
        // Strictly between: no red, and green and blue both well inside
        // 0..255 - neither the triangle's colour nor the clear's.
        let mut between = 0;
        for x in 0..SIDE {
            let [r, gr, b] = image.rgb(x, SIDE - 1 - x);
            if r <= 2 && gr > 2 && gr < 253 && b > 2 && b < 253 {
                between += 1;
            }
        }
        let half = edge[0] <= 2 && (126..=129).contains(&edge[1]) && (126..=129).contains(&edge[2]);
        say(b"  ");
        say(tag);
        say(b" ");
        say(what);
        say(b": inside (10,10) want 0 255 0 got");
        for c in inside {
            say(b" ");
            number(c as u64);
        }
        say(b"; outside (50,50) want 0 0 255 got");
        for c in outside {
            say(b" ");
            number(c as u64);
        }
        say(b"; edge pixels strictly between ");
        number(between);
        say(b" of 64; edge (20,43) want 0 127..128 127..128 got");
        for c in edge {
            say(b" ");
            number(c as u64);
        }
        verdict(near(inside, GREEN) && near(outside, BLUE) && between == 64 && half)
    }
}

/// Two resolved images, pixel for pixel. One line.
unsafe fn same(tag: &[u8], what: &[u8], a: &Readable, b: &Readable) -> bool {
    unsafe {
        let mut differ = 0u64;
        for y in 0..SIDE {
            for x in 0..SIDE {
                differ += (a.rgb(x, y) != b.rgb(x, y)) as u64;
            }
        }
        say(b"  ");
        say(tag);
        say(b" ");
        say(what);
        say(b": ");
        number(differ);
        say(b" of 4096 pixels differ - want 0");
        verdict(differ == 0)
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn start() -> ! {
    say(b"vkmsaa: four samples a pixel through Muninn's driver - drawn, resolved, fetched, copied, read back\n");
    let null = core::ptr::null();
    unsafe {
        let app = vk::ApplicationInfo {
            p_application_name: c"vkmsaa".as_ptr(),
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
        let mut v13 = vk::PhysicalDeviceVulkan13Features { dynamic_rendering: vk::TRUE, ..Default::default() };
        let dinfo = vk::DeviceCreateInfo {
            p_next: &mut v13 as *mut _ as *const c_void,
            queue_create_info_count: 1, p_queue_create_infos: &qinfo,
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
        let g = Gpu { device, queue, cmd };
        let mut all_right = true;

        // ---- offered ---------------------------------------------------
        let depth_formats: [(vk::Format, &[u8], bool); 2] = [
            (vk::Format::D32_SFLOAT, b"D32_SFLOAT", false),
            (vk::Format::D24_UNORM_S8_UINT, b"D24_UNORM_S8_UINT", true),
        ];
        let asked: [(vk::Format, &[u8], vk::ImageUsageFlags); 3] = [
            (COLOUR, b"R8G8B8A8_UNORM as a colour attachment, sampled",
             vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::SAMPLED),
            (depth_formats[0].0, b"D32_SFLOAT as a depth attachment", vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT),
            (depth_formats[1].0, b"D24_UNORM_S8_UINT as a depth attachment",
             vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT),
        ];
        for (format, name, usage) in asked {
            let mut p = vk::ImageFormatProperties::default();
            let r = vkGetPhysicalDeviceImageFormatProperties(physical, format, vk::ImageType::TYPE_2D,
                                                             vk::ImageTiling::OPTIMAL, usage,
                                                             vk::ImageCreateFlags::empty(), &mut p);
            say(b"  offered: ");
            say(name);
            say(b": sample counts ");
            hex(p.sample_counts.as_raw() as u64);
            say(b" - want 0x5 (one and four)");
            all_right &= verdict(r == vk::Result::SUCCESS && p.sample_counts == ONE | FOUR);
        }
        let mut props = vk::PhysicalDeviceProperties::default();
        vkGetPhysicalDeviceProperties(physical, &mut props);
        let l = &props.limits;
        let counts = [l.framebuffer_color_sample_counts, l.framebuffer_depth_sample_counts,
                      l.framebuffer_stencil_sample_counts, l.sampled_image_color_sample_counts,
                      l.sampled_image_integer_sample_counts, l.sampled_image_depth_sample_counts,
                      l.sampled_image_stencil_sample_counts];
        say(b"  offered: the limits' framebuffer colour, depth, stencil and sampled colour, integer, depth, \
              stencil sample counts");
        for c in counts {
            say(b" ");
            hex(c.as_raw() as u64);
        }
        say(b" - want 0x5 each");
        all_right &= verdict(counts.iter().all(|c| *c == ONE | FOUR));

        // ---- the vertices ----------------------------------------------
        let bytes = (VERTICES.len() * 24) as u64;
        let mut vb = vk::Buffer::null();
        check(vkCreateBuffer(device, &vk::BufferCreateInfo {
            size: bytes, usage: vk::BufferUsageFlags::VERTEX_BUFFER, ..Default::default() }, null, &mut vb),
              15, b"vkCreateBuffer (vertices)");
        let mut req = vk::MemoryRequirements::default();
        vkGetBufferMemoryRequirements(device, vb, &mut req);
        let vmem = memory_for(device, &req, 16);
        check(vkBindBufferMemory(device, vb, vmem, 0), 17, b"vkBindBufferMemory");
        let mut mapped: *mut c_void = core::ptr::null_mut();
        check(vkMapMemory(device, vmem, 0, bytes, vk::MemoryMapFlags::empty(), &mut mapped), 18, b"vkMapMemory");
        for (k, v) in VERTICES.iter().flatten().enumerate() {
            (mapped as *mut f32).add(k).write_volatile(*v);
        }

        // ---- a buffer the depth is read through -------------------------
        let depth_bytes = (SIDE * SIDE * 4) as u64;
        let mut readback = vk::Buffer::null();
        check(vkCreateBuffer(device, &vk::BufferCreateInfo {
            size: depth_bytes, usage: vk::BufferUsageFlags::TRANSFER_DST, ..Default::default() }, null, &mut readback),
              15, b"vkCreateBuffer (readback)");
        vkGetBufferMemoryRequirements(device, readback, &mut req);
        let rmem = memory_for(device, &req, 16);
        check(vkBindBufferMemory(device, readback, rmem, 0), 17, b"vkBindBufferMemory (readback)");
        let mut rp: *mut c_void = core::ptr::null_mut();
        check(vkMapMemory(device, rmem, 0, depth_bytes, vk::MemoryMapFlags::empty(), &mut rp), 18,
              b"vkMapMemory (readback)");
        let depth_words = rp as *const u32;

        // ---- the shaders, the layouts, a sampler -------------------------
        let module = |spirv: &[u8], code: u32| {
            let w = words(spirv);
            let mut m = vk::ShaderModule::null();
            check(vkCreateShaderModule(device, &vk::ShaderModuleCreateInfo {
                code_size: spirv.len(), p_code: w.as_ptr(), ..Default::default() }, null, &mut m),
                  code, b"vkCreateShaderModule");
            m
        };
        let (vert, scene, fetch, count) = (module(VERT, 19), module(SCENE, 19), module(FETCH, 19), module(COUNT, 19));
        let mut plain = vk::PipelineLayout::null();
        check(vkCreatePipelineLayout(device, &vk::PipelineLayoutCreateInfo::default(), null, &mut plain),
              19, b"vkCreatePipelineLayout");
        let set_binding = vk::DescriptorSetLayoutBinding {
            binding: 0, descriptor_type: vk::DescriptorType::COMBINED_IMAGE_SAMPLER, descriptor_count: 1,
            stage_flags: vk::ShaderStageFlags::FRAGMENT, ..Default::default()
        };
        let mut set_layout = vk::DescriptorSetLayout::null();
        check(vkCreateDescriptorSetLayout(device, &vk::DescriptorSetLayoutCreateInfo {
            binding_count: 1, p_bindings: &set_binding, ..Default::default() }, null, &mut set_layout),
              41, b"vkCreateDescriptorSetLayout");
        let push = vk::PushConstantRange { stage_flags: vk::ShaderStageFlags::FRAGMENT, offset: 0, size: 16 };
        let mut sampling = vk::PipelineLayout::null();
        check(vkCreatePipelineLayout(device, &vk::PipelineLayoutCreateInfo {
            set_layout_count: 1, p_set_layouts: &set_layout, push_constant_range_count: 1,
            p_push_constant_ranges: &push, ..Default::default() }, null, &mut sampling), 42, b"vkCreatePipelineLayout");
        let mut sampler = vk::Sampler::null();
        check(vkCreateSampler(device, &vk::SamplerCreateInfo {
            mag_filter: vk::Filter::NEAREST, min_filter: vk::Filter::NEAREST,
            mipmap_mode: vk::SamplerMipmapMode::NEAREST,
            address_mode_u: vk::SamplerAddressMode::CLAMP_TO_EDGE,
            address_mode_v: vk::SamplerAddressMode::CLAMP_TO_EDGE,
            address_mode_w: vk::SamplerAddressMode::CLAMP_TO_EDGE,
            max_anisotropy: 1.0, min_lod: 0.0, max_lod: vk::LOD_CLAMP_NONE,
            ..Default::default() }, null, &mut sampler), 43, b"vkCreateSampler");

        // ---- the images --------------------------------------------------
        let ms_usage = vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::SAMPLED
            | vk::ImageUsageFlags::TRANSFER_SRC | vk::ImageUsageFlags::TRANSFER_DST;
        let colour_aspect = vk::ImageAspectFlags::COLOR;
        let drawn = picture(&g, COLOUR, FOUR, vk::ImageTiling::OPTIMAL, ms_usage, colour_aspect, SIDE, SIDE);
        let copied = picture(&g, COLOUR, FOUR, vk::ImageTiling::OPTIMAL, ms_usage, colour_aspect, SIDE, SIDE);
        // nil's layout for 64x64 of four samples: 128x128 samples, 512
        // bytes by 128 rows, tiles of eight GOBs (height 64 chooses 3).
        say(b"  a 64x64 R8G8B8A8_UNORM image of four samples: ");
        number(drawn.bytes);
        say(b" bytes - want 65536 (128x128 samples of four bytes)");
        all_right &= verdict(drawn.bytes == 65536);
        let by_pass = readable(&g, SIDE, SIDE);
        let by_command = readable(&g, SIDE, SIDE);
        let of_copy = readable(&g, SIDE, SIDE);
        // Four columns for a pixel's four samples; a row for the image,
        // one for its copy, one for what the image says of itself.
        let strip = readable(&g, 4, 3);

        // ---- the sets ----------------------------------------------------
        let size = vk::DescriptorPoolSize { ty: vk::DescriptorType::COMBINED_IMAGE_SAMPLER, descriptor_count: 2 };
        let mut dpool = vk::DescriptorPool::null();
        check(vkCreateDescriptorPool(device, &vk::DescriptorPoolCreateInfo {
            max_sets: 2, pool_size_count: 1, p_pool_sizes: &size, ..Default::default() }, null, &mut dpool),
              44, b"vkCreateDescriptorPool");
        let set_layouts = [set_layout; 2];
        let mut sets = [vk::DescriptorSet::null(); 2];
        check(vkAllocateDescriptorSets(device, &vk::DescriptorSetAllocateInfo {
            descriptor_pool: dpool, descriptor_set_count: 2, p_set_layouts: set_layouts.as_ptr(), ..Default::default() },
                                       sets.as_mut_ptr()), 45, b"vkAllocateDescriptorSets");
        for (set, view) in [(sets[0], drawn.view), (sets[1], copied.view)] {
            let image = vk::DescriptorImageInfo {
                sampler, image_view: view, image_layout: vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
            };
            vkUpdateDescriptorSets(device, 1, &vk::WriteDescriptorSet {
                dst_set: set, dst_binding: 0, descriptor_count: 1,
                descriptor_type: vk::DescriptorType::COMBINED_IMAGE_SAMPLER, p_image_info: &image,
                ..Default::default() }, 0, null as *const vk::CopyDescriptorSet<'_>);
        }

        // ---- the pipelines that read samples ------------------------------
        let fetching = pipeline(&g, vert, &Recipe { fragment: fetch, layout: sampling, samples: ONE, depth: None,
                                                    shading: None, name: b"fetches one sample (fetch.frag)" });
        let counting = pipeline(&g, vert, &Recipe { fragment: count, layout: sampling, samples: ONE, depth: None,
                                                    shading: None, name: b"asks the sample count (count.frag)" });

        let viewport = |w: u32, h: u32| vk::Viewport {
            x: 0.0, y: 0.0, width: w as f32, height: h as f32, min_depth: 0.0, max_depth: 1.0 };
        let zero = 0u64;
        let colour_region = vk::ImageResolve {
            src_subresource: layers(colour_aspect), src_offset: vk::Offset3D::default(),
            dst_subresource: layers(colour_aspect), dst_offset: vk::Offset3D::default(),
            extent: vk::Extent3D { width: SIDE, height: SIDE, depth: 1 },
        };

        for (format, name, stencil) in depth_formats {
            let aspect = if stencil { vk::ImageAspectFlags::DEPTH | vk::ImageAspectFlags::STENCIL }
                         else { vk::ImageAspectFlags::DEPTH };
            let depth = picture(&g, format, FOUR, vk::ImageTiling::OPTIMAL, vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT,
                                aspect, SIDE, SIDE);
            let one_usage = vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT | vk::ImageUsageFlags::TRANSFER_SRC
                | vk::ImageUsageFlags::TRANSFER_DST;
            let depth_one = picture(&g, format, ONE, vk::ImageTiling::OPTIMAL, one_usage, aspect, SIDE, SIDE);
            let less = pipeline(&g, vert, &Recipe {
                fragment: scene, layout: plain, samples: FOUR, depth: Some((format, true, vk::CompareOp::LESS, true)),
                shading: None, name: b"draws the red triangle into four samples" });
            let greater = pipeline(&g, vert, &Recipe {
                fragment: scene, layout: plain, samples: FOUR,
                depth: Some((format, true, vk::CompareOp::GREATER, false)),
                shading: None, name: b"draws green where depth was written" });

            for image in [&by_pass, &by_command, &of_copy, &strip] {
                image.spoil();
            }

            // ---- the scene, resolved as the pass ends ---------------------
            begin(&g);
            let colour_at = vk::RenderingAttachmentInfo {
                image_view: drawn.view, image_layout: vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
                resolve_mode: vk::ResolveModeFlags::AVERAGE, resolve_image_view: by_pass.picture.view,
                resolve_image_layout: vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
                load_op: vk::AttachmentLoadOp::CLEAR, store_op: vk::AttachmentStoreOp::STORE,
                clear_value: vk::ClearValue { color: vk::ClearColorValue { float32: [0.0, 0.0, 1.0, 1.0] } },
                ..Default::default()
            };
            let depth_at = vk::RenderingAttachmentInfo {
                image_view: depth.view, image_layout: vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL,
                resolve_mode: vk::ResolveModeFlags::SAMPLE_ZERO, resolve_image_view: depth_one.view,
                resolve_image_layout: vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL,
                load_op: vk::AttachmentLoadOp::CLEAR, store_op: vk::AttachmentStoreOp::STORE,
                clear_value: vk::ClearValue { depth_stencil: vk::ClearDepthStencilValue { depth: 1.0, stencil: 0x5a } },
                ..Default::default()
            };
            vkCmdBeginRendering(g.cmd, &vk::RenderingInfo {
                render_area: WHOLE, layer_count: 1, color_attachment_count: 1, p_color_attachments: &colour_at,
                p_depth_attachment: &depth_at,
                p_stencil_attachment: if stencil { &depth_at } else { core::ptr::null() },
                ..Default::default()
            });
            vkCmdSetViewport(g.cmd, 0, 1, &viewport(SIDE, SIDE));
            vkCmdSetScissor(g.cmd, 0, 1, &WHOLE);
            vkCmdBindVertexBuffers(g.cmd, 0, 1, &vb, &zero);
            vkCmdBindPipeline(g.cmd, vk::PipelineBindPoint::GRAPHICS, less);
            vkCmdDraw(g.cmd, TRIANGLE.1, 1, TRIANGLE.0, 0);
            vkCmdBindPipeline(g.cmd, vk::PipelineBindPoint::GRAPHICS, greater);
            vkCmdDraw(g.cmd, QUAD.1, 1, QUAD.0, 0);
            vkCmdEndRendering(g.cmd);
            submit(&g);
            all_right &= resolved(name, b"pass resolve (AVERAGE, as the pass ends)", &by_pass);

            // ---- vkCmdResolveImage of the same image -----------------------
            begin(&g);
            barrier(&g);
            vkCmdResolveImage(g.cmd, drawn.image, vk::ImageLayout::TRANSFER_SRC_OPTIMAL, by_command.picture.image,
                              vk::ImageLayout::TRANSFER_DST_OPTIMAL, 1, &colour_region);
            submit(&g);
            all_right &= resolved(name, b"vkCmdResolveImage", &by_command);
            all_right &= same(name, b"vkCmdResolveImage against the pass's resolve", &by_command, &by_pass);

            // ---- a copy of the four samples, resolved ----------------------
            begin(&g);
            barrier(&g);
            vkCmdCopyImage(g.cmd, drawn.image, vk::ImageLayout::TRANSFER_SRC_OPTIMAL, copied.image,
                           vk::ImageLayout::TRANSFER_DST_OPTIMAL, 1, &vk::ImageCopy {
                               src_subresource: layers(colour_aspect), src_offset: vk::Offset3D::default(),
                               dst_subresource: layers(colour_aspect), dst_offset: vk::Offset3D::default(),
                               extent: vk::Extent3D { width: SIDE, height: SIDE, depth: 1 },
                           });
            barrier(&g);
            vkCmdResolveImage(g.cmd, copied.image, vk::ImageLayout::TRANSFER_SRC_OPTIMAL, of_copy.picture.image,
                              vk::ImageLayout::TRANSFER_DST_OPTIMAL, 1, &colour_region);
            submit(&g);
            all_right &= same(name, b"copy: a copy of the four-sample image, resolved, against the resolve", &of_copy,
                              &by_command);

            // ---- each sample of the edge pixel, by texelFetch ---------------
            begin(&g);
            barrier(&g);
            let strip_at = vk::RenderingAttachmentInfo {
                image_view: strip.picture.view, image_layout: vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
                load_op: vk::AttachmentLoadOp::CLEAR, store_op: vk::AttachmentStoreOp::STORE,
                clear_value: vk::ClearValue { color: vk::ClearColorValue { float32: [1.0, 0.0, 0.0, 1.0] } },
                ..Default::default()
            };
            let strip_area = vk::Rect2D { offset: vk::Offset2D { x: 0, y: 0 }, extent: vk::Extent2D { width: 4, height: 3 } };
            vkCmdBeginRendering(g.cmd, &vk::RenderingInfo {
                render_area: strip_area, layer_count: 1, color_attachment_count: 1, p_color_attachments: &strip_at,
                ..Default::default()
            });
            vkCmdSetViewport(g.cmd, 0, 1, &viewport(4, 3));
            vkCmdBindVertexBuffers(g.cmd, 0, 1, &vb, &zero);
            let at = [EDGE.0 as i32, EDGE.1 as i32, 0, 0];
            for row in 0..3 {
                let line = vk::Rect2D { offset: vk::Offset2D { x: 0, y: row }, extent: vk::Extent2D { width: 4, height: 1 } };
                vkCmdSetScissor(g.cmd, 0, 1, &line);
                vkCmdBindPipeline(g.cmd, vk::PipelineBindPoint::GRAPHICS, if row == 2 { counting } else { fetching });
                vkCmdBindDescriptorSets(g.cmd, vk::PipelineBindPoint::GRAPHICS, sampling, 0, 1,
                                        &sets[if row == 1 { 1 } else { 0 }], 0, core::ptr::null());
                vkCmdPushConstants(g.cmd, sampling, vk::ShaderStageFlags::FRAGMENT, 0, 16, at.as_ptr() as *const c_void);
                vkCmdDraw(g.cmd, QUAD.1, 1, QUAD.0, 0);
            }
            vkCmdEndRendering(g.cmd);
            submit(&g);
            let near = |got: [u8; 3], want: [u8; 3]| (0..3).all(|c| (got[c] as i32 - want[c] as i32).abs() <= 2);
            for (row, what) in [(0u32, &b"the image"[..]), (1, &b"its copy"[..])] {
                let s: [[u8; 3]; 4] = [strip.rgb(0, row), strip.rgb(1, row), strip.rgb(2, row), strip.rgb(3, row)];
                say(b"  ");
                say(name);
                say(b" samples of pixel (20,43) of ");
                say(what);
                say(b", by texelFetch: want 0 255 0, 0 0 255, 0 255 0, 0 0 255 got");
                for (k, c) in s.iter().enumerate() {
                    say(if k == 0 { b" " } else { b", " });
                    for (i, v) in c.iter().enumerate() {
                        if i > 0 {
                            say(b" ");
                        }
                        number(*v as u64);
                    }
                }
                let standard = near(s[0], GREEN) && near(s[1], BLUE) && near(s[2], GREEN) && near(s[3], BLUE);
                all_right &= verdict(standard);
                if row == 0 {
                    // A covered and an uncovered sample differ, wherever
                    // the samples are; and the four make the resolved pixel.
                    let covered = s.iter().filter(|c| near(**c, GREEN)).count();
                    let uncovered = s.iter().filter(|c| near(**c, BLUE)).count();
                    say(b"  ");
                    say(name);
                    say(b" samples of pixel (20,43): ");
                    number(covered as u64);
                    say(b" covered (green) and ");
                    number(uncovered as u64);
                    say(b" uncovered (blue) - want 2 and 2, so a covered and an uncovered sample differ");
                    all_right &= verdict(covered == 2 && uncovered == 2);
                    let edge = by_command.rgb(EDGE.0, EDGE.1);
                    let mean = |c: usize| (s.iter().map(|x| x[c] as u32).sum::<u32>() + 2) / 4;
                    say(b"  ");
                    say(name);
                    say(b" the mean of its four samples ");
                    for c in 0..3 {
                        number(mean(c) as u64);
                        say(b" ");
                    }
                    say(b"against the resolved pixel");
                    for c in edge {
                        say(b" ");
                        number(c as u64);
                    }
                    say(b" - want them within 1");
                    all_right &= verdict((0..3).all(|c| (mean(c) as i32 - edge[c] as i32).abs() <= 1));
                }
            }
            let said = strip.rgb(0, 2);
            say(b"  ");
            say(name);
            say(b" textureSamples and textureSize of the image: want 4 64 64 got");
            for c in said {
                say(b" ");
                number(c as u64);
            }
            all_right &= verdict(said == [4, 64, 64]);

            // ---- the depth, resolved as sample zero -------------------------
            let depth_out = vk::BufferImageCopy {
                buffer_offset: 0, buffer_row_length: 0, buffer_image_height: 0,
                image_subresource: layers(vk::ImageAspectFlags::DEPTH), image_offset: vk::Offset3D::default(),
                image_extent: vk::Extent3D { width: SIDE, height: SIDE, depth: 1 },
            };
            let word = |p: (u32, u32)| depth_words.add((p.1 * SIDE + p.0) as usize).read_volatile();
            // 0.25 and 1 as the format holds them: floats, or 24-bit
            // fractions under the stencil byte.
            let (quarter, whole, mask): (u32, u32, u32) =
                if stencil { (0x40_0000, 0xff_ffff, 0xff_ffff) } else { (0.25f32.to_bits(), 1.0f32.to_bits(), u32::MAX) };
            let close = |got: u32, want: u32| {
                if stencil { ((got & mask) as i64 - want as i64).abs() <= 2 }
                else { (f32::from_bits(got) - f32::from_bits(want)).abs() < 0.0001 }
            };
            let depths = |tag: &[u8], stencil_wanted: Option<u32>| -> bool {
                // Not a depth the scene has, in every word.
                for i in 0..(SIDE * SIDE) as usize {
                    (rp as *mut u32).add(i).write_volatile(0x7777_7777);
                }
                begin(&g);
                barrier(&g);
                vkCmdCopyImageToBuffer(g.cmd, depth_one.image, vk::ImageLayout::TRANSFER_SRC_OPTIMAL, readback, 1,
                                       &depth_out);
                submit(&g);
                let got = [word(INSIDE), word(OUTSIDE), word(EDGE), word(BEYOND)];
                say(b"  ");
                say(name);
                say(b" ");
                say(tag);
                say(b": depth words at (10,10), (50,50), (20,43), (21,43) want ");
                for (k, w) in [quarter, whole, quarter, whole].iter().enumerate() {
                    if k > 0 {
                        say(b", ");
                    }
                    hex(*w as u64);
                }
                say(b" (0.25, 1, 0.25, 1) got ");
                for (k, w) in got.iter().enumerate() {
                    if k > 0 {
                        say(b", ");
                    }
                    hex((*w & mask) as u64);
                }
                let mut right = close(got[0], quarter) && close(got[1], whole) && close(got[2], quarter)
                    && close(got[3], whole);
                if let Some(want) = stencil_wanted {
                    let mut other = 0u64;
                    for i in 0..(SIDE * SIDE) as usize {
                        other += (depth_words.add(i).read_volatile() >> 24 != want) as u64;
                    }
                    say(b"; stencil bytes other than ");
                    hex(want as u64);
                    say(b": ");
                    number(other);
                    say(b" of 4096");
                    right &= other == 0;
                }
                verdict(right)
            };
            all_right &= depths(b"depth resolve (SAMPLE_ZERO, as the pass ends)", stencil.then_some(0x5a));

            // ---- the depth alone, the stencil there kept --------------------
            if stencil {
                begin(&g);
                let range = vk::ImageSubresourceRange {
                    aspect_mask: aspect, base_mip_level: 0, level_count: 1, base_array_layer: 0, layer_count: 1,
                };
                vkCmdClearDepthStencilImage(g.cmd, depth_one.image, vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                                            &vk::ClearDepthStencilValue { depth: 0.0, stencil: 0x33 }, 1, &range);
                barrier(&g);
                let keep_colour = vk::RenderingAttachmentInfo {
                    image_view: drawn.view, image_layout: vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
                    load_op: vk::AttachmentLoadOp::LOAD, store_op: vk::AttachmentStoreOp::STORE, ..Default::default()
                };
                let depth_only = vk::RenderingAttachmentInfo {
                    image_view: depth.view, image_layout: vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL,
                    resolve_mode: vk::ResolveModeFlags::SAMPLE_ZERO, resolve_image_view: depth_one.view,
                    resolve_image_layout: vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL,
                    load_op: vk::AttachmentLoadOp::LOAD, store_op: vk::AttachmentStoreOp::STORE, ..Default::default()
                };
                let stencil_kept = vk::RenderingAttachmentInfo {
                    image_view: depth.view, image_layout: vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL,
                    resolve_mode: vk::ResolveModeFlags::NONE,
                    load_op: vk::AttachmentLoadOp::LOAD, store_op: vk::AttachmentStoreOp::STORE, ..Default::default()
                };
                vkCmdBeginRendering(g.cmd, &vk::RenderingInfo {
                    render_area: WHOLE, layer_count: 1, color_attachment_count: 1, p_color_attachments: &keep_colour,
                    p_depth_attachment: &depth_only, p_stencil_attachment: &stencil_kept, ..Default::default()
                });
                vkCmdEndRendering(g.cmd);
                submit(&g);
                all_right &= depths(b"depth resolved alone into an image cleared to depth 0, stencil 0x33", Some(0x33));
            }
        }

        // ---- the pixel shader and its samples ----------------------------
        //
        // One case: the four-sample image cleared to blue, a shape drawn
        // over it with a pipeline, and each sample of one pixel fetched.
        let shade = |p: vk::Pipeline, shape: (u32, u32), at: (u32, u32)| -> [[u8; 3]; 4] {
            strip.spoil();
            begin(&g);
            let colour_at = vk::RenderingAttachmentInfo {
                image_view: drawn.view, image_layout: vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
                load_op: vk::AttachmentLoadOp::CLEAR, store_op: vk::AttachmentStoreOp::STORE,
                clear_value: vk::ClearValue { color: vk::ClearColorValue { float32: [0.0, 0.0, 1.0, 1.0] } },
                ..Default::default()
            };
            vkCmdBeginRendering(g.cmd, &vk::RenderingInfo {
                render_area: WHOLE, layer_count: 1, color_attachment_count: 1, p_color_attachments: &colour_at,
                ..Default::default()
            });
            vkCmdSetViewport(g.cmd, 0, 1, &viewport(SIDE, SIDE));
            vkCmdSetScissor(g.cmd, 0, 1, &WHOLE);
            vkCmdBindVertexBuffers(g.cmd, 0, 1, &vb, &zero);
            vkCmdBindPipeline(g.cmd, vk::PipelineBindPoint::GRAPHICS, p);
            vkCmdDraw(g.cmd, shape.1, 1, shape.0, 0);
            vkCmdEndRendering(g.cmd);
            barrier(&g);
            let strip_at = vk::RenderingAttachmentInfo {
                image_view: strip.picture.view, image_layout: vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
                load_op: vk::AttachmentLoadOp::CLEAR, store_op: vk::AttachmentStoreOp::STORE,
                clear_value: vk::ClearValue { color: vk::ClearColorValue { float32: [1.0, 0.0, 0.0, 1.0] } },
                ..Default::default()
            };
            let line = vk::Rect2D { offset: vk::Offset2D { x: 0, y: 0 }, extent: vk::Extent2D { width: 4, height: 1 } };
            vkCmdBeginRendering(g.cmd, &vk::RenderingInfo {
                render_area: line, layer_count: 1, color_attachment_count: 1, p_color_attachments: &strip_at,
                ..Default::default()
            });
            vkCmdSetViewport(g.cmd, 0, 1, &viewport(4, 3));
            vkCmdSetScissor(g.cmd, 0, 1, &line);
            vkCmdBindVertexBuffers(g.cmd, 0, 1, &vb, &zero);
            vkCmdBindPipeline(g.cmd, vk::PipelineBindPoint::GRAPHICS, fetching);
            vkCmdBindDescriptorSets(g.cmd, vk::PipelineBindPoint::GRAPHICS, sampling, 0, 1, &sets[0], 0,
                                    core::ptr::null());
            let pixel = [at.0 as i32, at.1 as i32, 0, 0];
            vkCmdPushConstants(g.cmd, sampling, vk::ShaderStageFlags::FRAGMENT, 0, 16, pixel.as_ptr() as *const c_void);
            vkCmdDraw(g.cmd, QUAD.1, 1, QUAD.0, 0);
            vkCmdEndRendering(g.cmd);
            submit(&g);
            [strip.rgb(0, 0), strip.rgb(1, 0), strip.rgb(2, 0), strip.rgb(3, 0)]
        };
        // A case's line: what was wanted of each sample, where it is
        // known ahead, and what each holds.
        let told = |what: &[u8], want: &[u8], got: &[[u8; 3]; 4]| {
            say(b"  sample shading: ");
            say(what);
            if !want.is_empty() {
                say(b": want ");
                say(want);
            }
            say(b" got");
            for (k, c) in got.iter().enumerate() {
                say(if k == 0 { b" " } else { b", " });
                for (i, v) in c.iter().enumerate() {
                    if i > 0 {
                        say(b" ");
                    }
                    number(*v as u64);
                }
            }
        };
        let within = |got: u8, want: i32, by: i32| (got as i32 - want).abs() <= by;
        let near = |got: [u8; 3], want: [u8; 3]| (0..3).all(|c| (got[c] as i32 - want[c] as i32).abs() <= 2);
        let distinct = |got: &[[u8; 3]; 4], of: fn(&[u8; 3]) -> [u8; 2]| -> u64 {
            let mut n = 0;
            for k in 0..4 {
                if (0..k).all(|j| of(&got[j]) != of(&got[k])) {
                    n += 1;
                }
            }
            n
        };
        let colour_of: fn(&[u8; 3]) -> [u8; 2] = |c| [c[0], c[1]];
        let ramp = module(RAMP, 19);
        let four = |vertex: vk::ShaderModule, spirv: &[u8], shading: Option<f32>, name: &[u8]| {
            pipeline(&g, vertex, &Recipe { fragment: module(spirv, 19), layout: plain, samples: FOUR, depth: None,
                                           shading, name })
        };
        // Sixteenths of a pixel as bytes of a fraction: 6, 14, 2, 10 are
        // 0.375, 0.875, 0.125, 0.625 - 96, 223, 32, 159 of 255.
        let place = |sixteenths: i32| (sixteenths * 255 + 8) / 16;
        const X: [i32; 4] = [6, 14, 2, 10];
        const Y: [i32; 4] = [2, 6, 10, 14];

        // gl_SampleID and gl_SamplePosition.
        let p = four(vert, SAMPLE_ID, None, b"writes gl_SampleID and gl_SamplePosition (sampleid.frag)");
        let got = shade(p, QUAD, MIDDLE);
        told(b"gl_SampleID and gl_SamplePosition (in sixteenths) of each sample of pixel (30,30)",
             b"0 6 2, 1 14 6, 2 2 10, 3 10 14", &got);
        all_right &= verdict((0..4).all(|s| got[s][0] == s as u8 && within(got[s][1], X[s], 1) && within(got[s][2], Y[s], 1)));

        // gl_SampleMask written.
        let p = four(vert, MASK_OUT, None, b"writes gl_SampleMask (maskout.frag)");
        let got = shade(p, QUAD, MIDDLE);
        told(b"green drawn with gl_SampleMask written as 5, each sample of pixel (30,30)",
             b"0 255 0, 0 0 255, 0 255 0, 0 0 255", &got);
        all_right &= verdict((0..4).all(|s| near(got[s], if s % 2 == 0 { GREEN } else { BLUE })));

        // A sample input beside a plain one.
        let p = four(ramp, SAMPLE_IN, None, b"has a sample input and a plain one (sample.frag)");
        let got = shade(p, RAMP_QUAD, MIDDLE);
        told(b"a `sample` input's x, a plain input's x, the `sample` input's y - fractions of pixel coordinates - in \
               each sample of pixel (30,30)", b"96 128 32, 223 128 96, 32 128 159, 159 128 223", &got);
        let at_sample = (0..4).all(|s| within(got[s][0], place(X[s]), 3) && within(got[s][2], place(Y[s]), 3));
        let at_pixel = (0..4).all(|s| within(got[s][1], 128, 2));
        say(b"; the `sample` input ");
        say(if at_sample { b"is each sample's own place" } else { b"is NOT each sample's own place" });
        say(b", the plain one ");
        say(if at_pixel { b"the pixel's centre in all four" } else { b"NOT the pixel's centre in all four" });
        all_right &= verdict(at_sample && at_pixel);

        // A centroid input where the pixel's centre is on the edge.
        let p = four(ramp, CENTROID_IN, None, b"has a centroid input and a plain one (centroid.frag)");
        let got = shade(p, RAMP_TRIANGLE, EDGE);
        told(b"a `centroid` input's x and y and a plain input's x - fractions of pixel coordinates - in each sample \
               of edge pixel (20,43), whose centre is on the triangle's edge", b"", &got);
        let covered = got[0] == got[2] && got[0][0] as u32 + got[0][1] as u32 <= 250 && within(got[0][2], 128, 2);
        let clear = near(got[1], BLUE) && near(got[3], BLUE);
        say(b" - want samples 0 and 2 alike, their first two under 255 together (a place inside the triangle) and \
              their third 127..128 (the centre's), samples 1 and 3 the clear 0 0 255");
        all_right &= verdict(covered && clear);

        // Sample shading by the pipeline: none, half, all.
        let p = four(ramp, FORCED, None, b"reads gl_SampleMaskIn, no sample shading (forced.frag)");
        let got = shade(p, RAMP_QUAD, MIDDLE);
        told(b"no sample shading: a plain input's x and y (fractions) and gl_SampleMaskIn, each sample of pixel \
               (30,30)", b"128 128 15 in all four", &got);
        all_right &= verdict((0..4).all(|s| within(got[s][0], 128, 2) && within(got[s][1], 128, 2) && got[s][2] == 15));

        let p = four(ramp, FORCED, Some(0.5), b"reads gl_SampleMaskIn, minSampleShading 0.5 (forced.frag)");
        let got = shade(p, RAMP_QUAD, MIDDLE);
        told(b"minSampleShading 0.5: the same three in each sample of pixel (30,30)", b"", &got);
        // Each sample's value came from a run whose mask names it, and
        // samples of one mask hold one value.
        let values = distinct(&got, colour_of);
        let masks = (0..4).all(|s| (got[s][2] >> s) & 1 == 1
            && (0..4).all(|t| ((got[s][2] >> t) & 1 == 1) == (colour_of(&got[s]) == colour_of(&got[t]))));
        say(b" - ");
        number(values);
        say(b" distinct values, want 2; each sample ");
        say(if masks { b"in" } else { b"NOT in" });
        say(b" the mask its run read, and the samples of a mask alike (5 and 10 if the runs take samples 0 and 2, \
              then 1 and 3)");
        all_right &= verdict(values == 2 && masks);

        let p = four(ramp, FORCED, Some(1.0), b"reads gl_SampleMaskIn, minSampleShading 1 (forced.frag)");
        let got = shade(p, RAMP_QUAD, MIDDLE);
        told(b"minSampleShading 1: the same three in each sample of pixel (30,30)",
             b"96 32 1, 223 96 2, 32 159 4, 159 223 8", &got);
        all_right &= verdict((0..4).all(|s| within(got[s][0], place(X[s]), 3) && within(got[s][1], place(Y[s]), 3)
                                             && got[s][2] == 1 << s));

        vkDestroyDevice(device, null);
        if all_right {
            say(b"  every multisample case as worked out by hand\n");
            ExitProcess(0)
        }
        say(b"  WRONG: a multisample case came back other than worked out - see the lines above\n");
        ExitProcess(5)
    }
}
