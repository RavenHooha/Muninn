//! Render targets in the card's own memory, every texel compared: the
//! test for framebuffer compression (design/COMPRESSION.md).
//!
//! Muninn's driver gives such a target a compressible page kind when the
//! card's firmware allows it. Nothing here asks for that or needs it: the
//! cases say what Vulkan promises of any image, chosen so that a tile
//! read or written without its compression state, or with a stale one,
//! comes back other than it should. Run it once as the system is and once
//! after `gpu compress off`, and both must be right.
//!
//! For six colour formats, two 600x500 images A and B in one allocation
//! with a 64 KiB buffer before, between and after them, all in memory
//! the program cannot see. The program keeps its own copy of what each
//! should hold, and after every step the image is copied out and every
//! texel compared with it:
//!
//! - clear: vkCmdClearColorImage over all of A;
//! - part: vkCmdClearAttachments over a rectangle on no tile's edge;
//! - draw: noise over another, which cannot be compressed;
//! - blend: one added to every texel of a third, across the edges of the
//!   other two - tiles read, changed and written;
//! - fetch: A read by a shader into B, B compared;
//! - put: a rectangle copied from a buffer into A, then a draw across it;
//! - copy: a rectangle of A copied into B;
//! - guards: the three buffers hold what was put in them at the start.
//!
//! The images then go, and their memory is used again as it is: one
//! buffer over all of it, written and read back (again: buffer), then,
//! after the memory is freed and taken again, an image that is never a
//! render target (again: image).
//!
//! For the depth formats offered: clear, a clear of part, a sloping plane
//! tested LESS, a depth written by the shader, a copy in where the driver
//! copies depth in, a copy to a second image; each compared by reading
//! the depth in a shader and, without stencil, by copying it out; the
//! stencil by drawing where it equals each value.
//!
//! Then two levels and two layers of one image, each drawn by itself.
//! After them, how long 100 blended passes over 2560x1440 RGBA16F take, of a
//! flat colour and of noise: numbers to compare between compression on
//! and off, not judged. Uncompressed the two should take the same time;
//! NVIDIA's own Windows driver on the RTX 3060 Laptop takes 11.1 ms for
//! the flat one and 20.3 ms for the noise (2026-12-28).
//!
//! Last, 3D images, a cube and a larger 2D one, stored to by compute
//! shaders as well: shapes.rs, which says what its lines mean.
//!
//! Exit codes: 0 all right; 3 no device; 5 something came back wrong; 10
//! and up name the call that failed.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;
use alloc::{format, vec};
use ash::vk;
use core::ffi::c_void;

mod shapes;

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
    fn QueryPerformanceCounter(out: *mut i64) -> i32;
    fn QueryPerformanceFrequency(out: *mut i64) -> i32;
}

type Cb = *const c_void;

