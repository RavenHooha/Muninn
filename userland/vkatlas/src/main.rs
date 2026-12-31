//! A glyph atlas on Muninn's Vulkan driver, every texel and every pixel
//! compared: what Chrome asks of the driver to draw text.
//!
//! Chrome's text is Skia's, through ANGLE's Direct3D 11 and DXVK. Written
//! down on Windows with a layer under DXVK 3.2.1 (2026-12-31), it is:
//!
//! - an atlas of coverage, R8_UNORM 2048x2048, never drawn into. Glyphs
//!   arrive by vkCmdCopyBufferToImage2, one region a call, rows packed -
//!   512x28 at (0,0), 188x15 at (276,11), 512x63 at (0,14);
//! - for LCD text an atlas of R5G6B5_UNORM_PACK16, 2048x1024, filled the
//!   same way;
//! - quads of four attributes, each in a binding of its own: the place as
//!   R32G32_SFLOAT, the colour as R8G8B8A8_UNORM, the atlas coordinates in
//!   texels as R16G16_UINT, and four shorts as R16G16B16A16_SINT; drawn
//!   indexed, sixteen-bit indices, into B8G8R8A8_UNORM;
//! - a pixel shader that samples the atlas with a bias of -0.475, takes
//!   red and multiplies the colour by it, blended ONE and
//!   ONE_MINUS_SRC_ALPHA; for LCD text one that writes two colours,
//!   blended ONE and ONE_MINUS_SRC1_COLOR;
//! - masks beside the text: R8_UNORM images of odd sizes (51x51, 63x63)
//!   drawn into, some with more samples and resolved as the pass ends,
//!   copied whole image to image, then sampled like the atlas.
//!
//! The driver refused the quads' pipeline for R16G16_UINT, so no glyph
//! was drawn. This program does each of those things by itself and
//! compares what comes back with what it worked out, so the next thing
//! wrong has a line of its own:
//!
//! - offered: the formats, as the uses above need them.
//! - atlas: the R8 atlas filled whole and read whole; then Chrome's three
//!   uploads; then rectangles of odd sizes at odd places from a buffer
//!   whose rows and offsets are not theirs, the gaps poisoned; then
//!   rectangles copied from a smaller image; each time the whole atlas
//!   read back and every texel compared. Then a rectangle read out into
//!   rows longer than it, the bytes between untouched. The same for the
//!   R5G6B5 atlas, without the image copies.
//! - fetch: a quad whose pixel shader writes out the shorts it was given,
//!   so 0xfedc must arrive as 65244 and -32768 as that.
//! - text: six quads from the atlas blended over a cleared target, twice
//!   overlapping, with every extreme of the shorts; from the R8 atlas
//!   through a plain view; through a view of (ZERO, ZERO, ZERO, R); from
//!   an A8_UNORM atlas, which is what DXVK makes of Direct3D's A8; and
//!   from the R5G6B5 atlas with the two-colour blend. Every pixel of the
//!   target against the same blend done here: a step of 255 allowed for
//!   each quad over a pixel, and none where there is no quad.
//! - mask: a 51x51 R8 image drawn into, without and with blending, and
//!   read back; sampled as an atlas; and one of four samples resolved as
//!   its pass ends, an edge through the middle of its pixels.
//!
//! A line ends "- right" or "- WRONG", and a wrong one is followed by the
//! first four places that differ. Exit codes: 0 all right; 3 no device; 5
//! something came back wrong; 10 and up name the call that failed.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use ash::vk;
use core::ffi::c_void;