#[link(name = "vulkan-1", kind = "raw-dylib")]
unsafe extern "system" {
    fn vkCreateInstance(info: *const vk::InstanceCreateInfo<'_>, cb: Cb, out: *mut vk::Instance) -> vk::Result;
    fn vkEnumeratePhysicalDevices(i: vk::Instance, n: *mut u32, out: *mut vk::PhysicalDevice) -> vk::Result;
    fn vkGetPhysicalDeviceProperties(p: vk::PhysicalDevice, out: *mut vk::PhysicalDeviceProperties);
    fn vkGetPhysicalDeviceFormatProperties(p: vk::PhysicalDevice, f: vk::Format, out: *mut vk::FormatProperties);
    fn vkGetPhysicalDeviceMemoryProperties(p: vk::PhysicalDevice, out: *mut vk::PhysicalDeviceMemoryProperties);
    fn vkCreateDevice(p: vk::PhysicalDevice, info: *const vk::DeviceCreateInfo<'_>, cb: Cb,
                      out: *mut vk::Device) -> vk::Result;
    fn vkDestroyDevice(d: vk::Device, cb: Cb);
    fn vkGetDeviceQueue(d: vk::Device, family: u32, index: u32, out: *mut vk::Queue);
    fn vkCreateImage(d: vk::Device, info: *const vk::ImageCreateInfo<'_>, cb: Cb, out: *mut vk::Image) -> vk::Result;
    fn vkDestroyImage(d: vk::Device, i: vk::Image, cb: Cb);
    fn vkGetImageMemoryRequirements(d: vk::Device, i: vk::Image, out: *mut vk::MemoryRequirements);
    fn vkBindImageMemory(d: vk::Device, i: vk::Image, m: vk::DeviceMemory, offset: u64) -> vk::Result;
    fn vkCreateImageView(d: vk::Device, info: *const vk::ImageViewCreateInfo<'_>, cb: Cb,
                         out: *mut vk::ImageView) -> vk::Result;
    fn vkDestroyImageView(d: vk::Device, v: vk::ImageView, cb: Cb);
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
    fn vkCreateComputePipelines(d: vk::Device, cache: vk::PipelineCache, n: u32,
                                infos: *const vk::ComputePipelineCreateInfo<'_>, cb: Cb,
                                out: *mut vk::Pipeline) -> vk::Result;
    fn vkDestroyPipeline(d: vk::Device, p: vk::Pipeline, cb: Cb);
    fn vkCreateBuffer(d: vk::Device, info: *const vk::BufferCreateInfo<'_>, cb: Cb, out: *mut vk::Buffer) -> vk::Result;
    fn vkDestroyBuffer(d: vk::Device, b: vk::Buffer, cb: Cb);
    fn vkGetBufferMemoryRequirements(d: vk::Device, b: vk::Buffer, out: *mut vk::MemoryRequirements);
    fn vkBindBufferMemory(d: vk::Device, b: vk::Buffer, m: vk::DeviceMemory, offset: u64) -> vk::Result;
    fn vkAllocateMemory(d: vk::Device, info: *const vk::MemoryAllocateInfo<'_>, cb: Cb,
                        out: *mut vk::DeviceMemory) -> vk::Result;
    fn vkFreeMemory(d: vk::Device, m: vk::DeviceMemory, cb: Cb);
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
    fn vkCmdSetStencilReference(c: vk::CommandBuffer, faces: vk::StencilFaceFlags, reference: u32);
    fn vkCmdDispatch(c: vk::CommandBuffer, x: u32, y: u32, z: u32);
    fn vkCmdDraw(c: vk::CommandBuffer, vertices: u32, instances: u32, first: u32, first_instance: u32);
    fn vkCmdClearColorImage(c: vk::CommandBuffer, i: vk::Image, l: vk::ImageLayout, v: *const vk::ClearColorValue,
                            n: u32, r: *const vk::ImageSubresourceRange);
    fn vkCmdClearDepthStencilImage(c: vk::CommandBuffer, i: vk::Image, l: vk::ImageLayout,
                                   v: *const vk::ClearDepthStencilValue, n: u32, r: *const vk::ImageSubresourceRange);
    fn vkCmdClearAttachments(c: vk::CommandBuffer, n: u32, a: *const vk::ClearAttachment, rn: u32,
                             r: *const vk::ClearRect);
    fn vkCmdCopyBuffer(c: vk::CommandBuffer, s: vk::Buffer, d: vk::Buffer, n: u32, r: *const vk::BufferCopy);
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

const NONE: Cb = core::ptr::null();
/// The size of every image but the last ones: on no tile's edge, and
/// more than a 256 KiB compression page of any format here.
const W: u32 = 600;
const H: u32 = 500;
/// The buffers beside the images.
const GUARD: u64 = 0x1_0000;
/// The buffer the processor writes and reads: as large as the largest
/// image compared, shapes.rs's 128x32x1024 texels of eight bytes.
const STAGING: u64 = 32 << 20;
const GENERAL: vk::ImageLayout = vk::ImageLayout::GENERAL;

type Rect = (u32, u32, u32, u32); // x, y, width, height
const ALL: Rect = (0, 0, W, H);

fn area((x, y, w, h): Rect) -> vk::Rect2D {
    vk::Rect2D { offset: vk::Offset2D { x: x as i32, y: y as i32 }, extent: vk::Extent2D { width: w, height: h } }
}

/// Every texel of a rectangle: its index in a W-wide picture, x and y.
fn texels((x, y, w, h): Rect) -> impl Iterator<Item = (usize, u32, u32)> {
    (y..y + h).flat_map(move |y| (x..x + w).map(move |x| ((y * W + x) as usize, x, y)))
}

// ---- what the shaders draw, worked out here --------------------------------

/// paint.frag's noise.
fn noise(x: u32, y: u32) -> [u32; 4] {
    let k = (x * y) >> 3;
    [(x * 3 + y * 11 + k) & 31, (x * 5 + y * 13 + k) & 31, (x * 7 + y * 17 + k) & 31, (x * 9 + y * 19 + k) & 31]
}

/// deep.frag's depth.
fn deep(x: u32, y: u32) -> f32 {
    ((x * 7 + y * 13 + ((x * y) >> 3)) & 1023) as f32 / 1024.0
}

/// A small whole number as a float of `m` mantissa and five exponent
/// bits, without its sign: exact for m of 5 and up below 64.
fn small_float(n: u32, m: u32) -> u32 {
    if n == 0 {
        return 0;
    }
    let e = 31 - n.leading_zeros();
    ((e + 15) << m) | (((n - (1 << e)) << m) >> e)
}

/// A colour format: how a texel of small whole numbers is stored.
struct Colour {
    name: &'static str,
    format: vk::Format,
    bytes: usize,
    /// What the shader's whole numbers are multiplied by.
    scale: f32,
    store: fn([u32; 4]) -> [u32; 2],
}

const COLOURS: [Colour; 6] = [
    Colour { name: "R8G8B8A8_UNORM", format: vk::Format::R8G8B8A8_UNORM, bytes: 4, scale: 1.0 / 255.0,
             store: |n| [n[0] | n[1] << 8 | n[2] << 16 | n[3] << 24, 0] },
    Colour { name: "R8_UNORM", format: vk::Format::R8_UNORM, bytes: 1, scale: 1.0 / 255.0, store: |n| [n[0], 0] },
    Colour { name: "B10G11R11_UFLOAT", format: vk::Format::B10G11R11_UFLOAT_PACK32, bytes: 4, scale: 1.0,
             store: |n| [small_float(n[0], 6) | small_float(n[1], 6) << 11 | small_float(n[2], 5) << 22, 0] },
    Colour { name: "R16G16_SFLOAT", format: vk::Format::R16G16_SFLOAT, bytes: 4, scale: 1.0,
             store: |n| [small_float(n[0], 10) | small_float(n[1], 10) << 16, 0] },
    Colour { name: "R16G16B16A16_SFLOAT", format: vk::Format::R16G16B16A16_SFLOAT, bytes: 8, scale: 1.0,
             store: |n| [small_float(n[0], 10) | small_float(n[1], 10) << 16,
                         small_float(n[2], 10) | small_float(n[3], 10) << 16] },
    Colour { name: "R32_SFLOAT", format: vk::Format::R32_SFLOAT, bytes: 4, scale: 1.0,
             store: |n| [(n[0] as f32).to_bits(), 0] },
];

/// A depth format: its texel copied out, or 0 where the depth cannot be
/// copied alone everywhere this runs.
struct Depth {
    name: &'static str,
    format: vk::Format,
    stencil: bool,
    bytes: usize,
    /// How far a depth may be from what was asked: half the format's
    /// step, and what the slope's interpolation may round.
    near: f32,
}

const DEPTHS: [Depth; 4] = [
    Depth { name: "D32_SFLOAT", format: vk::Format::D32_SFLOAT, stencil: false, bytes: 4, near: 1.0e-6 },
    Depth { name: "D16_UNORM", format: vk::Format::D16_UNORM, stencil: false, bytes: 2, near: 9.0e-6 },
    Depth { name: "D24_UNORM_S8_UINT", format: vk::Format::D24_UNORM_S8_UINT, stencil: true, bytes: 0, near: 1.0e-6 },
    Depth { name: "D32_SFLOAT_S8_UINT", format: vk::Format::D32_SFLOAT_S8_UINT, stencil: true, bytes: 0, near: 1.0e-6 },
];

// ---- the device ------------------------------------------------------------

/// The push constants of full.vert and paint.frag.
#[repr(C)]
#[derive(Clone, Copy)]
struct Push {
    value: [f32; 4],
    z: [f32; 2],
    mode: u32,
    scale: f32,
}

const FLAT: u32 = 0;
const NOISE: u32 = 1;

struct Gpu {
    physical: vk::PhysicalDevice,
    device: vk::Device,
    queue: vk::Queue,
    cmd: vk::CommandBuffer,
    layout: vk::PipelineLayout,
    set: vk::DescriptorSet,
    sampler: vk::Sampler,
    staging: vk::Buffer,
    seen: *mut u8,
    memory: vk::PhysicalDeviceMemoryProperties,
    vert: vk::ShaderModule,
    paint: vk::ShaderModule,
    fetch: vk::ShaderModule,
    deep: vk::ShaderModule,
    none: vk::ShaderModule,
    wrong: u32,
    /// The cases of the format at hand that were right.
    right: String,
}

/// An image, its view and its format's aspects.
#[derive(Clone, Copy)]
struct Target {
    image: vk::Image,
    view: vk::ImageView,
    aspect: vk::ImageAspectFlags,
}

fn layers(aspect: vk::ImageAspectFlags, level: u32, layer: u32) -> vk::ImageSubresourceLayers {
    vk::ImageSubresourceLayers { aspect_mask: aspect, mip_level: level, base_array_layer: layer, layer_count: 1 }
}

fn region(aspect: vk::ImageAspectFlags, (x, y, w, h): Rect, at: u64) -> vk::BufferImageCopy {
    vk::BufferImageCopy {
        buffer_offset: at, buffer_row_length: 0, buffer_image_height: 0, image_subresource: layers(aspect, 0, 0),
        image_offset: vk::Offset3D { x: x as i32, y: y as i32, z: 0 },
        image_extent: vk::Extent3D { width: w, height: h, depth: 1 },
    }
}

impl Gpu {
    /// Memory of the card's own that the processor cannot see, from the
    /// types `bits` allows; any of the card's own if every type can be
    /// seen, and any at all on a card with none.
    fn own_type(&self, bits: u32) -> u32 {
        let flags = |i: u32| self.memory.memory_types[i as usize].property_flags;
        let all = || (0..self.memory.memory_type_count).filter(|i| bits >> i & 1 != 0);
        let (own, seen) = (vk::MemoryPropertyFlags::DEVICE_LOCAL, vk::MemoryPropertyFlags::HOST_VISIBLE);
        all().find(|&i| flags(i).contains(own) && !flags(i).contains(seen))
            .or_else(|| all().find(|&i| flags(i).contains(own))).or_else(|| all().next()).unwrap_or(0)
    }

    fn allocate(&self, size: u64, kind: u32) -> vk::DeviceMemory {
        let mut m = vk::DeviceMemory::null();
        let info = vk::MemoryAllocateInfo { allocation_size: size, memory_type_index: kind, ..Default::default() };
        check(unsafe { vkAllocateMemory(self.device, &info, NONE, &mut m) }, 40, "vkAllocateMemory");
        m
    }

    fn buffer(&self, size: u64) -> (vk::Buffer, vk::MemoryRequirements) {
        let mut b = vk::Buffer::null();
        let mut req = vk::MemoryRequirements::default();
        let info = vk::BufferCreateInfo {
            size, usage: vk::BufferUsageFlags::TRANSFER_SRC | vk::BufferUsageFlags::TRANSFER_DST
                | vk::BufferUsageFlags::STORAGE_BUFFER, ..Default::default()
        };
        unsafe {
            check(vkCreateBuffer(self.device, &info, NONE, &mut b), 41, "vkCreateBuffer");
            vkGetBufferMemoryRequirements(self.device, b, &mut req);
        }
        (b, req)
    }

    fn image(&self, format: vk::Format, (width, height): (u32, u32), usage: vk::ImageUsageFlags, levels: u32,
             array_layers: u32) -> (vk::Image, vk::MemoryRequirements) {
        let mut i = vk::Image::null();
        let mut req = vk::MemoryRequirements::default();
        let info = vk::ImageCreateInfo {
            image_type: vk::ImageType::TYPE_2D, format, extent: vk::Extent3D { width, height, depth: 1 },
            mip_levels: levels, array_layers, samples: vk::SampleCountFlags::TYPE_1, tiling: vk::ImageTiling::OPTIMAL,
            usage: usage | vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_SRC
                | vk::ImageUsageFlags::TRANSFER_DST,
            ..Default::default()
        };
        unsafe {
            check(vkCreateImage(self.device, &info, NONE, &mut i), 42, "vkCreateImage");
            vkGetImageMemoryRequirements(self.device, i, &mut req);
        }
        (i, req)
    }

    fn view(&self, image: vk::Image, format: vk::Format, aspect: vk::ImageAspectFlags, level: u32,
            layer: u32) -> vk::ImageView {
        let mut v = vk::ImageView::null();
        let info = vk::ImageViewCreateInfo {
            image, view_type: vk::ImageViewType::TYPE_2D, format,
            subresource_range: vk::ImageSubresourceRange { aspect_mask: aspect, base_mip_level: level, level_count: 1,
                                                           base_array_layer: layer, layer_count: 1 },
            ..Default::default()
        };
        check(unsafe { vkCreateImageView(self.device, &info, NONE, &mut v) }, 43, "vkCreateImageView");
        v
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

    /// Images new to their memory, made GENERAL: what every use here has.
    fn begin(&self, images: &[(vk::Image, vk::ImageAspectFlags)]) {
        self.run(|c| for &(image, aspect) in images {
            let b = vk::ImageMemoryBarrier {
                dst_access_mask: vk::AccessFlags::MEMORY_READ | vk::AccessFlags::MEMORY_WRITE,
                old_layout: vk::ImageLayout::UNDEFINED, new_layout: GENERAL,
                src_queue_family_index: vk::QUEUE_FAMILY_IGNORED, dst_queue_family_index: vk::QUEUE_FAMILY_IGNORED,
                image, subresource_range: vk::ImageSubresourceRange {
                    aspect_mask: aspect, base_mip_level: 0, level_count: vk::REMAINING_MIP_LEVELS, base_array_layer: 0,
                    layer_count: vk::REMAINING_ARRAY_LAYERS },
                ..Default::default()
            };
            let stages = vk::PipelineStageFlags::ALL_COMMANDS;
            unsafe {
                vkCmdPipelineBarrier(c, stages, stages, vk::DependencyFlags::empty(), 0, core::ptr::null(), 0,
                                     core::ptr::null(), 1, &b);
            }
        });
    }

    /// A pass over whole images that keeps what is in them, `f` its body.
    fn pass(&self, c: vk::CommandBuffer, colour: Option<vk::ImageView>, depth: Option<(vk::ImageView, bool)>,
            size: (u32, u32), f: impl FnOnce()) {
        let on = |view: vk::ImageView| vk::RenderingAttachmentInfo {
            image_view: view, image_layout: GENERAL, load_op: vk::AttachmentLoadOp::LOAD,
            store_op: vk::AttachmentStoreOp::STORE, ..Default::default()
        };
        let colours = colour.map(on);
        let zs = depth.map(|d| on(d.0));
        let null = core::ptr::null();
        let whole = (0, 0, size.0, size.1);
        unsafe {
            vkCmdBeginRendering(c, &vk::RenderingInfo {
                render_area: area(whole), layer_count: 1, color_attachment_count: colours.is_some() as u32,
                p_color_attachments: colours.as_ref().map_or(null, |a| a),
                p_depth_attachment: zs.as_ref().map_or(null, |a| a),
                p_stencil_attachment: zs.as_ref().filter(|_| depth.is_some_and(|d| d.1)).map_or(null, |a| a),
                ..Default::default()
            });
            vkCmdSetViewport(c, 0, 1, &vk::Viewport { x: 0.0, y: 0.0, width: size.0 as f32, height: size.1 as f32,
                                                      min_depth: 0.0, max_depth: 1.0 });
            vkCmdSetScissor(c, 0, 1, &area(whole));
            f();
            vkCmdEndRendering(c);
        }
    }

    fn draw(&self, c: vk::CommandBuffer, p: vk::Pipeline, r: Rect, push: Push) {
        unsafe {
            vkCmdBindPipeline(c, vk::PipelineBindPoint::GRAPHICS, p);
            vkCmdSetScissor(c, 0, 1, &area(r));
            vkCmdPushConstants(c, self.layout, vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT, 0,
                               size_of::<Push>() as u32, &push as *const Push as *const c_void);
            vkCmdDraw(c, 3, 1, 0, 0);
        }
    }

    /// Set the one descriptor to read `view`.
    fn read_from(&self, view: vk::ImageView) {
        let image = vk::DescriptorImageInfo { sampler: self.sampler, image_view: view, image_layout: GENERAL };
        let w = vk::WriteDescriptorSet {
            dst_set: self.set, descriptor_count: 1, descriptor_type: vk::DescriptorType::COMBINED_IMAGE_SAMPLER,
            p_image_info: &image, ..Default::default()
        };
        unsafe { vkUpdateDescriptorSets(self.device, 1, &w, 0, core::ptr::null()) };
    }

    /// `from` read by a shader into every pixel of `to`.
    fn fetch_into(&self, p: vk::Pipeline, from: vk::ImageView, to: vk::ImageView) {
        self.read_from(from);
        self.run(|c| self.pass(c, Some(to), None, (W, H), || unsafe {
            vkCmdBindDescriptorSets(c, vk::PipelineBindPoint::GRAPHICS, self.layout, 0, 1, &self.set, 0,
                                    core::ptr::null());
            self.draw(c, p, ALL, Push { value: [0.0; 4], z: [0.0; 2], mode: 0, scale: 1.0 });
        }));
    }

    /// What the staging buffer holds from `at`.
    fn bytes(&self, at: u64, n: usize) -> &'static [u8] {
        unsafe { core::slice::from_raw_parts(self.seen.add(at as usize), n) }
    }

    fn put(&self, at: u64, bytes: &[u8]) {
        unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), self.seen.add(at as usize), bytes.len()) };
    }

    /// Level 0, layer 0 of an image copied out, as bytes. The buffer is
    /// filled with something else first, so that a copy which never
    /// happened is not taken for the one before it.
    fn out(&self, image: vk::Image, aspect: vk::ImageAspectFlags, bytes: usize) -> &'static [u8] {
        let n = (W * H) as usize * bytes;
        unsafe { core::ptr::write_bytes(self.seen, 0xa5, n) };
        self.run(|c| unsafe {
            vkCmdCopyImageToBuffer(c, image, GENERAL, self.staging, 1, &region(aspect, ALL, 0));
        });
        self.bytes(0, n)
    }

    /// One case: a line of its own if it is wrong - `bad` is how many of
    /// `n` were and what the first was - or a word in its format's.
    fn verdict(&mut self, name: &str, case: &str, n: usize, bad: (usize, String)) {
        if bad.0 == 0 {
            self.right.push_str(if self.right.is_empty() { "" } else { "; " });
            self.right.push_str(case);
        } else {
            self.wrong += 1;
            say(&format!("  {name} {case}: WRONG - {} of {n}, the first {}\n", bad.0, bad.1));
        }
    }

    /// The line of a format's cases that were right.
    fn say_right(&mut self, name: &str) {
        let right = core::mem::take(&mut self.right);
        say(&format!("  {name} - right: {}\n", if right.is_empty() { "nothing" } else { &right }));
    }

    /// An image against what it should hold.
    fn compare(&mut self, f: &Colour, case: &str, image: vk::Image, want: &[[u32; 4]]) {
        let got = self.out(image, vk::ImageAspectFlags::COLOR, f.bytes);
        let mut bad = (0, String::new());
        for (i, w) in want.iter().enumerate() {
            let g = &got[i * f.bytes..(i + 1) * f.bytes];
            let stored = (f.store)(*w);
            let stored = stored[0] as u64 | (stored[1] as u64) << 32;
            if g != &stored.to_le_bytes()[..f.bytes] {
                if bad.0 == 0 {
                    let mut b = [0u8; 8];
                    b[..f.bytes].copy_from_slice(g);
                    bad.1 = format!("at ({}, {}): want {stored:#x} got {:#x}", i as u32 % W, i as u32 / W,
                                    u64::from_le_bytes(b));
                }
                bad.0 += 1;
            }
        }
        self.verdict(f.name, case, want.len(), bad);
    }

    #[allow(clippy::too_many_arguments)]
    fn pipeline(&self, frag: vk::ShaderModule, colour: Option<vk::Format>, add: bool,
                depth: Option<(vk::Format, bool)>, test: vk::PipelineDepthStencilStateCreateInfo<'_>) -> vk::Pipeline {
        let stage = |stage, module| vk::PipelineShaderStageCreateInfo {
            stage, module, p_name: c"main".as_ptr(), ..Default::default()
        };
        let stages = [stage(vk::ShaderStageFlags::VERTEX, self.vert), stage(vk::ShaderStageFlags::FRAGMENT, frag)];
        let vertex = vk::PipelineVertexInputStateCreateInfo::default();
        let assembly = vk::PipelineInputAssemblyStateCreateInfo {
            topology: vk::PrimitiveTopology::TRIANGLE_LIST, ..Default::default()
        };
        let viewport = vk::PipelineViewportStateCreateInfo { viewport_count: 1, scissor_count: 1, ..Default::default() };
        let raster = vk::PipelineRasterizationStateCreateInfo {
            polygon_mode: vk::PolygonMode::FILL, cull_mode: vk::CullModeFlags::NONE, line_width: 1.0, ..Default::default()
        };
        let samples = vk::PipelineMultisampleStateCreateInfo {
            rasterization_samples: vk::SampleCountFlags::TYPE_1, ..Default::default()
        };
        let one = vk::BlendFactor::ONE;
        let target = vk::PipelineColorBlendAttachmentState {
            blend_enable: add as vk::Bool32, src_color_blend_factor: one, dst_color_blend_factor: one,
            color_blend_op: vk::BlendOp::ADD, src_alpha_blend_factor: one, dst_alpha_blend_factor: one,
            alpha_blend_op: vk::BlendOp::ADD, color_write_mask: vk::ColorComponentFlags::RGBA,
        };
        let blend = vk::PipelineColorBlendStateCreateInfo {
            attachment_count: colour.is_some() as u32, p_attachments: &target, ..Default::default()
        };
        let mut states = vec![vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR];
        if test.stencil_test_enable != 0 {
            states.push(vk::DynamicState::STENCIL_REFERENCE);
        }
        let dynamic = vk::PipelineDynamicStateCreateInfo {
            dynamic_state_count: states.len() as u32, p_dynamic_states: states.as_ptr(), ..Default::default()
        };
        let format = colour.unwrap_or_default();
        let zs = depth.map_or(vk::Format::UNDEFINED, |d| d.0);
        let rendering = vk::PipelineRenderingCreateInfo {
            color_attachment_count: colour.is_some() as u32, p_color_attachment_formats: &format,
            depth_attachment_format: zs,
            stencil_attachment_format: if depth.is_some_and(|d| d.1) { zs } else { vk::Format::UNDEFINED },
            ..Default::default()
        };
        let info = vk::GraphicsPipelineCreateInfo {
            p_next: &rendering as *const _ as *const c_void, stage_count: 2, p_stages: stages.as_ptr(),
            p_vertex_input_state: &vertex, p_input_assembly_state: &assembly, p_viewport_state: &viewport,
            p_rasterization_state: &raster, p_multisample_state: &samples, p_depth_stencil_state: &test,
            p_color_blend_state: &blend, p_dynamic_state: &dynamic, layout: self.layout, ..Default::default()
        };
        let mut p = vk::Pipeline::null();
        check(unsafe { vkCreateGraphicsPipelines(self.device, vk::PipelineCache::null(), 1, &info, NONE, &mut p) }, 44,
              "vkCreateGraphicsPipelines");
        p
    }

    /// Buffers and images in one allocation, each straight after the one
    /// before: guard, image, guard, image, guard.
    fn place(&self, format: vk::Format, usage: vk::ImageUsageFlags, aspect: vk::ImageAspectFlags) -> Placed {
        let (a, ra) = self.image(format, (W, H), usage, 1, 1);
        let (b, rb) = self.image(format, (W, H), usage, 1, 1);
        let guards = [self.buffer(GUARD), self.buffer(GUARD), self.buffer(GUARD)];
        let mut bits = ra.memory_type_bits & rb.memory_type_bits;
        for g in &guards {
            bits &= g.1.memory_type_bits;
        }
        if bits == 0 {
            say("  WRONG: no memory type holds both a render target and a buffer\n");
            unsafe { ExitProcess(45) }
        }
        let mut at = 0u64;
        let mut next = |r: &vk::MemoryRequirements| {
            let here = at.next_multiple_of(r.alignment);
            at = here + r.size;
            here
        };
        let offsets = [next(&guards[0].1), next(&ra), next(&guards[1].1), next(&rb), next(&guards[2].1)];
        let size = at;
        let memory = self.allocate(size, self.own_type(bits));
        unsafe {
            for (k, g) in guards.iter().enumerate() {
                check(vkBindBufferMemory(self.device, g.0, memory, offsets[k * 2]), 46, "vkBindBufferMemory");
            }
            check(vkBindImageMemory(self.device, a, memory, offsets[1]), 47, "vkBindImageMemory");
            check(vkBindImageMemory(self.device, b, memory, offsets[3]), 47, "vkBindImageMemory");
        }
        // Each guard's words say which it is and where.
        for k in 0..3u32 {
            let words: Vec<u8> = (0..GUARD as u32 / 4).flat_map(|i| guard_word(k, i).to_le_bytes()).collect();
            self.put(k as u64 * GUARD, &words);
        }
        self.run(|c| for (k, g) in guards.iter().enumerate() {
            let r = vk::BufferCopy { src_offset: k as u64 * GUARD, dst_offset: 0, size: GUARD };
            unsafe { vkCmdCopyBuffer(c, self.staging, g.0, 1, &r) };
        });
        self.begin(&[(a, aspect), (b, aspect)]);
        let of = |image| Target { image, view: self.view(image, format, aspect, 0, 0), aspect };
        Placed { a: of(a), b: of(b), guards: guards.map(|g| g.0), memory, size, bits }
    }

    fn check_guards(&mut self, name: &str, p: &Placed) {
        unsafe { core::ptr::write_bytes(self.seen, 0xa5, 3 * GUARD as usize) };
        self.run(|c| for (k, g) in p.guards.iter().enumerate() {
            let r = vk::BufferCopy { src_offset: 0, dst_offset: k as u64 * GUARD, size: GUARD };
            unsafe { vkCmdCopyBuffer(c, *g, self.staging, 1, &r) };
        });
        let got = self.bytes(0, 3 * GUARD as usize);
        let bad = first_wrong(got, |i| guard_word(i / (GUARD as u32 / 4), i % (GUARD as u32 / 4)));
        self.verdict(name, "guards", got.len() / 4, bad);
    }

    /// The images and guards gone, their memory used again: as a buffer
    /// where it is, then - freed and taken again - as an image that is
    /// never drawn into.
    fn reuse(&mut self, name: &str, p: Placed, f: Option<&Colour>) {
        unsafe {
            for t in [p.a, p.b] {
                vkDestroyImageView(self.device, t.view, NONE);
                vkDestroyImage(self.device, t.image, NONE);
            }
            for g in p.guards {
                vkDestroyBuffer(self.device, g, NONE);
            }
        }
        let size = p.size.min(STAGING) & !3;
        let (b, req) = self.buffer(size);
        if req.memory_type_bits & p.bits != 0 && req.size <= p.size {
            check(unsafe { vkBindBufferMemory(self.device, b, p.memory, 0) }, 46, "vkBindBufferMemory");
            let words: Vec<u8> = (0..size as u32 / 4).flat_map(|i| guard_word(5, i).to_le_bytes()).collect();
            self.put(0, &words);
            let r = vk::BufferCopy { src_offset: 0, dst_offset: 0, size };
            self.run(|c| unsafe { vkCmdCopyBuffer(c, self.staging, b, 1, &r) });
            unsafe { core::ptr::write_bytes(self.seen, 0xa5, size as usize) };
            self.run(|c| unsafe { vkCmdCopyBuffer(c, b, self.staging, 1, &r) });
            let got = self.bytes(0, size as usize);
            let bad = first_wrong(got, |i| guard_word(5, i));
            self.verdict(name, "again: buffer", got.len() / 4, bad);
        }
        unsafe {
            vkDestroyBuffer(self.device, b, NONE);
            vkFreeMemory(self.device, p.memory, NONE);
        }
        let Some(f) = f else { return };
        let (i, req) = self.image(f.format, (W, H), vk::ImageUsageFlags::empty(), 1, 1);
        let memory = self.allocate(req.size.max(p.size), self.own_type(req.memory_type_bits));
        check(unsafe { vkBindImageMemory(self.device, i, memory, 0) }, 47, "vkBindImageMemory");
        self.begin(&[(i, vk::ImageAspectFlags::COLOR)]);
        let want: Vec<[u32; 4]> = texels(ALL).map(|(_, x, y)| noise(x, y)).collect();
        self.upload(f, i, ALL, &want);
        self.compare(f, "again: image", i, &want);
        unsafe {
            vkDestroyImage(self.device, i, NONE);
            vkFreeMemory(self.device, memory, NONE);
        }
    }

    /// A rectangle of an image from a buffer, as `want` has it.
    fn upload(&self, f: &Colour, image: vk::Image, r: Rect, want: &[[u32; 4]]) {
        let bytes: Vec<u8> = texels(r).flat_map(|(i, _, _)| {
            let s = (f.store)(want[i]);
            (s[0] as u64 | (s[1] as u64) << 32).to_le_bytes().into_iter().take(f.bytes)
        }).collect();
        self.put(0, &bytes);
        self.run(|c| unsafe {
            vkCmdCopyBufferToImage(c, self.staging, image, GENERAL, 1,
                                   &region(vk::ImageAspectFlags::COLOR, r, 0));
        });
    }

    fn colour_cases(&mut self, f: &Colour) {
        let aspect = vk::ImageAspectFlags::COLOR;
        let off = vk::PipelineDepthStencilStateCreateInfo::default();
        let paint = self.pipeline(self.paint, Some(f.format), false, None, off);
        let add = self.pipeline(self.paint, Some(f.format), true, None, off);
        let fetch = self.pipeline(self.fetch, Some(f.format), false, None, off);
        let p = self.place(f.format, vk::ImageUsageFlags::COLOR_ATTACHMENT, aspect);
        let mut a = vec![[0u32; 4]; (W * H) as usize];
        let scaled = |n: [u32; 4]| n.map(|v| v as f32 * f.scale);
        let push = |n: [u32; 4], mode| Push { value: n.map(|v| v as f32), z: [0.0; 2], mode, scale: f.scale };

        // clear
        let first = [3, 9, 27, 21];
        let whole = vk::ImageSubresourceRange { aspect_mask: aspect, base_mip_level: 0, level_count: 1,
                                                base_array_layer: 0, layer_count: 1 };
        self.run(|c| unsafe {
            vkCmdClearColorImage(c, p.a.image, GENERAL, &vk::ClearColorValue { float32: scaled(first) }, 1, &whole);
        });
        a.fill(first);
        self.compare(f, "clear", p.a.image, &a);

        // part
        let (r, second) = ((37, 41, 301, 203), [30, 2, 11, 5]);
        self.run(|c| self.pass(c, Some(p.a.view), None, (W, H), || unsafe {
            vkCmdClearAttachments(c, 1, &vk::ClearAttachment {
                aspect_mask: aspect, color_attachment: 0,
                clear_value: vk::ClearValue { color: vk::ClearColorValue { float32: scaled(second) } } },
                1, &vk::ClearRect { rect: area(r), base_array_layer: 0, layer_count: 1 });
        }));
        for (i, _, _) in texels(r) {
            a[i] = second;
        }
        self.compare(f, "part", p.a.image, &a);

        // draw
        let r = (150, 99, 333, 271);
        self.run(|c| self.pass(c, Some(p.a.view), None, (W, H), || self.draw(c, paint, r, push([0; 4], NOISE))));
        for (i, x, y) in texels(r) {
            a[i] = noise(x, y);
        }
        self.compare(f, "draw", p.a.image, &a);

        // blend
        let r = (19, 77, 555, 391);
        self.run(|c| self.pass(c, Some(p.a.view), None, (W, H), || self.draw(c, add, r, push([1; 4], FLAT))));
        for (i, _, _) in texels(r) {
            a[i] = a[i].map(|v| v + 1);
        }
        self.compare(f, "blend", p.a.image, &a);

        // fetch
        self.fetch_into(fetch, p.a.view, p.b.view);
        let mut b = a.clone();
        self.compare(f, "fetch", p.b.image, &b);

        // put
        let r = (201, 5, 257, 333);
        let mut with = a.clone();
        for (i, x, y) in texels(r) {
            with[i] = noise(y, x);
        }
        self.upload(f, p.a.image, r, &with);
        a = with;
        let r = (5, 300, 590, 9);
        self.run(|c| self.pass(c, Some(p.a.view), None, (W, H), || self.draw(c, paint, r, push(second, FLAT))));
        for (i, _, _) in texels(r) {
            a[i] = second;
        }
        self.compare(f, "put", p.a.image, &a);

        // copy
        let (r, to) = ((101, 51, 407, 299), (13u32, 170u32));
        self.run(|c| unsafe {
            vkCmdCopyImage(c, p.a.image, GENERAL, p.b.image, GENERAL, 1, &vk::ImageCopy {
                src_subresource: layers(aspect, 0, 0), dst_subresource: layers(aspect, 0, 0),
                src_offset: vk::Offset3D { x: r.0 as i32, y: r.1 as i32, z: 0 },
                dst_offset: vk::Offset3D { x: to.0 as i32, y: to.1 as i32, z: 0 },
                extent: vk::Extent3D { width: r.2, height: r.3, depth: 1 } });
        });
        for (i, x, y) in texels(r) {
            b[((y - r.1 + to.1) * W + x - r.0 + to.0) as usize] = a[i];
        }
        self.compare(f, "copy", p.b.image, &b);
        self.compare(f, "copy, the source", p.a.image, &a);
        self.check_guards(f.name, &p);
        self.reuse(f.name, p, Some(f));
        self.say_right(f.name);
        for p in [paint, add, fetch] {
            unsafe { vkDestroyPipeline(self.device, p, NONE) };
        }
    }

    /// Two levels of two layers, every one drawn by itself: noise into
    /// the small level of layer 1 last, and the other three as they were.
    fn levels(&mut self) {
        let f = &COLOURS[0];
        let aspect = vk::ImageAspectFlags::COLOR;
        let (i, req) = self.image(f.format, (W, H), vk::ImageUsageFlags::COLOR_ATTACHMENT, 2, 2);
        let memory = self.allocate(req.size, self.own_type(req.memory_type_bits));
        check(unsafe { vkBindImageMemory(self.device, i, memory, 0) }, 47, "vkBindImageMemory");
        self.begin(&[(i, aspect)]);
        let paint = self.pipeline(self.paint, Some(f.format), false, None, Default::default());
        let each = [(0, 0), (1, 0), (0, 1), (1, 1)];
        let views = each.map(|(level, layer)| self.view(i, f.format, aspect, level, layer));
        let flat = |k: usize| [k as u32 + 1, 7, 20, 30 - k as u32];
        for (k, (level, _)) in each.into_iter().enumerate() {
            let size = (W >> level, H >> level);
            let push = Push { value: flat(k).map(|v| v as f32), z: [0.0; 2], mode: if k == 3 { NOISE } else { FLAT },
                              scale: f.scale };
            self.run(|c| self.pass(c, Some(views[k]), None, size, || {
                self.draw(c, paint, (0, 0, size.0, size.1), push)
            }));
        }
        for (k, (level, layer)) in each.into_iter().enumerate() {
            let (w, h) = (W >> level, H >> level);
            unsafe { core::ptr::write_bytes(self.seen, 0xa5, (w * h * 4) as usize) };
            self.run(|c| unsafe {
                let r = vk::BufferImageCopy { image_subresource: layers(aspect, level, layer),
                                              ..region(aspect, (0, 0, w, h), 0) };
                vkCmdCopyImageToBuffer(c, i, GENERAL, self.staging, 1, &r);
            });
            let got = self.bytes(0, (w * h * 4) as usize);
            let bad = first_wrong(got, |t| (f.store)(if k == 3 { noise(t % w, t / w) } else { flat(k) })[0]);
            self.verdict(f.name, &format!("level {level} of layer {layer}"), (w * h) as usize, bad);
        }
        unsafe {
            for v in views {
                vkDestroyImageView(self.device, v, NONE);
            }
            vkDestroyPipeline(self.device, paint, NONE);
            vkDestroyImage(self.device, i, NONE);
            vkFreeMemory(self.device, memory, NONE);
        }
    }

    // ---- depth -------------------------------------------------------------

    /// Depth (and stencil) against what they should be: the depth read by
    /// a shader into `to` and, where it can be, copied out; the stencil by
    /// drawing where it equals each value it may have.
    #[allow(clippy::too_many_arguments)]
    fn compare_depth(&mut self, f: &Depth, case: &str, t: Target, read: vk::ImageView, to: Target, pipes: &DepthPipes,
                     want: &[f32], stencil: &[u8]) {
        let near = |got: f32, want: f32| (got - want).abs() <= f.near;
        let tell = |i: usize, want: f32, got: f32| {
            format!("at ({}, {}): want {} got {} (millionths)", i as u32 % W, i as u32 / W, (want * 1.0e6) as i64,
                    (got * 1.0e6) as i64)
        };
        self.fetch_into(pipes.fetch, read, to.view);
        let got = self.out(to.image, to.aspect, 4);
        let mut bad = (0, String::new());
        for (i, (g, w)) in got.chunks(4).zip(want).enumerate() {
            let g = f32::from_le_bytes([g[0], g[1], g[2], g[3]]);
            if !near(g, *w) {
                if bad.0 == 0 {
                    bad.1 = tell(i, *w, g);
                }
                bad.0 += 1;
            }
        }
        self.verdict(f.name, &format!("{case}, read by a shader"), want.len(), bad);
        if f.bytes != 0 {
            let got = self.out(t.image, t.aspect, f.bytes);
            let mut bad = (0, String::new());
            for (i, (g, w)) in got.chunks(f.bytes).zip(want).enumerate() {
                let g = if f.bytes == 2 { u16::from_le_bytes([g[0], g[1]]) as f32 / 65535.0 }
                        else { f32::from_le_bytes([g[0], g[1], g[2], g[3]]) };
                if !near(g, *w) {
                    if bad.0 == 0 {
                        bad.1 = tell(i, *w, g);
                    }
                    bad.0 += 1;
                }
            }
            self.verdict(f.name, &format!("{case}, copied out"), want.len(), bad);
        }
        if f.stencil {
            let whole = vk::ClearRect { rect: area(ALL), base_array_layer: 0, layer_count: 1 };
            self.run(|c| self.pass(c, Some(to.view), Some((t.view, true)), (W, H), || unsafe {
                vkCmdClearAttachments(c, 1, &vk::ClearAttachment {
                    aspect_mask: vk::ImageAspectFlags::COLOR, color_attachment: 0,
                    clear_value: vk::ClearValue { color: vk::ClearColorValue { float32: [0.0; 4] } } }, 1, &whole);
                for v in STENCILS {
                    vkCmdSetStencilReference(c, vk::StencilFaceFlags::FRONT_AND_BACK, v as u32);
                    self.draw(c, pipes.equal, ALL, Push { value: [v as f32; 4], z: [0.0; 2], mode: FLAT, scale: 1.0 });
                }
            }));
            let got = self.out(to.image, to.aspect, 4);
            let bad = first_wrong(got, |i| (stencil[i as usize] as f32).to_bits());
            self.verdict(f.name, &format!("{case}, stencil"), stencil.len(), bad);
        }
    }

    fn depth_cases(&mut self, f: &Depth) {
        let mut props = vk::FormatProperties::default();
        unsafe { vkGetPhysicalDeviceFormatProperties(self.physical, f.format, &mut props) };
        if !props.optimal_tiling_features.contains(vk::FormatFeatureFlags::DEPTH_STENCIL_ATTACHMENT
                                                       | vk::FormatFeatureFlags::SAMPLED_IMAGE) {
            say(&format!("  {}: not offered here\n", f.name));
            return;
        }
        let depth_only = vk::ImageAspectFlags::DEPTH;
        let aspect = if f.stencil { depth_only | vk::ImageAspectFlags::STENCIL } else { depth_only };
        let p = self.place(f.format, vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT, aspect);
        // A view to be read by a shader has one aspect.
        let read = [p.a, p.b].map(|t| self.view(t.image, f.format, depth_only, 0, 0));
        let single = vk::Format::R32_SFLOAT;
        let (ti, req) = self.image(single, (W, H), vk::ImageUsageFlags::COLOR_ATTACHMENT, 1, 1);
        let tm = self.allocate(req.size, self.own_type(req.memory_type_bits));
        check(unsafe { vkBindImageMemory(self.device, ti, tm, 0) }, 47, "vkBindImageMemory");
        let colour = vk::ImageAspectFlags::COLOR;
        self.begin(&[(ti, colour)]);
        let to = Target { image: ti, view: self.view(ti, single, colour, 0, 0), aspect: colour };

        let op = |pass_op, compare_op| vk::StencilOpState {
            fail_op: vk::StencilOp::KEEP, pass_op, depth_fail_op: vk::StencilOp::KEEP, compare_op, compare_mask: 0xff,
            write_mask: 0xff, reference: 0,
        };
        let set = op(vk::StencilOp::REPLACE, vk::CompareOp::ALWAYS);
        let same = op(vk::StencilOp::KEEP, vk::CompareOp::EQUAL);
        let on = f.stencil as vk::Bool32;
        let test = |compare| vk::PipelineDepthStencilStateCreateInfo {
            depth_test_enable: vk::TRUE, depth_write_enable: vk::TRUE, depth_compare_op: compare,
            stencil_test_enable: on, front: set, back: set, max_depth_bounds: 1.0, ..Default::default()
        };
        let zs = Some((f.format, f.stencil));
        let pipes = DepthPipes {
            slope: self.pipeline(self.none, None, false, zs, test(vk::CompareOp::LESS)),
            deep: self.pipeline(self.deep, None, false, zs, test(vk::CompareOp::ALWAYS)),
            equal: self.pipeline(self.paint, Some(single), false, zs, vk::PipelineDepthStencilStateCreateInfo {
                stencil_test_enable: on, front: same, back: same, max_depth_bounds: 1.0, ..Default::default() }),
            fetch: self.pipeline(self.fetch, Some(single), false, None, Default::default()),
        };
        let mut d = vec![0.25f32; (W * H) as usize];
        let mut s = vec![STENCILS[0]; (W * H) as usize];

        // clear
        let whole = vk::ImageSubresourceRange { aspect_mask: aspect, base_mip_level: 0, level_count: 1,
                                                base_array_layer: 0, layer_count: 1 };
        self.run(|c| unsafe {
            let v = vk::ClearDepthStencilValue { depth: 0.25, stencil: STENCILS[0] as u32 };
            vkCmdClearDepthStencilImage(c, p.a.image, GENERAL, &v, 1, &whole);
        });
        self.compare_depth(f, "clear", p.a, read[0], to, &pipes, &d, &s);

        // part
        let r = (37, 41, 401, 303);
        self.run(|c| self.pass(c, None, Some((p.a.view, f.stencil)), (W, H), || unsafe {
            vkCmdClearAttachments(c, 1, &vk::ClearAttachment {
                aspect_mask: aspect, color_attachment: 0, clear_value: vk::ClearValue {
                    depth_stencil: vk::ClearDepthStencilValue { depth: 0.75, stencil: STENCILS[1] as u32 } } },
                1, &vk::ClearRect { rect: area(r), base_array_layer: 0, layer_count: 1 });
        }));
        for (i, _, _) in texels(r) {
            (d[i], s[i]) = (0.75, STENCILS[1]);
        }
        self.compare_depth(f, "part", p.a, read[0], to, &pipes, &d, &s);

        // slope: 0.25 at the left edge to 0.5 at the right, in front of
        // the 0.75 and behind the 0.25.
        let r = (99, 7, 450, 480);
        self.run(|c| self.pass(c, None, Some((p.a.view, f.stencil)), (W, H), || unsafe {
            if f.stencil {
                vkCmdSetStencilReference(c, vk::StencilFaceFlags::FRONT_AND_BACK, STENCILS[2] as u32);
            }
            self.draw(c, pipes.slope, r, Push { value: [0.0; 4], z: [0.25, 0.5], mode: 0, scale: 1.0 });
        }));
        for (i, x, _) in texels(r) {
            let z = 0.25 + 0.25 * (x as f32 + 0.5) / W as f32;
            if z < d[i] {
                (d[i], s[i]) = (z, STENCILS[2]);
            }
        }
        self.compare_depth(f, "slope", p.a, read[0], to, &pipes, &d, &s);

        // shader
        let r = (222, 111, 333, 222);
        self.run(|c| self.pass(c, None, Some((p.a.view, f.stencil)), (W, H), || unsafe {
            if f.stencil {
                vkCmdSetStencilReference(c, vk::StencilFaceFlags::FRONT_AND_BACK, STENCILS[3] as u32);
            }
            self.draw(c, pipes.deep, r, Push { value: [0.0; 4], z: [0.5, 0.5], mode: 0, scale: 1.0 });
        }));
        for (i, x, y) in texels(r) {
            (d[i], s[i]) = (deep(x, y), STENCILS[3]);
        }
        self.compare_depth(f, "shader's own", p.a, read[0], to, &pipes, &d, &s);

        // put: only where a depth is a texel by itself.
        if f.bytes != 0 {
            let r = (301, 3, 203, 407);
            let mut bytes = Vec::new();
            for (i, x, y) in texels(r) {
                d[i] = deep(y, x);
                if f.bytes == 2 {
                    bytes.extend_from_slice(&((d[i] * 65535.0 + 0.5) as u16).to_le_bytes());
                } else {
                    bytes.extend_from_slice(&d[i].to_le_bytes());
                }
            }
            self.put(0, &bytes);
            self.run(|c| unsafe {
                vkCmdCopyBufferToImage(c, self.staging, p.a.image, GENERAL, 1, &region(aspect, r, 0));
            });
            self.compare_depth(f, "put", p.a, read[0], to, &pipes, &d, &s);
        }

        // copy
        self.run(|c| unsafe {
            vkCmdCopyImage(c, p.a.image, GENERAL, p.b.image, GENERAL, 1, &vk::ImageCopy {
                src_subresource: layers(aspect, 0, 0), dst_subresource: layers(aspect, 0, 0),
                src_offset: Default::default(), dst_offset: Default::default(),
                extent: vk::Extent3D { width: W, height: H, depth: 1 } });
        });
        self.compare_depth(f, "copy", p.b, read[1], to, &pipes, &d, &s);
        self.check_guards(f.name, &p);
        unsafe {
            for v in read {
                vkDestroyImageView(self.device, v, NONE);
            }
            for p in [pipes.slope, pipes.deep, pipes.equal, pipes.fetch] {
                vkDestroyPipeline(self.device, p, NONE);
            }
            vkDestroyImageView(self.device, to.view, NONE);
            vkDestroyImage(self.device, ti, NONE);
            vkFreeMemory(self.device, tm, NONE);
        }
        self.reuse(f.name, p, None);
        self.say_right(f.name);
    }

    // ---- how long --------------------------------------------------------------

    fn times(&self) {
        let (w, h) = (2560, 1440);
        let format = vk::Format::R16G16B16A16_SFLOAT;
        let aspect = vk::ImageAspectFlags::COLOR;
        let (i, req) = self.image(format, (w, h), vk::ImageUsageFlags::COLOR_ATTACHMENT, 1, 1);
        let memory = self.allocate(req.size, self.own_type(req.memory_type_bits));
        check(unsafe { vkBindImageMemory(self.device, i, memory, 0) }, 47, "vkBindImageMemory");
        self.begin(&[(i, aspect)]);
        let view = self.view(i, format, aspect, 0, 0);
        let add = self.pipeline(self.paint, Some(format), true, None, Default::default());
        let mut rate = 0i64;
        unsafe { QueryPerformanceFrequency(&mut rate) };
        for (what, mode) in [("a flat colour", FLAT), ("noise", NOISE)] {
            let mut best = i64::MAX;
            for _ in 0..3 {
                // From black each time, so the flat one stays flat.
                let black = vk::ClearAttachment {
                    aspect_mask: aspect, color_attachment: 0,
                    clear_value: vk::ClearValue { color: vk::ClearColorValue { float32: [0.0; 4] } } };
                let whole = vk::ClearRect { rect: area((0, 0, w, h)), base_array_layer: 0, layer_count: 1 };
                let (mut from, mut to) = (0i64, 0i64);
                unsafe { QueryPerformanceCounter(&mut from) };
                self.run(|c| self.pass(c, Some(view), None, (w, h), || {
                    unsafe { vkCmdClearAttachments(c, 1, &black, 1, &whole) };
                    for _ in 0..100 {
                        self.draw(c, add, (0, 0, w, h), Push { value: [1.0; 4], z: [0.0; 2], mode, scale: 1.0 });
                    }
                }));
                unsafe { QueryPerformanceCounter(&mut to) };
                best = best.min(to - from);
            }
            say(&format!("  time: 100 blended passes of {what} over {w}x{h} RGBA16F in {} us, the best of three\n",
                         best * 1_000_000 / rate.max(1)));
        }
        unsafe {
            vkDestroyPipeline(self.device, add, NONE);
            vkDestroyImageView(self.device, view, NONE);
            vkDestroyImage(self.device, i, NONE);
            vkFreeMemory(self.device, memory, NONE);
        }
    }
}

/// The stencil values used, in the order the cases write them.
const STENCILS: [u8; 4] = [0x5a, 0x33, 7, 0xe1];

struct DepthPipes {
    slope: vk::Pipeline,
    deep: vk::Pipeline,
    equal: vk::Pipeline,
    fetch: vk::Pipeline,
}

/// What `Gpu::place` made.
struct Placed {
    a: Target,
    b: Target,
    guards: [vk::Buffer; 3],
    memory: vk::DeviceMemory,
    size: u64,
    /// The memory types all of it could have.
    bits: u32,
}

fn guard_word(which: u32, i: u32) -> u32 {
    (i.wrapping_mul(0x9e37_79b9) ^ which.wrapping_mul(0x1000_0001)) | 1
}

/// Words that are not what `want` says of their index: how many, and the
/// first.
fn first_wrong(got: &[u8], want: impl Fn(u32) -> u32) -> (usize, String) {
    let mut bad = (0, String::new());
    for (i, g) in got.chunks_exact(4).enumerate() {
        let (g, w) = (u32::from_le_bytes([g[0], g[1], g[2], g[3]]), want(i as u32));
        if g != w {
            if bad.0 == 0 {
                bad.1 = format!("word {i}: want {w:#x} got {g:#x}");
            }
            bad.0 += 1;
        }
    }
    bad
}