type Handle = *mut c_void;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetStdHandle(which: u32) -> Handle;
    fn WriteConsoleA(handle: Handle, buffer: *const u8, to_write: u32,
                     written: *mut u32, reserved: *mut c_void) -> i32;
    fn WriteFile(handle: Handle, buffer: *const u8, to_write: u32,
                 written: *mut u32, overlapped: *mut c_void) -> i32;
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
    fn vkGetPhysicalDeviceFeatures(p: vk::PhysicalDevice, out: *mut vk::PhysicalDeviceFeatures);
    fn vkGetPhysicalDeviceFormatProperties(p: vk::PhysicalDevice, f: vk::Format, out: *mut vk::FormatProperties);
    fn vkGetPhysicalDeviceMemoryProperties(p: vk::PhysicalDevice, out: *mut vk::PhysicalDeviceMemoryProperties);
    fn vkEnumerateDeviceExtensionProperties(p: vk::PhysicalDevice, layer: *const core::ffi::c_char, n: *mut u32,
                                            out: *mut vk::ExtensionProperties) -> vk::Result;
    fn vkCreateDevice(p: vk::PhysicalDevice, info: *const vk::DeviceCreateInfo<'_>, cb: Cb,
                      out: *mut vk::Device) -> vk::Result;
    fn vkDestroyDevice(d: vk::Device, cb: Cb);
    fn vkGetDeviceQueue(d: vk::Device, family: u32, index: u32, out: *mut vk::Queue);
    fn vkCreateImage(d: vk::Device, info: *const vk::ImageCreateInfo<'_>, cb: Cb, out: *mut vk::Image) -> vk::Result;
    fn vkGetImageMemoryRequirements(d: vk::Device, i: vk::Image, out: *mut vk::MemoryRequirements);
    fn vkBindImageMemory(d: vk::Device, i: vk::Image, m: vk::DeviceMemory, offset: u64) -> vk::Result;
    fn vkCreateImageView(d: vk::Device, info: *const vk::ImageViewCreateInfo<'_>, cb: Cb,
                         out: *mut vk::ImageView) -> vk::Result;
    fn vkCreateSampler(d: vk::Device, info: *const vk::SamplerCreateInfo<'_>, cb: Cb, out: *mut vk::Sampler) -> vk::Result;
    fn vkCreateShaderModule(d: vk::Device, info: *const vk::ShaderModuleCreateInfo<'_>, cb: Cb,
                            out: *mut vk::ShaderModule) -> vk::Result;
    fn vkCreateDescriptorSetLayout(d: vk::Device, info: *const vk::DescriptorSetLayoutCreateInfo<'_>, cb: Cb,
                                   out: *mut vk::DescriptorSetLayout) -> vk::Result;
    fn vkCreateDescriptorPool(d: vk::Device, info: *const vk::DescriptorPoolCreateInfo<'_>, cb: Cb,
                              out: *mut vk::DescriptorPool) -> vk::Result;
    fn vkAllocateDescriptorSets(d: vk::Device, info: *const vk::DescriptorSetAllocateInfo<'_>,
                                out: *mut vk::DescriptorSet) -> vk::Result;
    fn vkUpdateDescriptorSets(d: vk::Device, n: u32, writes: *const vk::WriteDescriptorSet<'_>, m: u32,
                              copies: *const vk::CopyDescriptorSet<'_>);
    fn vkCreatePipelineLayout(d: vk::Device, info: *const vk::PipelineLayoutCreateInfo<'_>, cb: Cb,
                              out: *mut vk::PipelineLayout) -> vk::Result;
    fn vkCreateGraphicsPipelines(d: vk::Device, cache: vk::PipelineCache, n: u32,
                                 infos: *const vk::GraphicsPipelineCreateInfo<'_>, cb: Cb,
                                 out: *mut vk::Pipeline) -> vk::Result;
    fn vkCreateBuffer(d: vk::Device, info: *const vk::BufferCreateInfo<'_>, cb: Cb, out: *mut vk::Buffer) -> vk::Result;
    fn vkGetBufferMemoryRequirements(d: vk::Device, b: vk::Buffer, out: *mut vk::MemoryRequirements);
    fn vkBindBufferMemory(d: vk::Device, b: vk::Buffer, m: vk::DeviceMemory, offset: u64) -> vk::Result;
    fn vkAllocateMemory(d: vk::Device, info: *const vk::MemoryAllocateInfo<'_>, cb: Cb,
                        out: *mut vk::DeviceMemory) -> vk::Result;
    fn vkMapMemory(d: vk::Device, m: vk::DeviceMemory, offset: u64, size: u64, flags: vk::MemoryMapFlags,
                   out: *mut *mut c_void) -> vk::Result;
    fn vkCreateCommandPool(d: vk::Device, info: *const vk::CommandPoolCreateInfo<'_>, cb: Cb,
                           out: *mut vk::CommandPool) -> vk::Result;
    fn vkAllocateCommandBuffers(d: vk::Device, info: *const vk::CommandBufferAllocateInfo<'_>,
                                out: *mut vk::CommandBuffer) -> vk::Result;
    fn vkBeginCommandBuffer(c: vk::CommandBuffer, info: *const vk::CommandBufferBeginInfo<'_>) -> vk::Result;
    fn vkEndCommandBuffer(c: vk::CommandBuffer) -> vk::Result;
    fn vkCmdPipelineBarrier(c: vk::CommandBuffer, src: vk::PipelineStageFlags, dst: vk::PipelineStageFlags,
                            flags: vk::DependencyFlags, n: u32, m: *const vk::MemoryBarrier<'_>, bn: u32,
                            b: *const vk::BufferMemoryBarrier<'_>, inn: u32, i: *const vk::ImageMemoryBarrier<'_>);
    fn vkCmdBeginRendering(c: vk::CommandBuffer, info: *const vk::RenderingInfo<'_>);
    fn vkCmdEndRendering(c: vk::CommandBuffer);
    fn vkCmdBindPipeline(c: vk::CommandBuffer, point: vk::PipelineBindPoint, p: vk::Pipeline);
    fn vkCmdBindDescriptorSets(c: vk::CommandBuffer, point: vk::PipelineBindPoint, l: vk::PipelineLayout, first: u32,
                               n: u32, sets: *const vk::DescriptorSet, dn: u32, d: *const u32);
    fn vkCmdPushConstants(c: vk::CommandBuffer, l: vk::PipelineLayout, stages: vk::ShaderStageFlags, offset: u32,
                          size: u32, data: *const c_void);
    fn vkCmdSetViewport(c: vk::CommandBuffer, first: u32, n: u32, v: *const vk::Viewport);
    fn vkCmdSetScissor(c: vk::CommandBuffer, first: u32, n: u32, r: *const vk::Rect2D);
    fn vkCmdBindVertexBuffers(c: vk::CommandBuffer, first: u32, n: u32, b: *const vk::Buffer, o: *const u64);
    fn vkCmdBindIndexBuffer(c: vk::CommandBuffer, b: vk::Buffer, offset: u64, kind: vk::IndexType);
    fn vkCmdDrawIndexed(c: vk::CommandBuffer, indices: u32, instances: u32, first: u32, vertex: i32,
                        first_instance: u32);
    fn vkCmdCopyImage(c: vk::CommandBuffer, s: vk::Image, sl: vk::ImageLayout, d: vk::Image, dl: vk::ImageLayout,
                      n: u32, r: *const vk::ImageCopy);
    fn vkCmdCopyBufferToImage(c: vk::CommandBuffer, b: vk::Buffer, i: vk::Image, l: vk::ImageLayout, n: u32,
                              r: *const vk::BufferImageCopy);
    fn vkCmdCopyImageToBuffer(c: vk::CommandBuffer, i: vk::Image, l: vk::ImageLayout, b: vk::Buffer, n: u32,
                              r: *const vk::BufferImageCopy);
    fn vkQueueSubmit(q: vk::Queue, n: u32, s: *const vk::SubmitInfo<'_>, fence: vk::Fence) -> vk::Result;
    fn vkQueueWaitIdle(q: vk::Queue) -> vk::Result;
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
pub unsafe extern "C" fn memmove(dst: *mut c_void, src: *const c_void, n: usize) -> *mut c_void {
    let (d, s) = (dst as *mut u8, src as *const u8);
    unsafe {
        if (d as usize) <= (s as usize) {
            for i in 0..n { d.add(i).write_volatile(s.add(i).read_volatile()); }
        } else {
            for i in (0..n).rev() { d.add(i).write_volatile(s.add(i).read_volatile()); }
        }
    }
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

/// To the console, or to the file or pipe standing in for it.
fn say(text: &str) {
    let mut written = 0u32;
    unsafe {
        let out = GetStdHandle(-11i32 as u32);
        if WriteConsoleA(out, text.as_ptr(), text.len() as u32, &mut written, core::ptr::null_mut()) == 0 {
            WriteFile(out, text.as_ptr(), text.len() as u32, &mut written, core::ptr::null_mut());
        }
    }
}

/// A call that must succeed, or the program says which and stops.
fn check(r: vk::Result, code: u32, what: &str) {
    if r != vk::Result::SUCCESS {
        say(&format!("  WRONG: {what} returned {}\n", r.as_raw()));
        unsafe { ExitProcess(code) }
    }
}

// ---- what is made and drawn ------------------------------------------------

const NONE: Cb = core::ptr::null();
const GENERAL: vk::ImageLayout = vk::ImageLayout::GENERAL;
const COLOR: vk::ImageAspectFlags = vk::ImageAspectFlags::COLOR;

const R8: vk::Format = vk::Format::R8_UNORM;
const A8: vk::Format = vk::Format::A8_UNORM_KHR;
const R565: vk::Format = vk::Format::R5G6B5_UNORM_PACK16;
/// What Chrome draws into.
const BGRA: vk::Format = vk::Format::B8G8R8A8_UNORM;

/// The target the text is drawn into, and what it is cleared to (red,
/// green, blue, alpha, of 255).
const TW: u32 = 256;
const TH: u32 = 128;
const CLEAR: [u8; 4] = [40, 90, 160, 200];
/// Chrome's masks are of sizes like this one.
const MASK: u32 = 51;

/// The buffer the processor writes and reads: an atlas whole, and room
/// beside it.
const STAGING: u64 = 9 << 20;
/// What fills the buffer before a copy out of an image, and the gaps of
/// one into an image: neither is a value a copy should leave behind.
const UNTOUCHED: u8 = 0xa5;
const POISON: u8 = 0xee;

/// Where each stream of the quads starts in the vertex buffer, and the
/// indices; room for 64 quads.
const POS_AT: u64 = 0;
const COLOUR_AT: u64 = 0x1000;
const UV_AT: u64 = 0x2000;
const STEP_AT: u64 = 0x3000;
const INDEX_AT: u64 = 0x4000;
const VERTEX_BYTES: u64 = 0x5000;

type Rect = (u32, u32, u32, u32); // x, y, width, height

/// The push constants of the shaders: pixels to clip space, texels to
/// atlas coordinates, which components of a texel are coverage, and what
/// seen.frag shows.
#[repr(C)]
#[derive(Clone, Copy)]
struct Push {
    to_clip: [f32; 2],
    atlas_inv: [f32; 2],
    select: [f32; 4],
    what: u32,
}

const RED_ONLY: [f32; 4] = [1.0, 0.0, 0.0, 0.0];
const ALL_FOUR: [f32; 4] = [1.0, 1.0, 1.0, 1.0];

/// A quad as Chrome's text has them: where it lands, how large, where in
/// the atlas its texels start, its colour (alpha already multiplied in),
/// and the four shorts - the first two added to the place and the last
/// two to the atlas coordinates by quad.vert, taken off again here when
/// the vertices are written, so the quad is where `dst` says only if the
/// shorts arrive as they were sent. A `raw` quad's atlas coordinates
/// are written as they stand, the same at every corner: what seen.frag
/// shows.
#[derive(Clone, Copy)]
struct Quad {
    dst: (f32, f32),
    size: (f32, f32),
    src: (u32, u32),
    colour: [u8; 4],
    step: [i16; 4],
    raw: bool,
}

fn quad(dst: (f32, f32), size: (f32, f32), src: (u32, u32), colour: [u8; 4], step: [i16; 4]) -> Quad {
    Quad { dst, size, src, colour, step, raw: false }
}

/// A quad of the R8 atlas as one of the R5G6B5 atlas, which is half as
/// high: its texels from half as far down, and never past the end.
fn for_lcd(q: &Quad) -> Quad {
    Quad { src: (q.src.0, (q.src.1 / 2).min(1024 - q.size.1 as u32)), ..*q }
}

/// How a pipeline blends.
#[derive(Clone, Copy, PartialEq)]
enum Blend {
    Off,
    /// ONE, ONE_MINUS_SRC_ALPHA: Skia's text and most else it draws.
    Over,
    /// ONE, ONE_MINUS_SRC1_COLOR and for alpha ONE_MINUS_SRC1_ALPHA:
    /// Skia's LCD text.
    Lcd,
}

/// Bytes that look like nothing in particular: byte `i` of series `seed`.
fn noise(seed: u32, i: u32) -> u8 {
    let mut x = i.wrapping_mul(0x9e37_79b9) ^ seed.wrapping_mul(0x85eb_ca6b);
    x ^= x >> 15;
    x = x.wrapping_mul(0x2c1b_3c6d);
    x ^= x >> 12;
    (x >> 8) as u8
}

/// A colour of 0..1 as the byte a UNORM target stores.
fn byte(v: f32) -> u8 {
    let v = if v < 0.0 { 0.0 } else if v > 1.0 { 1.0 } else { v };
    (v * 255.0 + 0.5) as u8
}

/// An image the processor keeps its own copy of.
struct Atlas {
    name: &'static str,
    image: vk::Image,
    w: u32,
    h: u32,
    /// Bytes a texel.
    el: usize,
    model: Vec<u8>,
}

impl Atlas {
    fn texel(&self, x: u32, y: u32) -> &[u8] {
        let at = (y * self.w + x) as usize * self.el;
        &self.model[at..at + self.el]
    }
}

/// The target as the processor works it out: red, green, blue, alpha,
/// and how many quads have been blended into each pixel.
struct Canvas {
    w: u32,
    px: Vec<[u8; 4]>,
    quads: Vec<u8>,
}

impl Canvas {
    fn new(w: u32, h: u32, clear: [u8; 4]) -> Canvas {
        Canvas { w, px: vec![clear; (w * h) as usize], quads: vec![0; (w * h) as usize] }
    }

    /// One fragment: `src + dst * (1 - less)`, component by component -
    /// `less` the source's alpha four times for ONE_MINUS_SRC_ALPHA, the
    /// second colour for ONE_MINUS_SRC1_COLOR - and stored as bytes, as
    /// the target stores it.
    fn blend(&mut self, x: u32, y: u32, src: [f32; 4], less: [f32; 4]) {
        let p = &mut self.px[(y * self.w + x) as usize];
        for c in 0..4 {
            p[c] = byte(src[c] + p[c] as f32 / 255.0 * (1.0 - less[c]));
        }
        self.quads[(y * self.w + x) as usize] += 1;
    }

    /// The pixels as bytes, `n` of each, and how far each may be from
    /// what the card stores: a step of 255 for each quad blended into
    /// it, since the card rounds each blend its own way and the next one
    /// starts from what was stored; nothing where no quad is.
    fn wanted(&self, n: usize) -> (Vec<u8>, &[u8]) {
        (self.px.iter().flat_map(|p| p[..n].iter().copied()).collect(), &self.quads)
    }

    /// A quad of text: each pixel's coverage from `cover`, given the
    /// texel it reads.
    fn text(&mut self, q: &Quad, cover: impl Fn(u32, u32) -> f32) {
        let col = q.colour.map(|c| c as f32 / 255.0);
        for j in 0..q.size.1 as u32 {
            for i in 0..q.size.0 as u32 {
                let k = cover(q.src.0 + i, q.src.1 + j);
                let src = col.map(|c| c * k);
                self.blend(q.dst.0 as u32 + i, q.dst.1 as u32 + j, src, [src[3]; 4]);
            }
        }
    }

    /// A quad of LCD text, as lcd.frag: a coverage for each of red, green
    /// and blue, and the largest of them for alpha.
    fn lcd(&mut self, q: &Quad, cover: impl Fn(u32, u32) -> [f32; 3]) {
        let col = q.colour.map(|c| c as f32 / 255.0);
        for j in 0..q.size.1 as u32 {
            for i in 0..q.size.0 as u32 {
                let k = cover(q.src.0 + i, q.src.1 + j);
                let a = if k[2] > k[1] { k[2] } else { k[1] };
                let a = if a > k[0] { a } else { k[0] };
                let src = [k[0] * col[0], k[1] * col[1], k[2] * col[2], a * col[3]];
                let less = [k[0] * col[3], k[1] * col[3], k[2] * col[3], a * col[3]];
                self.blend(q.dst.0 as u32 + i, q.dst.1 as u32 + j, src, less);
            }
        }
    }
}

struct Gpu {
    device: vk::Device,
    queue: vk::Queue,
    cmd: vk::CommandBuffer,
    memory: vk::PhysicalDeviceMemoryProperties,
    staging: vk::Buffer,
    seen: *mut u8,
    vertices: vk::Buffer,
    written: *mut u8,
    layout: vk::PipelineLayout,
    set_layout: vk::DescriptorSetLayout,
    sets: vk::DescriptorPool,
    sampler: vk::Sampler,
    quad: vk::ShaderModule,
    wrong: u32,
}

fn layers() -> vk::ImageSubresourceLayers {
    vk::ImageSubresourceLayers { aspect_mask: COLOR, mip_level: 0, base_array_layer: 0, layer_count: 1 }
}

fn area((x, y, w, h): Rect) -> vk::Rect2D {
    vk::Rect2D { offset: vk::Offset2D { x: x as i32, y: y as i32 }, extent: vk::Extent2D { width: w, height: h } }
}

/// A region of level 0: `row` and `rows` are the buffer's row length and
/// image height in texels, zero for the rectangle's own.
fn region((x, y, w, h): Rect, at: u64, row: u32, rows: u32) -> vk::BufferImageCopy {
    vk::BufferImageCopy {
        buffer_offset: at, buffer_row_length: row, buffer_image_height: rows, image_subresource: layers(),
        image_offset: vk::Offset3D { x: x as i32, y: y as i32, z: 0 },
        image_extent: vk::Extent3D { width: w, height: h, depth: 1 },
    }
}

impl Gpu {
    /// A memory type of `bits` with all of `want`, and none of `not`.
    fn kind(&self, bits: u32, want: vk::MemoryPropertyFlags, not: vk::MemoryPropertyFlags) -> Option<u32> {
        (0..self.memory.memory_type_count).find(|&i| {
            let f = self.memory.memory_types[i as usize].property_flags;
            bits >> i & 1 != 0 && f.contains(want) && !f.intersects(not)
        })
    }

    /// Memory of the card's own that the processor cannot see, where
    /// DXVK puts its images; any that will do on a card with none.
    fn own(&self, bits: u32) -> u32 {
        let (own, seen) = (vk::MemoryPropertyFlags::DEVICE_LOCAL, vk::MemoryPropertyFlags::HOST_VISIBLE);
        self.kind(bits, own, seen).or_else(|| self.kind(bits, own, vk::MemoryPropertyFlags::empty()))
            .or_else(|| self.kind(bits, vk::MemoryPropertyFlags::empty(), vk::MemoryPropertyFlags::empty()))
            .unwrap_or(0)
    }

    fn allocate(&self, size: u64, kind: u32) -> vk::DeviceMemory {
        let mut m = vk::DeviceMemory::null();
        let info = vk::MemoryAllocateInfo { allocation_size: size, memory_type_index: kind, ..Default::default() };
        check(unsafe { vkAllocateMemory(self.device, &info, NONE, &mut m) }, 40, "vkAllocateMemory");
        m
    }

    /// A buffer the processor sees, and where it sees it.
    fn seen_buffer(&self, size: u64, usage: vk::BufferUsageFlags) -> (vk::Buffer, *mut u8) {
        let mut b = vk::Buffer::null();
        let mut req = vk::MemoryRequirements::default();
        let mut at: *mut c_void = core::ptr::null_mut();
        let seen = vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT;
        unsafe {
            check(vkCreateBuffer(self.device, &vk::BufferCreateInfo { size, usage, ..Default::default() }, NONE, &mut b),
                  41, "vkCreateBuffer");
            vkGetBufferMemoryRequirements(self.device, b, &mut req);
            let none = vk::MemoryPropertyFlags::empty();
            let Some(kind) = self.kind(req.memory_type_bits, seen | vk::MemoryPropertyFlags::HOST_CACHED, none)
                .or_else(|| self.kind(req.memory_type_bits, seen, none)) else {
                say("  WRONG: no memory the processor sees\n");
                ExitProcess(21)
            };
            let m = self.allocate(req.size, kind);
            check(vkBindBufferMemory(self.device, b, m, 0), 46, "vkBindBufferMemory");
            check(vkMapMemory(self.device, m, 0, size, vk::MemoryMapFlags::empty(), &mut at), 22, "vkMapMemory");
        }
        (b, at as *mut u8)
    }

    /// A 2D image of one level in the card's own memory, made GENERAL.
    fn image(&self, format: vk::Format, (width, height): (u32, u32), usage: vk::ImageUsageFlags,
             samples: vk::SampleCountFlags) -> vk::Image {
        let mut i = vk::Image::null();
        let mut req = vk::MemoryRequirements::default();
        let info = vk::ImageCreateInfo {
            image_type: vk::ImageType::TYPE_2D, format, extent: vk::Extent3D { width, height, depth: 1 },
            mip_levels: 1, array_layers: 1, samples, tiling: vk::ImageTiling::OPTIMAL, usage, ..Default::default()
        };
        unsafe {
            check(vkCreateImage(self.device, &info, NONE, &mut i), 42, "vkCreateImage");
            vkGetImageMemoryRequirements(self.device, i, &mut req);
            let m = self.allocate(req.size, self.own(req.memory_type_bits));
            check(vkBindImageMemory(self.device, i, m, 0), 47, "vkBindImageMemory");
        }
        self.run(|c| {
            let b = vk::ImageMemoryBarrier {
                dst_access_mask: vk::AccessFlags::MEMORY_READ | vk::AccessFlags::MEMORY_WRITE,
                old_layout: vk::ImageLayout::UNDEFINED, new_layout: GENERAL,
                src_queue_family_index: vk::QUEUE_FAMILY_IGNORED, dst_queue_family_index: vk::QUEUE_FAMILY_IGNORED,
                image: i, subresource_range: vk::ImageSubresourceRange {
                    aspect_mask: COLOR, base_mip_level: 0, level_count: 1, base_array_layer: 0, layer_count: 1 },
                ..Default::default()
            };
            let stages = vk::PipelineStageFlags::ALL_COMMANDS;
            unsafe {
                vkCmdPipelineBarrier(c, stages, stages, vk::DependencyFlags::empty(), 0, core::ptr::null(), 0,
                                     core::ptr::null(), 1, &b);
            }
        });
        i
    }

    fn view(&self, image: vk::Image, format: vk::Format, components: vk::ComponentMapping) -> vk::ImageView {
        let mut v = vk::ImageView::null();
        let info = vk::ImageViewCreateInfo {
            image, view_type: vk::ImageViewType::TYPE_2D, format, components,
            subresource_range: vk::ImageSubresourceRange { aspect_mask: COLOR, base_mip_level: 0, level_count: 1,
                                                           base_array_layer: 0, layer_count: 1 },
            ..Default::default()
        };
        check(unsafe { vkCreateImageView(self.device, &info, NONE, &mut v) }, 43, "vkCreateImageView");
        v
    }

    /// A set whose one texture is `view`.
    fn set(&self, view: vk::ImageView) -> vk::DescriptorSet {
        let mut set = vk::DescriptorSet::null();
        let image = vk::DescriptorImageInfo { sampler: self.sampler, image_view: view, image_layout: GENERAL };
        unsafe {
            check(vkAllocateDescriptorSets(self.device, &vk::DescriptorSetAllocateInfo {
                descriptor_pool: self.sets, descriptor_set_count: 1, p_set_layouts: &self.set_layout,
                ..Default::default() }, &mut set), 17, "vkAllocateDescriptorSets");
            vkUpdateDescriptorSets(self.device, 1, &vk::WriteDescriptorSet {
                dst_set: set, descriptor_count: 1, descriptor_type: vk::DescriptorType::COMBINED_IMAGE_SAMPLER,
                p_image_info: &image, ..Default::default() }, 0, core::ptr::null());
        }
        set
    }

    /// Record with `f`, submit, wait. Everything recorded before is done
    /// and visible to what is recorded, and what is recorded to the
    /// processor after.
    fn run(&self, f: impl FnOnce(vk::CommandBuffer)) {
        let c = self.cmd;
        unsafe {
            check(vkBeginCommandBuffer(c, &vk::CommandBufferBeginInfo::default()), 50, "vkBeginCommandBuffer");
            self.barrier();
            f(c);
            self.barrier();
            check(vkEndCommandBuffer(c), 51, "vkEndCommandBuffer");
            let s = vk::SubmitInfo { command_buffer_count: 1, p_command_buffers: &c, ..Default::default() };
            check(vkQueueSubmit(self.queue, 1, &s, vk::Fence::null()), 52, "vkQueueSubmit");
            check(vkQueueWaitIdle(self.queue), 53, "vkQueueWaitIdle");
        }
    }

    fn barrier(&self) {
        let m = vk::MemoryBarrier {
            src_access_mask: vk::AccessFlags::MEMORY_WRITE | vk::AccessFlags::HOST_WRITE,
            dst_access_mask: vk::AccessFlags::MEMORY_READ | vk::AccessFlags::MEMORY_WRITE | vk::AccessFlags::HOST_READ,
            ..Default::default()
        };
        let stages = vk::PipelineStageFlags::ALL_COMMANDS | vk::PipelineStageFlags::HOST;
        unsafe {
            vkCmdPipelineBarrier(self.cmd, stages, stages, vk::DependencyFlags::empty(), 1, &m, 0, core::ptr::null(),
                                 0, core::ptr::null());
        }
    }

    /// What the staging buffer holds from `at`.
    fn bytes(&self, at: u64, n: usize) -> &'static [u8] {
        unsafe { core::slice::from_raw_parts(self.seen.add(at as usize), n) }
    }

    fn fill(&self, at: u64, n: usize, with: u8) {
        unsafe { core::ptr::write_bytes(self.seen.add(at as usize), with, n) };
    }

    // ---- an atlas, in and out ----------------------------------------------

    fn atlas(&self, name: &'static str, format: vk::Format, (w, h): (u32, u32), el: usize,
             usage: vk::ImageUsageFlags) -> Atlas {
        let image = self.image(format, (w, h), usage, vk::SampleCountFlags::TYPE_1);
        Atlas { name, image, w, h, el, model: vec![0; (w * h) as usize * el] }
    }

    /// A rectangle of new texels into an atlas from the buffer at `at`,
    /// whose rows are `row` texels long and of which the rectangle's
    /// part is `rows` high (zero: the rectangle's own). Every byte of the
    /// buffer's part that is not a texel of the rectangle is poison.
    fn put(&self, a: &mut Atlas, r: Rect, at: u64, row: u32, rows: u32, seed: u32) {
        let (x, y, w, h) = r;
        let row_texels = if row == 0 { w } else { row };
        let span = (row_texels * if rows == 0 { h } else { rows }) as usize * a.el;
        self.fill(at, span, POISON);
        for j in 0..h {
            for i in 0..w {
                for b in 0..a.el {
                    let v = noise(seed, ((j * w + i) as usize * a.el + b) as u32);
                    unsafe { self.seen.add(at as usize + (j * row_texels + i) as usize * a.el + b).write(v) };
                    a.model[((y + j) * a.w + x + i) as usize * a.el + b] = v;
                }
            }
        }
        self.run(|c| unsafe {
            vkCmdCopyBufferToImage(c, self.staging, a.image, GENERAL, 1, &region(r, at, row, rows));
        });
    }

    /// A rectangle of one atlas into another, image to image.
    fn copy(&self, from: &Atlas, to: &mut Atlas, (sx, sy): (u32, u32), (dx, dy): (u32, u32), (w, h): (u32, u32)) {
        for j in 0..h {
            for i in 0..w {
                let at = ((dy + j) * to.w + dx + i) as usize * to.el;
                to.model[at..at + to.el].copy_from_slice(from.texel(sx + i, sy + j));
            }
        }
        self.run(|c| unsafe {
            vkCmdCopyImage(c, from.image, GENERAL, to.image, GENERAL, 1, &vk::ImageCopy {
                src_subresource: layers(), src_offset: vk::Offset3D { x: sx as i32, y: sy as i32, z: 0 },
                dst_subresource: layers(), dst_offset: vk::Offset3D { x: dx as i32, y: dy as i32, z: 0 },
                extent: vk::Extent3D { width: w, height: h, depth: 1 },
            });
        });
    }

    /// An image of `el` bytes a texel copied out whole, rows packed. The
    /// buffer is filled with something else first, so that a copy which
    /// never happened is not taken for the one before it.
    fn out(&self, image: vk::Image, (w, h): (u32, u32), el: usize) -> &'static [u8] {
        let n = (w * h) as usize * el;
        self.fill(0, n, UNTOUCHED);
        self.run(|c| unsafe {
            vkCmdCopyImageToBuffer(c, image, GENERAL, self.staging, 1, &region((0, 0, w, h), 0, 0, 0));
        });
        self.bytes(0, n)
    }

    /// One line: how many of the texels of `got` are further from `want`
    /// in some byte than `near` allows theirs (none: not at all), and the
    /// first four that are.
    fn compare(&mut self, what: &str, got: &[u8], want: &[u8], w: u32, el: usize, near: Option<&[u8]>) {
        let mut bad = 0usize;
        let mut first = String::new();
        for (i, (g, t)) in got.chunks_exact(el).zip(want.chunks_exact(el)).enumerate() {
            let near = near.map_or(0, |n| n[i]);
            if g.iter().zip(t).any(|(a, b)| a.abs_diff(*b) > near) {
                bad += 1;
                if bad <= 4 {
                    first.push_str(&format!("    at ({}, {}): want {t:?} got {g:?}\n", i as u32 % w, i as u32 / w));
                }
            }
        }
        self.line(&format!("{what}: {bad} of {} differ - want 0", want.len() / el), bad == 0);
        say(&first);
    }

    fn line(&mut self, text: &str, right: bool) {
        say(&format!("  {text} - {}\n", if right { "right" } else { "WRONG" }));
        self.wrong += !right as u32;
    }

    /// An atlas read back whole against the processor's copy.
    fn same(&mut self, a: &Atlas, what: &str) {
        let got = self.out(a.image, (a.w, a.h), a.el);
        self.compare(&format!("atlas {}: {what}", a.name), got, &a.model, a.w, a.el, None);
    }

    /// What every atlas goes through: filled whole, read whole; Chrome's
    /// own uploads; then odd rectangles from rows and offsets not theirs.
    fn fill_and_check(&mut self, a: &mut Atlas, chrome: &[Rect], odd: &[(Rect, u32, u32)]) {
        self.put(a, (0, 0, a.w, a.h), 0, 0, 0, 1);
        self.same(a, "filled whole from a buffer, read back whole");
        // Rows packed, each upload on a boundary of 256 bytes: DXVK's.
        let mut at = 0u64;
        for (k, r) in chrome.iter().enumerate() {
            self.put(a, *r, at, r.2, r.3, 10 + k as u32);
            at = (at + (r.2 * r.3) as u64 * a.el as u64).next_multiple_of(256);
        }
        self.same(a, &format!("Chrome's {} uploads, rows packed", chrome.len()));
        // Each from an offset that is no multiple of four texels, rows
        // longer than the rectangle and more of them where it says.
        let mut at = a.el as u64;
        for (k, (r, row, rows)) in odd.iter().enumerate() {
            self.put(a, *r, at, *row, *rows, 40 + k as u32);
            let span = (if *row == 0 { r.2 } else { *row } * if *rows == 0 { r.3 } else { *rows }) as u64;
            at += (span + 3) * a.el as u64;
        }
        self.same(a, &format!("{} rectangles of odd sizes at odd places, from rows and offsets not theirs", odd.len()));
    }

    /// A rectangle read out at `at` into rows of `row` texels: its texels
    /// where they belong, and every other byte of the buffer's part as
    /// it was.
    fn out_part(&mut self, a: &Atlas, r: Rect, at: u64, row: u32, rows: u32) {
        let (x, y, w, h) = r;
        let n = at as usize + (row * rows) as usize * a.el;
        self.fill(0, n, UNTOUCHED);
        self.run(|c| unsafe {
            vkCmdCopyImageToBuffer(c, a.image, GENERAL, self.staging, 1, &region(r, at, row, rows));
        });
        let got = self.bytes(0, n);
        let mut want = vec![UNTOUCHED; n];
        for j in 0..h {
            for i in 0..w {
                let to = at as usize + (j * row + i) as usize * a.el;
                want[to..to + a.el].copy_from_slice(a.texel(x + i, y + j));
            }
        }
        let bad = got.iter().zip(&want).filter(|(g, t)| g != t).count();
        let first = got.iter().zip(&want).position(|(g, t)| g != t);
        self.line(&format!("atlas {}: {w}x{h} at ({x}, {y}) read out into rows of {row} from byte {at}: {bad} of {n} \
                            bytes differ - want 0", a.name), bad == 0);
        if let Some(i) = first {
            say(&format!("    the first at byte {i}: want {:#x} got {:#x}\n", want[i], got[i]));
        }
    }

    // ---- quads ---------------------------------------------------------------

    /// The quads' vertices, each attribute in its own stream, and six
    /// indices a quad.
    fn load(&self, quads: &[Quad]) {
        let corners = [(0.0f32, 0.0f32), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0)];
        unsafe {
            for (k, q) in quads.iter().enumerate() {
                for (n, (cx, cy)) in corners.iter().enumerate() {
                    let v = k * 4 + n;
                    let pos = self.written.add(POS_AT as usize + v * 8) as *mut f32;
                    pos.write_unaligned(q.dst.0 + cx * q.size.0 - q.step[0] as f32);
                    pos.add(1).write_unaligned(q.dst.1 + cy * q.size.1 - q.step[1] as f32);
                    let colour = self.written.add(COLOUR_AT as usize + v * 4);
                    for c in 0..4 {
                        colour.add(c).write(q.colour[c]);
                    }
                    let uv = self.written.add(UV_AT as usize + v * 4) as *mut u16;
                    let (u, w) = if q.raw { (q.src.0 as i32, q.src.1 as i32) } else {
                        (q.src.0 as i32 + (cx * q.size.0) as i32 - q.step[2] as i32,
                         q.src.1 as i32 + (cy * q.size.1) as i32 - q.step[3] as i32)
                    };
                    uv.write_unaligned(u as u16);
                    uv.add(1).write_unaligned(w as u16);
                    let step = self.written.add(STEP_AT as usize + v * 8) as *mut i16;
                    for c in 0..4 {
                        step.add(c).write_unaligned(q.step[c]);
                    }
                }
                let index = self.written.add(INDEX_AT as usize + k * 12) as *mut u16;
                for (n, i) in [0u16, 1, 2, 2, 1, 3].iter().enumerate() {
                    index.add(n).write_unaligned(k as u16 * 4 + i);
                }
            }
        }
    }

    /// Chrome's pipeline for a quad: four bindings of one attribute each,
    /// a triangle list, no depth. None, and a line saying so, if the
    /// driver refuses it.
    fn pipeline(&mut self, name: &str, frag: vk::ShaderModule, target: vk::Format, samples: vk::SampleCountFlags,
                blend: Blend) -> Option<vk::Pipeline> {
        let stage = |stage, module| vk::PipelineShaderStageCreateInfo {
            stage, module, p_name: c"main".as_ptr(), ..Default::default()
        };
        let stages = [stage(vk::ShaderStageFlags::VERTEX, self.quad), stage(vk::ShaderStageFlags::FRAGMENT, frag)];
        let formats = [(vk::Format::R32G32_SFLOAT, 8), (vk::Format::R8G8B8A8_UNORM, 4), (vk::Format::R16G16_UINT, 4),
                       (vk::Format::R16G16B16A16_SINT, 8)];
        let bindings: Vec<_> = formats.iter().enumerate().map(|(k, f)| vk::VertexInputBindingDescription {
            binding: k as u32, stride: f.1, input_rate: vk::VertexInputRate::VERTEX }).collect();
        let attributes: Vec<_> = formats.iter().enumerate().map(|(k, f)| vk::VertexInputAttributeDescription {
            location: k as u32, binding: k as u32, format: f.0, offset: 0 }).collect();
        let vertex = vk::PipelineVertexInputStateCreateInfo {
            vertex_binding_description_count: 4, p_vertex_binding_descriptions: bindings.as_ptr(),
            vertex_attribute_description_count: 4, p_vertex_attribute_descriptions: attributes.as_ptr(),
            ..Default::default()
        };
        let assembly = vk::PipelineInputAssemblyStateCreateInfo {
            topology: vk::PrimitiveTopology::TRIANGLE_LIST, ..Default::default()
        };
        let viewport = vk::PipelineViewportStateCreateInfo { viewport_count: 1, scissor_count: 1, ..Default::default() };
        let raster = vk::PipelineRasterizationStateCreateInfo {
            polygon_mode: vk::PolygonMode::FILL, cull_mode: vk::CullModeFlags::NONE, line_width: 1.0, ..Default::default()
        };
        let multisample = vk::PipelineMultisampleStateCreateInfo { rasterization_samples: samples, ..Default::default() };
        use vk::BlendFactor as F;
        let (colour, alpha) = match blend {
            Blend::Lcd => (F::ONE_MINUS_SRC1_COLOR, F::ONE_MINUS_SRC1_ALPHA),
            _ => (F::ONE_MINUS_SRC_ALPHA, F::ONE_MINUS_SRC_ALPHA),
        };
        let attachment = vk::PipelineColorBlendAttachmentState {
            blend_enable: (blend != Blend::Off) as vk::Bool32, src_color_blend_factor: F::ONE,
            dst_color_blend_factor: colour, color_blend_op: vk::BlendOp::ADD, src_alpha_blend_factor: F::ONE,
            dst_alpha_blend_factor: alpha, alpha_blend_op: vk::BlendOp::ADD,
            color_write_mask: vk::ColorComponentFlags::RGBA,
        };
        let blending = vk::PipelineColorBlendStateCreateInfo {
            attachment_count: 1, p_attachments: &attachment, ..Default::default()
        };
        let states = [vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR];
        let dynamic = vk::PipelineDynamicStateCreateInfo {
            dynamic_state_count: 2, p_dynamic_states: states.as_ptr(), ..Default::default()
        };
        let rendering = vk::PipelineRenderingCreateInfo {
            color_attachment_count: 1, p_color_attachment_formats: &target, ..Default::default()
        };
        let info = vk::GraphicsPipelineCreateInfo {
            p_next: &rendering as *const _ as *const c_void, stage_count: 2, p_stages: stages.as_ptr(),
            p_vertex_input_state: &vertex, p_input_assembly_state: &assembly, p_viewport_state: &viewport,
            p_rasterization_state: &raster, p_multisample_state: &multisample, p_color_blend_state: &blending,
            p_dynamic_state: &dynamic, layout: self.layout, ..Default::default()
        };
        let mut p = vk::Pipeline::null();
        let r = unsafe { vkCreateGraphicsPipelines(self.device, vk::PipelineCache::null(), 1, &info, NONE, &mut p) };
        if r != vk::Result::SUCCESS {
            self.line(&format!("pipeline: the one that {name} was refused, vkCreateGraphicsPipelines returned {}",
                               r.as_raw()), false);
            return None;
        }
        Some(p)
    }

    /// A pass over a whole image cleared to `clear`, resolved into
    /// `resolve` as it ends if there is one; `f` its body.
    fn pass(&self, c: vk::CommandBuffer, view: vk::ImageView, resolve: Option<vk::ImageView>, (w, h): (u32, u32),
            clear: [u8; 4], f: impl FnOnce()) {
        let attachment = vk::RenderingAttachmentInfo {
            image_view: view, image_layout: GENERAL,
            resolve_mode: if resolve.is_some() { vk::ResolveModeFlags::AVERAGE } else { vk::ResolveModeFlags::NONE },
            resolve_image_view: resolve.unwrap_or_default(), resolve_image_layout: GENERAL,
            load_op: vk::AttachmentLoadOp::CLEAR, store_op: vk::AttachmentStoreOp::STORE,
            clear_value: vk::ClearValue { color: vk::ClearColorValue { float32: clear.map(|b| b as f32 / 255.0) } },
            ..Default::default()
        };
        unsafe {
            vkCmdBeginRendering(c, &vk::RenderingInfo {
                render_area: area((0, 0, w, h)), layer_count: 1, color_attachment_count: 1,
                p_color_attachments: &attachment, ..Default::default()
            });
            vkCmdSetViewport(c, 0, 1, &vk::Viewport { x: 0.0, y: 0.0, width: w as f32, height: h as f32,
                                                      min_depth: 0.0, max_depth: 1.0 });
            vkCmdSetScissor(c, 0, 1, &area((0, 0, w, h)));
            let buffers = [self.vertices; 4];
            vkCmdBindVertexBuffers(c, 0, 4, buffers.as_ptr(), [POS_AT, COLOUR_AT, UV_AT, STEP_AT].as_ptr());
            vkCmdBindIndexBuffer(c, self.vertices, INDEX_AT, vk::IndexType::UINT16);
            f();
            vkCmdEndRendering(c);
        }
    }

    /// Quads `first` to `first + count` of what was loaded.
    fn draw(&self, c: vk::CommandBuffer, p: vk::Pipeline, set: vk::DescriptorSet, push: &Push, first: u32, count: u32) {
        unsafe {
            vkCmdBindPipeline(c, vk::PipelineBindPoint::GRAPHICS, p);
            vkCmdBindDescriptorSets(c, vk::PipelineBindPoint::GRAPHICS, self.layout, 0, 1, &set, 0, core::ptr::null());
            vkCmdPushConstants(c, self.layout, vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT, 0,
                               size_of::<Push>() as u32, push as *const Push as *const c_void);
            vkCmdDrawIndexed(c, 6 * count, 1, 6 * first, 0, 0);
        }
    }

    /// A B8G8R8A8 image copied out, as red, green, blue, alpha.
    fn pixels(&self, image: vk::Image, size: (u32, u32)) -> Vec<u8> {
        let mut px = self.out(image, size, 4).to_vec();
        for p in px.chunks_exact_mut(4) {
            p.swap(0, 2);
        }
        px
    }
}

unsafe fn module(device: vk::Device, bytes: &[u8]) -> vk::ShaderModule {
    let code: Vec<u32> = bytes.chunks(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
    let mut m = vk::ShaderModule::null();
    let info = vk::ShaderModuleCreateInfo { code_size: bytes.len(), p_code: code.as_ptr(), ..Default::default() };
    check(unsafe { vkCreateShaderModule(device, &info, NONE, &mut m) }, 20, "vkCreateShaderModule");
    m
}

/// The device, with what the checks of what is offered found: whether
/// A8_UNORM and the two-colour blend can be used.
unsafe fn open() -> (Gpu, bool, bool) {
    unsafe {
        let app = vk::ApplicationInfo {
            p_application_name: c"vkatlas".as_ptr(), api_version: vk::make_api_version(0, 1, 3, 0), ..Default::default()
        };
        let mut instance = vk::Instance::null();
        check(vkCreateInstance(&vk::InstanceCreateInfo { p_application_info: &app, ..Default::default() }, NONE,
                               &mut instance), 10, "vkCreateInstance");
        let mut n = 1u32;
        let mut physical = vk::PhysicalDevice::null();
        let r = vkEnumeratePhysicalDevices(instance, &mut n, &mut physical);
        // INCOMPLETE is a machine with more than one: the first will do.
        check(if r == vk::Result::INCOMPLETE { vk::Result::SUCCESS } else { r }, 11, "vkEnumeratePhysicalDevices");
        let mut props = vk::PhysicalDeviceProperties::default();
        vkGetPhysicalDeviceProperties(physical, &mut props);
        let name: Vec<u8> = props.device_name.iter().take_while(|c| **c != 0).map(|c| *c as u8).collect();
        say(&format!("  on {}\n", core::str::from_utf8(&name).unwrap_or("?")));

        // A8_UNORM is maintenance5's, and DXVK asks for that by name.
        let mut count = 0u32;
        check(vkEnumerateDeviceExtensionProperties(physical, core::ptr::null(), &mut count, core::ptr::null_mut()), 9,
              "vkEnumerateDeviceExtensionProperties");
        let mut extensions = vec![vk::ExtensionProperties::default(); count as usize];
        check(vkEnumerateDeviceExtensionProperties(physical, core::ptr::null(), &mut count, extensions.as_mut_ptr()), 9,
              "vkEnumerateDeviceExtensionProperties");
        let wanted = c"VK_KHR_maintenance5";
        let five = extensions.iter().take(count as usize).any(|e| {
            e.extension_name.iter().map(|c| *c as u8).take_while(|c| *c != 0).eq(wanted.to_bytes().iter().copied())
        });
        let mut offered = vk::PhysicalDeviceFeatures::default();
        vkGetPhysicalDeviceFeatures(physical, &mut offered);
        let dual = offered.dual_src_blend == vk::TRUE;

        let priority = [1.0f32];
        let qinfo = vk::DeviceQueueCreateInfo {
            queue_family_index: 0, queue_count: 1, p_queue_priorities: priority.as_ptr(), ..Default::default()
        };
        let v13 = vk::PhysicalDeviceVulkan13Features { dynamic_rendering: vk::TRUE, ..Default::default() };
        let features = vk::PhysicalDeviceFeatures { dual_src_blend: offered.dual_src_blend, ..Default::default() };
        let names = [wanted.as_ptr()];
        let dinfo = vk::DeviceCreateInfo {
            p_next: &v13 as *const _ as *const c_void, queue_create_info_count: 1, p_queue_create_infos: &qinfo,
            enabled_extension_count: five as u32, pp_enabled_extension_names: names.as_ptr(),
            p_enabled_features: &features, ..Default::default()
        };
        let mut device = vk::Device::null();
        let r = vkCreateDevice(physical, &dinfo, NONE, &mut device);
        if r == vk::Result::ERROR_INITIALIZATION_FAILED {
            say("  no device - no card here, or no desktop on it.\n");
            ExitProcess(3);
        }
        check(r, 12, "vkCreateDevice");
        let mut queue = vk::Queue::null();
        vkGetDeviceQueue(device, 0, 0, &mut queue);
        let mut pool = vk::CommandPool::null();
        check(vkCreateCommandPool(device, &vk::CommandPoolCreateInfo {
            flags: vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER, ..Default::default() }, NONE, &mut pool), 13,
              "vkCreateCommandPool");
        let mut cmd = vk::CommandBuffer::null();
        check(vkAllocateCommandBuffers(device, &vk::CommandBufferAllocateInfo {
            command_pool: pool, level: vk::CommandBufferLevel::PRIMARY, command_buffer_count: 1, ..Default::default() },
            &mut cmd), 14, "vkAllocateCommandBuffers");

        let binding = vk::DescriptorSetLayoutBinding {
            binding: 0, descriptor_type: vk::DescriptorType::COMBINED_IMAGE_SAMPLER, descriptor_count: 1,
            stage_flags: vk::ShaderStageFlags::FRAGMENT, ..Default::default()
        };
        let mut set_layout = vk::DescriptorSetLayout::null();
        check(vkCreateDescriptorSetLayout(device, &vk::DescriptorSetLayoutCreateInfo {
            binding_count: 1, p_bindings: &binding, ..Default::default() }, NONE, &mut set_layout), 15,
              "vkCreateDescriptorSetLayout");
        let size = vk::DescriptorPoolSize { ty: vk::DescriptorType::COMBINED_IMAGE_SAMPLER, descriptor_count: 8 };
        let mut sets = vk::DescriptorPool::null();
        check(vkCreateDescriptorPool(device, &vk::DescriptorPoolCreateInfo {
            max_sets: 8, pool_size_count: 1, p_pool_sizes: &size, ..Default::default() }, NONE, &mut sets), 16,
              "vkCreateDescriptorPool");
        let range = vk::PushConstantRange {
            stage_flags: vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT, offset: 0,
            size: size_of::<Push>() as u32,
        };
        let mut layout = vk::PipelineLayout::null();
        check(vkCreatePipelineLayout(device, &vk::PipelineLayoutCreateInfo {
            set_layout_count: 1, p_set_layouts: &set_layout, push_constant_range_count: 1,
            p_push_constant_ranges: &range, ..Default::default() }, NONE, &mut layout), 18, "vkCreatePipelineLayout");
        // The nearest texel and no other: a glyph's texels land on the
        // target's pixels one for one, as Skia's do for upright text.
        let mut sampler = vk::Sampler::null();
        check(vkCreateSampler(device, &vk::SamplerCreateInfo {
            mag_filter: vk::Filter::NEAREST, min_filter: vk::Filter::NEAREST,
            mipmap_mode: vk::SamplerMipmapMode::NEAREST,
            address_mode_u: vk::SamplerAddressMode::CLAMP_TO_EDGE,
            address_mode_v: vk::SamplerAddressMode::CLAMP_TO_EDGE,
            address_mode_w: vk::SamplerAddressMode::CLAMP_TO_EDGE,
            max_anisotropy: 1.0, min_lod: 0.0, max_lod: vk::LOD_CLAMP_NONE,
            ..Default::default() }, NONE, &mut sampler), 19, "vkCreateSampler");
        let mut memory = vk::PhysicalDeviceMemoryProperties::default();
        vkGetPhysicalDeviceMemoryProperties(physical, &mut memory);

        let mut gpu = Gpu {
            device, queue, cmd, memory, staging: vk::Buffer::null(), seen: core::ptr::null_mut(),
            vertices: vk::Buffer::null(), written: core::ptr::null_mut(), layout, set_layout, sets, sampler,
            quad: module(device, include_bytes!("../shaders/quad.vert.spv")), wrong: 0,
        };
        (gpu.staging, gpu.seen) = gpu.seen_buffer(STAGING, vk::BufferUsageFlags::TRANSFER_SRC
                                                  | vk::BufferUsageFlags::TRANSFER_DST);
        (gpu.vertices, gpu.written) = gpu.seen_buffer(VERTEX_BYTES, vk::BufferUsageFlags::VERTEX_BUFFER
                                                      | vk::BufferUsageFlags::INDEX_BUFFER);

        // ---- offered -------------------------------------------------------
        use vk::FormatFeatureFlags as F;
        let of = |f: vk::Format| {
            let mut p = vk::FormatProperties::default();
            vkGetPhysicalDeviceFormatProperties(physical, f, &mut p);
            p
        };
        let copied = F::TRANSFER_SRC | F::TRANSFER_DST;
        let o = of(R8).optimal_tiling_features;
        gpu.line(&format!("offered: R8_UNORM, optimal tiling: {:#x} - want sampled, copied both ways, a colour \
                           attachment that blends ({:#x})", o.as_raw(),
                          (F::SAMPLED_IMAGE | copied | F::COLOR_ATTACHMENT | F::COLOR_ATTACHMENT_BLEND).as_raw()),
                 o.contains(F::SAMPLED_IMAGE | copied | F::COLOR_ATTACHMENT | F::COLOR_ATTACHMENT_BLEND));
        let o = of(R565).optimal_tiling_features;
        gpu.line(&format!("offered: R5G6B5_UNORM_PACK16, optimal tiling: {:#x} - want sampled, copied both ways ({:#x})",
                          o.as_raw(), (F::SAMPLED_IMAGE | copied).as_raw()), o.contains(F::SAMPLED_IMAGE | copied));
        let o = of(A8).optimal_tiling_features;
        let a8 = five && o.contains(F::SAMPLED_IMAGE | copied);
        gpu.line(&format!("offered: A8_UNORM, optimal tiling: {:#x}, VK_KHR_maintenance5 {} - want sampled, copied \
                           both ways ({:#x}) and the extension named", o.as_raw(), if five { "named" } else { "not named" },
                          (F::SAMPLED_IMAGE | copied).as_raw()), a8);
        let o = of(BGRA).optimal_tiling_features;
        gpu.line(&format!("offered: B8G8R8A8_UNORM, optimal tiling: {:#x} - want a colour attachment that blends, \
                           copied out", o.as_raw()),
                 o.contains(F::COLOR_ATTACHMENT | F::COLOR_ATTACHMENT_BLEND | F::TRANSFER_SRC));
        for (f, name) in [(vk::Format::R32G32_SFLOAT, "R32G32_SFLOAT"), (vk::Format::R8G8B8A8_UNORM, "R8G8B8A8_UNORM"),
                          (vk::Format::R16G16_UINT, "R16G16_UINT"), (vk::Format::R16G16B16A16_SINT, "R16G16B16A16_SINT")] {
            let b = of(f).buffer_features;
            gpu.line(&format!("offered: {name} in a buffer: {:#x} - want a vertex buffer format ({:#x})", b.as_raw(),
                              F::VERTEX_BUFFER.as_raw()), b.contains(F::VERTEX_BUFFER));
        }
        gpu.line(&format!("offered: dualSrcBlend {} - want 1", dual as u32), dual);
        (gpu, a8, dual)
    }
}

/// A view as it is.
const PLAIN: vk::ComponentMapping = vk::ComponentMapping {
    r: vk::ComponentSwizzle::IDENTITY, g: vk::ComponentSwizzle::IDENTITY, b: vk::ComponentSwizzle::IDENTITY,
    a: vk::ComponentSwizzle::IDENTITY,
};
/// Red seen as alpha and nothing as the rest: A8 made of R8.
const AS_ALPHA: vk::ComponentMapping = vk::ComponentMapping {
    r: vk::ComponentSwizzle::ZERO, g: vk::ComponentSwizzle::ZERO, b: vk::ComponentSwizzle::ZERO,
    a: vk::ComponentSwizzle::R,
};

/// The four samples of a pixel, Vulkan's standard places.
const SAMPLES: [(f32, f32); 4] = [(0.375, 0.125), (0.875, 0.375), (0.125, 0.625), (0.625, 0.875)];

#[unsafe(no_mangle)]
pub extern "win64" fn start() -> ! {
    say("vkatlas: a glyph atlas filled, copied, sampled and blended as Chrome's text is - every texel compared\n");
    let (mut gpu, a8_offered, dual) = unsafe { open() };
    let one = vk::SampleCountFlags::TYPE_1;
    let sampled = vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_SRC | vk::ImageUsageFlags::TRANSFER_DST;
    let drawn = sampled | vk::ImageUsageFlags::COLOR_ATTACHMENT;

    // ---- the atlases -----------------------------------------------------------
    // Chrome's own, as the layer wrote them down, then: a rectangle that
    // crosses the first 64 bytes of a row, single texels in the corners,
    // one against the right and one against the lower edge, one wider
    // than a tile is, a single row, a single column, and a strip nearly
    // the atlas wide. (rectangle, row length, rows; zero the rectangle's.)
    let mut atlas = gpu.atlas("R8 2048x2048", R8, (2048, 2048), 1, sampled);
    gpu.fill_and_check(&mut atlas, &[(0, 0, 512, 28), (276, 11, 188, 15), (0, 14, 512, 63)], &[
        ((301, 77, 13, 17), 29, 0), ((1, 129, 1, 1), 0, 0), ((61, 7, 5, 3), 64, 5), ((2047, 2047, 1, 1), 7, 2),
        ((2040, 2001, 8, 47), 9, 0), ((1000, 1000, 255, 129), 300, 131), ((65, 513, 127, 1), 0, 0),
        ((511, 640, 1, 97), 3, 0), ((4, 2000, 2043, 3), 2048, 0), ((0, 2045, 3, 3), 3, 3),
        ((1501, 3, 37, 11), 37, 0), ((777, 1777, 333, 7), 1000, 7),
    ]);
    // Image to image, as ANGLE moves a texture's first contents in: a
    // whole small image, and parts of one.
    let mut small = gpu.atlas("R8 300x70", R8, (300, 70), 1, sampled);
    gpu.put(&mut small, (0, 0, 300, 70), 0, 0, 0, 70);
    gpu.same(&small, "filled whole from a buffer, read back whole");
    gpu.copy(&small, &mut atlas, (3, 5), (1501, 333), (37, 11));
    gpu.copy(&small, &mut atlas, (0, 0), (700, 1500), (300, 70));
    gpu.copy(&small, &mut atlas, (299, 69), (0, 2047), (1, 1));
    gpu.copy(&small, &mut atlas, (64, 8), (129, 257), (65, 9));
    gpu.same(&atlas, "4 rectangles copied in from the 300x70 image");
    let mut twin = gpu.atlas("R8 300x70, the copy", R8, (300, 70), 1, drawn);
    gpu.copy(&small, &mut twin, (0, 0), (0, 0), (300, 70));
    gpu.same(&twin, "the whole 300x70 image copied into one that can be drawn into");
    gpu.out_part(&atlas, (250, 60, 333, 41), 7, 400, 50);

    let mut lcd = gpu.atlas("R5G6B5 2048x1024", R565, (2048, 1024), 2, sampled);
    gpu.fill_and_check(&mut lcd, &[(0, 0, 256, 32), (0, 12, 256, 69), (0, 64, 224, 45)], &[
        ((301, 77, 13, 17), 29, 0), ((2047, 1023, 1, 1), 5, 3), ((1000, 500, 255, 129), 300, 131),
        ((31, 3, 3, 5), 32, 0), ((4, 1000, 2043, 3), 2048, 0),
    ]);
    gpu.out_part(&lcd, (250, 60, 333, 41), 6, 400, 50);

    // ---- the quads --------------------------------------------------------------
    // 0 to 3 show what the vertex fetch made of the shorts; 4 to 9 are the
    // text - glyphs from where the atlas was filled above, two pairs
    // overlapping, the shorts at their extremes (-32768 and 32767; atlas
    // coordinates above 32767, which a signed read would make negative);
    // 10 and 11 draw the mask, 12 samples it, 13 is the mask of four
    // samples with two edges through the middle of pixels.
    let white = [255, 255, 255, 255];
    let shown = |x: f32| Quad { dst: (x, 4.0), size: (2.0, 2.0), src: (0xfedc, 0x0123), colour: [1, 2, 3, 4],
                                step: [-3, 32767, -32768, 258], raw: true };
    let quads = [
        shown(8.0), shown(12.0), shown(16.0), shown(20.0),
        quad((5.0, 3.0), (60.0, 15.0), (286, 11), white, [0, 0, 0, 0]),
        quad((70.0, 9.0), (13.0, 17.0), (301, 77), [200, 100, 50, 220], [-3, 5, -7, 2]),
        quad((75.0, 15.0), (37.0, 11.0), (1501, 333), [10, 160, 90, 160], [-32768, 32767, -1500, 100]),
        quad((90.0, 40.0), (8.0, 47.0), (2040, 2001), [0, 0, 0, 255], [300, -200, 9, -1]),
        quad((200.0, 100.0), (1.0, 1.0), (2047, 2047), white, [1, -1, -32768, -32768]),
        quad((0.0, 60.0), (255.0, 60.0), (1000, 1000), [128, 128, 128, 128], [32767, -32768, 1000, 400]),
        quad((3.0, 5.0), (40.0, 30.0), (0, 0), [77, 0, 0, 255], [0, 0, 0, 0]),
        quad((20.0, 20.0), (25.0, 25.0), (0, 0), [100, 0, 0, 128], [7, -7, 0, 0]),
        quad((10.0, 10.0), (51.0, 51.0), (0, 0), white, [-9, 9, -5, -6]),
        quad((10.5, 8.0), (29.5, 22.5), (0, 0), white, [0, 0, 0, 0]),
    ];
    gpu.load(&quads);
    let text = &quads[4..10];
    let to_clip = |w: u32, h: u32| [2.0 / w as f32, 2.0 / h as f32];
    let push = |size: (u32, u32), atlas: (u32, u32), select: [f32; 4], what: u32| Push {
        to_clip: to_clip(size.0, size.1), atlas_inv: [1.0 / atlas.0 as f32, 1.0 / atlas.1 as f32], select, what,
    };

    let device = gpu.device;
    let (text_frag, lcd_frag, seen_frag, solid_frag) = unsafe {
        (module(device, include_bytes!("../shaders/text.frag.spv")),
         module(device, include_bytes!("../shaders/lcd.frag.spv")),
         module(device, include_bytes!("../shaders/seen.frag.spv")),
         module(device, include_bytes!("../shaders/solid.frag.spv")))
    };
    let target = gpu.image(BGRA, (TW, TH), drawn, one);
    let target_view = gpu.view(target, BGRA, PLAIN);
    let atlas_view = gpu.view(atlas.image, R8, PLAIN);
    let atlas_set = gpu.set(atlas_view);

    // ---- fetch -------------------------------------------------------------------
    if let Some(p) = gpu.pipeline("shows the quad's shorts (seen.frag)", seen_frag, BGRA, one, Blend::Off) {
        gpu.run(|c| gpu.pass(c, target_view, None, (TW, TH), CLEAR, || {
            for what in 0..4 {
                gpu.draw(c, p, atlas_set, &push((TW, TH), (1, 1), RED_ONLY, what), what, 1);
            }
        }));
        let got = gpu.pixels(target, (TW, TH));
        let wanted: [(&str, [u8; 4]); 4] = [
            ("the atlas coordinates 0xfedc and 0x0123 as R16G16_UINT", [0xdc, 0xfe, 0x23, 0x01]),
            ("the shorts -3 and 32767 of R16G16B16A16_SINT, 32768 added", [0xfd, 0x7f, 0xff, 0xff]),
            ("the shorts -32768 and 258 of R16G16B16A16_SINT, 32768 added", [0x00, 0x00, 0x02, 0x81]),
            ("the colour 1 2 3 4 as R8G8B8A8_UNORM", [1, 2, 3, 4]),
        ];
        for (k, (name, want)) in wanted.iter().enumerate() {
            // The quad's four pixels, and the one to its left as cleared.
            let at = |x: u32, y: u32| &got[((y * TW + x) * 4) as usize..((y * TW + x) * 4 + 4) as usize];
            let (x, y) = (8 + 4 * k as u32, 4);
            let right = [(x, y), (x + 1, y), (x, y + 1), (x + 1, y + 1)].iter().all(|p| *at(p.0, p.1) == *want)
                && *at(x - 1, y) == CLEAR;
            gpu.line(&format!("fetch: {name}, low byte then high: at ({x}, {y}) want {want:?} got {:?}, beside it \
                               want {CLEAR:?} got {:?}", at(x, y), at(x - 1, y)), right);
        }
    }

    // ---- text --------------------------------------------------------------------
    let mut want = Canvas::new(TW, TH, CLEAR);
    for q in text {
        want.text(q, |x, y| atlas.texel(x, y)[0] as f32 / 255.0);
    }
    let (want, near) = want.wanted(4);
    let over = gpu.pipeline("blends text over the target (text.frag)", text_frag, BGRA, one, Blend::Over);
    let written = |gpu: &mut Gpu, what: &str, set: vk::DescriptorSet, select: [f32; 4]| {
        let Some(p) = over else { return };
        gpu.run(|c| gpu.pass(c, target_view, None, (TW, TH), CLEAR, || {
            gpu.draw(c, p, set, &push((TW, TH), (2048, 2048), select, 0), 4, 6);
        }));
        let got = gpu.pixels(target, (TW, TH));
        gpu.compare(&format!("text: six quads from {what}, blended ONE and ONE_MINUS_SRC_ALPHA: pixels (red, green, \
                              blue, alpha)"), &got, &want, TW, 4, Some(near));
    };
    written(&mut gpu, "the R8 atlas through a plain view, red taken", atlas_set, RED_ONLY);
    let as_alpha = gpu.set(gpu.view(atlas.image, R8, AS_ALPHA));
    written(&mut gpu, "the R8 atlas through a view of (ZERO, ZERO, ZERO, R), all four components added", as_alpha,
            ALL_FOUR);
    if a8_offered {
        // The same texels in an image of DXVK's format for Direct3D's A8.
        let mut alpha = gpu.atlas("A8 2048x2048", A8, (2048, 2048), 1, sampled);
        unsafe { core::ptr::copy_nonoverlapping(atlas.model.as_ptr(), gpu.seen, atlas.model.len()) };
        alpha.model.copy_from_slice(&atlas.model);
        gpu.run(|c| unsafe {
            vkCmdCopyBufferToImage(c, gpu.staging, alpha.image, GENERAL, 1, &region((0, 0, 2048, 2048), 0, 0, 0));
        });
        gpu.same(&alpha, "filled whole with the R8 atlas's texels, read back whole");
        let set = gpu.set(gpu.view(alpha.image, A8, PLAIN));
        written(&mut gpu, "an A8_UNORM atlas, all four components added", set, ALL_FOUR);
    }
    if dual {
        let mut want = Canvas::new(TW, TH, CLEAR);
        for q in text {
            want.lcd(&for_lcd(q), |x, y| {
                let t = lcd.texel(x, y);
                let v = t[0] as u32 | (t[1] as u32) << 8;
                [(v >> 11) as f32 / 31.0, (v >> 5 & 63) as f32 / 63.0, (v & 31) as f32 / 31.0]
            });
        }
        let (want, near) = want.wanted(4);
        let halved: Vec<Quad> = quads.iter().map(for_lcd).collect();
        gpu.load(&halved);
        let set = gpu.set(gpu.view(lcd.image, R565, PLAIN));
        if let Some(p) = gpu.pipeline("blends LCD text with two colours (lcd.frag)", lcd_frag, BGRA, one, Blend::Lcd) {
            gpu.run(|c| gpu.pass(c, target_view, None, (TW, TH), CLEAR, || {
                gpu.draw(c, p, set, &push((TW, TH), (2048, 1024), RED_ONLY, 0), 4, 6);
            }));
            let got = gpu.pixels(target, (TW, TH));
            gpu.compare("text: six quads from the R5G6B5 atlas, two colours blended ONE and ONE_MINUS_SRC1_COLOR: \
                         pixels (red, green, blue, alpha)", &got, &want, TW, 4, Some(near));
        }
        gpu.load(&quads);
    }

    // ---- masks -------------------------------------------------------------------
    // Drawn into R8: 77 without blending, then 100 at alpha 128 over part
    // of that and part of the clear.
    let mask = gpu.image(R8, (MASK, MASK), drawn, one);
    let mask_view = gpu.view(mask, R8, PLAIN);
    let solid = gpu.pipeline("draws a mask into R8 (solid.frag)", solid_frag, R8, one, Blend::Off);
    let solid_over = gpu.pipeline("blends into R8 (solid.frag)", solid_frag, R8, one, Blend::Over);
    let mut mask_now = vec![0u8; (MASK * MASK) as usize];
    if let (Some(solid), Some(solid_over)) = (solid, solid_over) {
        gpu.run(|c| gpu.pass(c, mask_view, None, (MASK, MASK), [0; 4], || {
            gpu.draw(c, solid, atlas_set, &push((MASK, MASK), (1, 1), RED_ONLY, 0), 10, 1);
            gpu.draw(c, solid_over, atlas_set, &push((MASK, MASK), (1, 1), RED_ONLY, 0), 11, 1);
        }));
        let mut want = Canvas::new(MASK, MASK, [0; 4]);
        for (q, blended) in [(&quads[10], false), (&quads[11], true)] {
            let col = q.colour.map(|c| c as f32 / 255.0);
            for j in 0..q.size.1 as u32 {
                for i in 0..q.size.0 as u32 {
                    want.blend(q.dst.0 as u32 + i, q.dst.1 as u32 + j, col, [if blended { col[3] } else { 1.0 }; 4]);
                }
            }
        }
        let (want, near) = want.wanted(1);
        mask_now.copy_from_slice(gpu.out(mask, (MASK, MASK), 1));
        gpu.compare("mask: a 51x51 R8 image drawn into - 77 over 40x30, then 100 at alpha 128 blended over 25x25 - \
                     read back", &mask_now, &want, MASK, 1, Some(near));
    }
    // Sampled as the atlas is, whatever it holds now.
    if let Some(p) = over {
        let set = gpu.set(mask_view);
        gpu.run(|c| gpu.pass(c, target_view, None, (TW, TH), CLEAR, || {
            gpu.draw(c, p, set, &push((TW, TH), (MASK, MASK), RED_ONLY, 0), 12, 1);
        }));
        let mut want = Canvas::new(TW, TH, CLEAR);
        want.text(&quads[12], |x, y| mask_now[(y * MASK + x) as usize] as f32 / 255.0);
        let (want, near) = want.wanted(4);
        let got = gpu.pixels(target, (TW, TH));
        gpu.compare("mask: the 51x51 R8 image sampled as an atlas, blended over the target: pixels", &got, &want, TW, 4,
                    Some(near));
    }
    // Four samples, resolved as the pass ends: a pixel's value is how many
    // of its samples the quad covers.
    let four = vk::SampleCountFlags::TYPE_4;
    let many = gpu.image(R8, (MASK, MASK), drawn, four);
    let many_view = gpu.view(many, R8, PLAIN);
    let resolved = gpu.image(R8, (MASK, MASK), drawn, one);
    let resolved_view = gpu.view(resolved, R8, PLAIN);
    if let Some(p) = gpu.pipeline("draws a mask into R8 of four samples (solid.frag)", solid_frag, R8, four, Blend::Off) {
        gpu.run(|c| gpu.pass(c, many_view, Some(resolved_view), (MASK, MASK), [0; 4], || {
            gpu.draw(c, p, atlas_set, &push((MASK, MASK), (1, 1), RED_ONLY, 0), 13, 1);
        }));
        let q = &quads[13];
        let inside = |x: f32, y: f32| x >= q.dst.0 && x < q.dst.0 + q.size.0 && y >= q.dst.1 && y < q.dst.1 + q.size.1;
        let covered = |i: u32| {
            let (x, y) = ((i % MASK) as f32, (i / MASK) as f32);
            SAMPLES.iter().filter(|s| inside(x + s.0, y + s.1)).count()
        };
        let want: Vec<u8> = (0..MASK * MASK).map(|i| byte(covered(i) as f32 / 4.0)).collect();
        // A mean of four that is no whole number may be stored either side.
        let near: Vec<u8> = (0..MASK * MASK).map(|i| (covered(i) % 4 != 0) as u8).collect();
        let got = gpu.out(resolved, (MASK, MASK), 1);
        gpu.compare("mask: a 51x51 R8 image of four samples, 255 from (10.5, 8) to (40, 30.5), resolved as the pass \
                     ends", got, &want, MASK, 1, Some(&near));
    }

    unsafe { vkDestroyDevice(gpu.device, NONE) };
    if gpu.wrong == 0 {
        say("  every glyph where and as it was worked out\n");
        unsafe { ExitProcess(0) }
    }
    say(&format!("  WRONG: {} of the lines above\n", gpu.wrong));
    unsafe { ExitProcess(5) }
}