unsafe fn module(device: vk::Device, bytes: &[u8]) -> vk::ShaderModule {
    let code: Vec<u32> = bytes.chunks(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
    let mut m = vk::ShaderModule::null();
    let info = vk::ShaderModuleCreateInfo { code_size: bytes.len(), p_code: code.as_ptr(), ..Default::default() };
    check(unsafe { vkCreateShaderModule(device, &info, NONE, &mut m) }, 20, "vkCreateShaderModule");
    m
}

unsafe fn open() -> Gpu {
    unsafe {
        let app = vk::ApplicationInfo {
            p_application_name: c"vkpress".as_ptr(), api_version: vk::make_api_version(0, 1, 3, 0), ..Default::default()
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

        let priority = [1.0f32];
        let qinfo = vk::DeviceQueueCreateInfo {
            queue_family_index: 0, queue_count: 1, p_queue_priorities: priority.as_ptr(), ..Default::default()
        };
        let v13 = vk::PhysicalDeviceVulkan13Features { dynamic_rendering: vk::TRUE, ..Default::default() };
        let dinfo = vk::DeviceCreateInfo {
            p_next: &v13 as *const _ as *const c_void, queue_create_info_count: 1, p_queue_create_infos: &qinfo,
            ..Default::default()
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
        let size = vk::DescriptorPoolSize { ty: vk::DescriptorType::COMBINED_IMAGE_SAMPLER, descriptor_count: 1 };
        let mut sets = vk::DescriptorPool::null();
        check(vkCreateDescriptorPool(device, &vk::DescriptorPoolCreateInfo {
            max_sets: 1, pool_size_count: 1, p_pool_sizes: &size, ..Default::default() }, NONE, &mut sets), 16,
              "vkCreateDescriptorPool");
        let mut set = vk::DescriptorSet::null();
        check(vkAllocateDescriptorSets(device, &vk::DescriptorSetAllocateInfo {
            descriptor_pool: sets, descriptor_set_count: 1, p_set_layouts: &set_layout, ..Default::default() }, &mut set),
              17, "vkAllocateDescriptorSets");
        let range = vk::PushConstantRange {
            stage_flags: vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT, offset: 0,
            size: size_of::<Push>() as u32,
        };
        let mut layout = vk::PipelineLayout::null();
        check(vkCreatePipelineLayout(device, &vk::PipelineLayoutCreateInfo {
            set_layout_count: 1, p_set_layouts: &set_layout, push_constant_range_count: 1,
            p_push_constant_ranges: &range, ..Default::default() }, NONE, &mut layout), 18, "vkCreatePipelineLayout");
        let mut sampler = vk::Sampler::null();
        check(vkCreateSampler(device, &vk::SamplerCreateInfo::default(), NONE, &mut sampler), 19, "vkCreateSampler");
        let mut memory = vk::PhysicalDeviceMemoryProperties::default();
        vkGetPhysicalDeviceMemoryProperties(physical, &mut memory);

        let mut gpu = Gpu {
            physical, device, queue, cmd, layout, set, sampler, staging: vk::Buffer::null(),
            seen: core::ptr::null_mut(), memory,
            vert: module(device, include_bytes!("../shaders/full.vert.spv")),
            paint: module(device, include_bytes!("../shaders/paint.frag.spv")),
            fetch: module(device, include_bytes!("../shaders/fetch.frag.spv")),
            deep: module(device, include_bytes!("../shaders/deep.frag.spv")),
            none: module(device, include_bytes!("../shaders/none.frag.spv")),
            wrong: 0,
            right: String::new(),
        };
        // The processor's buffer: cached memory if there is any, since
        // every texel is read back through it.
        let (staging, req) = gpu.buffer(STAGING);
        let seen = vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT;
        let find = |want: vk::MemoryPropertyFlags| (0..memory.memory_type_count).find(|&i| {
            req.memory_type_bits >> i & 1 != 0 && memory.memory_types[i as usize].property_flags.contains(want)
        });
        let Some(kind) = find(seen | vk::MemoryPropertyFlags::HOST_CACHED).or_else(|| find(seen)) else {
            say("  WRONG: no memory the processor sees\n");
            ExitProcess(21)
        };
        let m = gpu.allocate(req.size, kind);
        check(vkBindBufferMemory(device, staging, m, 0), 46, "vkBindBufferMemory");
        let mut at: *mut c_void = core::ptr::null_mut();
        check(vkMapMemory(device, m, 0, STAGING, vk::MemoryMapFlags::empty(), &mut at), 22, "vkMapMemory");
        gpu.staging = staging;
        gpu.seen = at as *mut u8;
        gpu
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn start() -> ! {
    say("vkpress: render targets in the card's own memory, every texel compared\n");
    let mut gpu = unsafe { open() };
    for f in &COLOURS {
        gpu.colour_cases(f);
    }
    for f in &DEPTHS {
        gpu.depth_cases(f);
    }
    gpu.levels();
    gpu.say_right("levels and layers");
    // Timed before the shapes: those leave the card idle for most of
    // their time, and it is slow to clock up again.
    gpu.times();
    gpu.shapes();
    unsafe { vkDestroyDevice(gpu.device, NONE) };
    if gpu.wrong == 0 {
        say("  every render target held what it was given\n");
        unsafe { ExitProcess(0) }
    }
    say(&format!("  WRONG: {} cases came back other than they should - see the lines above\n", gpu.wrong));
    unsafe { ExitProcess(5) }
}
