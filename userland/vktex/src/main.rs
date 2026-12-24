//! Textures on Muninn's Vulkan driver, proved by readback.
//!
//! Every shape of image Unity's Direct3D 11 path makes through DXVK -
//! mipped 2D, 2D arrays, cubes, cube arrays, 3D, block-compressed, depth -
//! made with optimal tiling (block-linear here), filled with known texels
//! by buffer copies, and sampled by shaders the driver's own compiler
//! builds. Each case draws one pixel of a linear target with one shader
//! and reads it back: every line says what was wanted and what came
//! back, so one boot settles each.
//!
//! Part one asks the format queries the crash of 2026-12-24 was about:
//! Unity's default textures (a 4x4 RGBA8 with three levels, a cube, a 3D
//! texture, a cube array) must be offered.
//!
//! Part two samples. Each level, layer, face or slice of a texture is
//! one colour from a palette, so a wrong level, layer or face reads as
//! the wrong colour, by name. Nearest filtering everywhere a colour must
//! be exact; the cases are listed in `cases`.
//!
//! Part three draws and copies: clears of single levels and layers,
//! rendering into level 1 layer 1 of an arrayed, mipped image and into a
//! slice of a 3D image, copies of slices of a 3D image whose tiles are
//! sixteen slices deep, a depth image's layers, a compressed image's
//! blocks and an image-to-image copy of one level - each read back
//! through a buffer.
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
    fn vkCmdCopyBufferToImage(c: vk::CommandBuffer, b: vk::Buffer, i: vk::Image, l: vk::ImageLayout, n: u32,
                              r: *const vk::BufferImageCopy);
    fn vkCmdCopyImageToBuffer(c: vk::CommandBuffer, i: vk::Image, l: vk::ImageLayout, b: vk::Buffer, n: u32,
                              r: *const vk::BufferImageCopy);
    fn vkCmdCopyImage(c: vk::CommandBuffer, s: vk::Image, sl: vk::ImageLayout, d: vk::Image, dl: vk::ImageLayout,
                      n: u32, r: *const vk::ImageCopy);
    fn vkCmdClearColorImage(c: vk::CommandBuffer, i: vk::Image, l: vk::ImageLayout, v: *const vk::ClearColorValue,
                            n: u32, r: *const vk::ImageSubresourceRange);
    fn vkCmdClearDepthStencilImage(c: vk::CommandBuffer, i: vk::Image, l: vk::ImageLayout,
                                   v: *const vk::ClearDepthStencilValue, n: u32,
                                   r: *const vk::ImageSubresourceRange);
    fn vkCmdPipelineBarrier(c: vk::CommandBuffer, src: vk::PipelineStageFlags, dst: vk::PipelineStageFlags,
                            dep: vk::DependencyFlags, m: u32, mb: *const vk::MemoryBarrier<'_>, b: u32,
                            bb: *const vk::BufferMemoryBarrier<'_>, i: u32, ib: *const vk::ImageMemoryBarrier<'_>);
    fn vkCmdBeginRendering(c: vk::CommandBuffer, info: *const vk::RenderingInfo<'_>);
    fn vkCmdEndRendering(c: vk::CommandBuffer);
    fn vkCmdBindPipeline(c: vk::CommandBuffer, point: vk::PipelineBindPoint, p: vk::Pipeline);
    fn vkCmdBindDescriptorSets(c: vk::CommandBuffer, point: vk::PipelineBindPoint, layout: vk::PipelineLayout,
                               first: u32, n: u32, sets: *const vk::DescriptorSet, d: u32, offsets: *const u32);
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

static VERT: &[u8] = include_bytes!("../shaders/quad.vert.spv");

/// The fragment shaders, by index: what `Case::shader` names.
static FRAGS: [(&[u8], &[u8]); 15] = [
    (include_bytes!("../shaders/lod2d.frag.spv"), b"lod2d"),
    (include_bytes!("../shaders/combined.frag.spv"), b"combined"),
    (include_bytes!("../shaders/array.frag.spv"), b"array"),
    (include_bytes!("../shaders/cube.frag.spv"), b"cube"),
    (include_bytes!("../shaders/cubearr.frag.spv"), b"cubearr"),
    (include_bytes!("../shaders/tex3d.frag.spv"), b"tex3d"),
    (include_bytes!("../shaders/shadow.frag.spv"), b"shadow"),
    (include_bytes!("../shaders/fetch.frag.spv"), b"fetch"),
    (include_bytes!("../shaders/size.frag.spv"), b"size"),
    (include_bytes!("../shaders/gather.frag.spv"), b"gather"),
    (include_bytes!("../shaders/grad.frag.spv"), b"grad"),
    (include_bytes!("../shaders/offset.frag.spv"), b"offset"),
    (include_bytes!("../shaders/bias.frag.spv"), b"bias"),
    (include_bytes!("../shaders/querylod.frag.spv"), b"querylod"),
    (include_bytes!("../shaders/solid.frag.spv"), b"solid"),
];
const LOD2D: usize = 0;
const COMBINED: usize = 1;
const ARRAY: usize = 2;
const CUBE: usize = 3;
const CUBEARR: usize = 4;
const TEX3D: usize = 5;
const SHADOW: usize = 6;
const FETCH: usize = 7;
const SIZE: usize = 8;
const GATHER: usize = 9;
const GRAD: usize = 10;
const OFFSET: usize = 11;
const BIAS: usize = 12;
const QUERYLOD: usize = 13;
const SOLID: usize = 14;

const RGBA8: vk::Format = vk::Format::R8G8B8A8_UNORM;

/// The palette: colour k, exact bytes.
const fn pal(k: u32) -> [u8; 4] {
    [((k * 37 + 20) & 0xff) as u8, ((255 - k * 29) & 0xff) as u8, ((k * 61 + 5) & 0xff) as u8, 255]
}

fn f(c: [u8; 4]) -> [f32; 4] {
    [c[0] as f32 / 255.0, c[1] as f32 / 255.0, c[2] as f32 / 255.0, c[3] as f32 / 255.0]
}

// ---- the plumbing ------------------------------------------------------------

struct Gpu {
    device: vk::Device,
    queue: vk::Queue,
    cmd: vk::CommandBuffer,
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

/// An image of optimal tiling, its memory bound.
#[allow(clippy::too_many_arguments)]
unsafe fn image(g: &Gpu, ty: vk::ImageType, format: vk::Format, extent: (u32, u32, u32), levels: u32, layers: u32,
                flags: vk::ImageCreateFlags, usage: vk::ImageUsageFlags, formats: &[vk::Format]) -> vk::Image {
    let null = core::ptr::null();
    let list = vk::ImageFormatListCreateInfo {
        view_format_count: formats.len() as u32, p_view_formats: formats.as_ptr(), ..Default::default()
    };
    let mut i = vk::Image::null();
    unsafe {
        check(vkCreateImage(g.device, &vk::ImageCreateInfo {
            p_next: if formats.is_empty() { null } else { &list as *const _ as *const c_void },
            flags, image_type: ty, format,
            extent: vk::Extent3D { width: extent.0, height: extent.1, depth: extent.2 },
            mip_levels: levels, array_layers: layers, samples: vk::SampleCountFlags::TYPE_1,
            tiling: vk::ImageTiling::OPTIMAL, usage, ..Default::default() }, null, &mut i), 20, b"vkCreateImage");
        let mut req = vk::MemoryRequirements::default();
        vkGetImageMemoryRequirements(g.device, i, &mut req);
        let m = memory_for(g, &req, 21);
        check(vkBindImageMemory(g.device, i, m, 0), 22, b"vkBindImageMemory");
    }
    i
}

const SAMPLED: vk::ImageUsageFlags = vk::ImageUsageFlags::from_raw(
    vk::ImageUsageFlags::SAMPLED.as_raw() | vk::ImageUsageFlags::TRANSFER_DST.as_raw()
        | vk::ImageUsageFlags::TRANSFER_SRC.as_raw());

#[allow(clippy::too_many_arguments)]
unsafe fn view(g: &Gpu, image: vk::Image, ty: vk::ImageViewType, format: vk::Format, aspect: vk::ImageAspectFlags,
               levels: (u32, u32), layers: (u32, u32), components: vk::ComponentMapping) -> vk::ImageView {
    let mut v = vk::ImageView::null();
    unsafe {
        check(vkCreateImageView(g.device, &vk::ImageViewCreateInfo {
            image, view_type: ty, format, components,
            subresource_range: vk::ImageSubresourceRange {
                aspect_mask: aspect, base_mip_level: levels.0, level_count: levels.1,
                base_array_layer: layers.0, layer_count: layers.1,
            },
            ..Default::default() }, core::ptr::null(), &mut v), 23, b"vkCreateImageView");
    }
    v
}

fn region(offset: u64, aspect: vk::ImageAspectFlags, level: u32, layers: (u32, u32), at: (i32, i32, i32),
          extent: (u32, u32, u32)) -> vk::BufferImageCopy {
    vk::BufferImageCopy {
        buffer_offset: offset, buffer_row_length: 0, buffer_image_height: 0,
        image_subresource: vk::ImageSubresourceLayers {
            aspect_mask: aspect, mip_level: level, base_array_layer: layers.0, layer_count: layers.1,
        },
        image_offset: vk::Offset3D { x: at.0, y: at.1, z: at.2 },
        image_extent: vk::Extent3D { width: extent.0, height: extent.1, depth: extent.2 },
    }
}

const COLOR: vk::ImageAspectFlags = vk::ImageAspectFlags::COLOR;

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

/// Bytes at a staging offset.
unsafe fn put(at: *mut u8, bytes: &[u8]) {
    for (i, b) in bytes.iter().enumerate() {
        unsafe { at.add(i).write_volatile(*b) };
    }
}

/// `n` texels of one colour at a staging offset.
unsafe fn fill(at: *mut u8, n: u32, c: [u8; 4]) {
    for i in 0..n as usize {
        unsafe { put(at.add(4 * i), &c) };
    }
}

fn verdict(name: &[u8], want: &[u8], got: &[u8], tol: u8) -> bool {
    let right = want.len() == got.len()
        && want.iter().zip(got).all(|(w, g)| (*w as i32 - *g as i32).abs() <= tol as i32);
    say(b"  ");
    say(name);
    say(b": want");
    for c in want {
        say(b" ");
        number(*c as u64);
    }
    say(b" got");
    for c in got {
        say(b" ");
        number(*c as u64);
    }
    say(if right { b" - ok\n" } else { b" - WRONG\n" });
    right
}

// ---- part one: what is offered ---------------------------------------------

/// Unity's default textures, as the crash log names them, and a BC1
/// texture: each shape must be offered with the levels and layers it
/// needs.
#[inline(never)]
unsafe fn queries(physical: vk::PhysicalDevice) -> bool {
    use vk::ImageCreateFlags as C;
    let usage = vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST;
    let asks: [(&[u8], vk::Format, vk::ImageType, C, u32, u32, u32); 5] = [
        (b"2D RGBA8, 3 levels (Unity id 15)", RGBA8, vk::ImageType::TYPE_2D, C::empty(), 3, 1, 1),
        (b"cube RGBA8 (Unity id 21)", RGBA8, vk::ImageType::TYPE_2D, C::CUBE_COMPATIBLE, 1, 6, 1),
        (b"3D RGBA8 4x4x16 (Unity ids 23, 29)", RGBA8, vk::ImageType::TYPE_3D, C::empty(), 1, 1, 16),
        (b"cube array RGBA8 (Unity id 25)", RGBA8, vk::ImageType::TYPE_2D, C::CUBE_COMPATIBLE, 1, 12, 1),
        (b"2D BC1, 4 levels", vk::Format::BC1_RGBA_UNORM_BLOCK, vk::ImageType::TYPE_2D, C::empty(), 4, 1, 1),
    ];
    let mut all = true;
    for (name, format, ty, flags, levels, layers, depth) in asks {
        let mut p = vk::ImageFormatProperties::default();
        let r = unsafe {
            vkGetPhysicalDeviceImageFormatProperties(physical, format, ty, vk::ImageTiling::OPTIMAL, usage, flags,
                                                     &mut p)
        };
        let right = r == vk::Result::SUCCESS && p.max_mip_levels >= levels && p.max_array_layers >= layers
            && p.max_extent.depth >= depth;
        say(b"  offered: ");
        say(name);
        say(b": result ");
        number(r.as_raw() as i64 as u64 & 0xffff_ffff);
        say(b", up to ");
        number(p.max_mip_levels as u64);
        say(b" levels, ");
        number(p.max_array_layers as u64);
        say(b" layers, depth ");
        number(p.max_extent.depth as u64);
        say(if right { b" - ok\n" } else { b" - WRONG\n" });
        all &= right;
    }
    all
}

// ---- part two: sampling ----------------------------------------------------

/// One pixel: a shader, what it samples through, its push constants,
/// and the bytes wanted (within `tol`).
struct Case {
    name: &'static [u8],
    shader: usize,
    view: vk::ImageView,
    sampler: vk::Sampler,
    pc: [f32; 8],
    want: [u8; 4],
    tol: u8,
}

unsafe fn sampler(g: &Gpu, linear: bool, anisotropy: Option<f32>, compare: Option<vk::CompareOp>) -> vk::Sampler {
    let filter = if linear { vk::Filter::LINEAR } else { vk::Filter::NEAREST };
    let mut s = vk::Sampler::null();
    unsafe {
        check(vkCreateSampler(g.device, &vk::SamplerCreateInfo {
            mag_filter: filter, min_filter: filter, mipmap_mode: vk::SamplerMipmapMode::NEAREST,
            address_mode_u: vk::SamplerAddressMode::CLAMP_TO_EDGE,
            address_mode_v: vk::SamplerAddressMode::CLAMP_TO_EDGE,
            address_mode_w: vk::SamplerAddressMode::CLAMP_TO_EDGE,
            anisotropy_enable: anisotropy.is_some() as vk::Bool32, max_anisotropy: anisotropy.unwrap_or(1.0),
            compare_enable: compare.is_some() as vk::Bool32, compare_op: compare.unwrap_or(vk::CompareOp::NEVER),
            min_lod: 0.0, max_lod: vk::LOD_CLAMP_NONE,
            ..Default::default() }, core::ptr::null(), &mut s), 24, b"vkCreateSampler");
    }
    s
}

/// BC1 blocks of one colour: endpoint 0 the colour in 5:6:5, endpoint 1
/// black, every index 0 - so every texel is endpoint 0 (four-colour mode,
/// since endpoint 0 is the larger), alpha opaque.
fn bc1(c565: u16) -> [u8; 8] {
    let c = c565.to_le_bytes();
    [c[0], c[1], 0, 0, 0, 0, 0, 0]
}

/// A BC4 block whose every texel is `red0`: endpoints red0 and red1,
/// every index 0.
fn bc4(red0: u8, red1: u8) -> [u8; 8] {
    [red0, red1, 0, 0, 0, 0, 0, 0]
}

const ID: vk::ComponentMapping = vk::ComponentMapping {
    r: vk::ComponentSwizzle::IDENTITY, g: vk::ComponentSwizzle::IDENTITY,
    b: vk::ComponentSwizzle::IDENTITY, a: vk::ComponentSwizzle::IDENTITY,
};

const DEPTH: vk::Format = vk::Format::D32_SFLOAT;

/// Builds and fills every texture, makes the cases, draws them, reads
/// them back.
#[inline(never)]
unsafe fn sampling(g: &Gpu) -> bool {
    use vk::ImageType as T;
    use vk::ImageViewType as V;
    let null = core::ptr::null();
    let none = vk::ImageCreateFlags::empty();
    let (staging, sp) = unsafe { host_buffer(g, 65536) };
    let mut regions: Vec<(vk::Image, Vec<vk::BufferImageCopy>)> = Vec::new();
    let mut at = 0u64;
    let mut take = |bytes: u64| { let o = at; at = (at + bytes).next_multiple_of(256); o };

    unsafe {
        // The mipped 2D texture: 16x16, five levels, level L colour L.
        let mip = image(g, T::TYPE_2D, RGBA8, (16, 16, 1), 5, 1, none, SAMPLED, &[]);
        let mut r = Vec::new();
        for l in 0..5u32 {
            let side = 16 >> l;
            let o = take((side * side * 4) as u64);
            fill(sp.add(o as usize), side * side, pal(l));
            r.push(region(o, COLOR, l, (0, 1), (0, 0, 0), (side, side, 1)));
        }
        regions.push((mip, r));
        // The 2D array: 8x8, two levels, four layers; level l layer L is
        // colour 30 + 4l + L - one region a level, every layer in it.
        let arr = image(g, T::TYPE_2D, RGBA8, (8, 8, 1), 2, 4, none, SAMPLED, &[]);
        let mut r = Vec::new();
        for l in 0..2u32 {
            let side = 8 >> l;
            let o = take((side * side * 4 * 4) as u64);
            for layer in 0..4 {
                fill(sp.add((o + (layer * side * side * 4) as u64) as usize), side * side, pal(30 + 4 * l + layer));
            }
            r.push(region(o, COLOR, l, (0, 4), (0, 0, 0), (side, side, 1)));
        }
        regions.push((arr, r));
        // The cube: 4x4, face f colour 10 + f, one region of six layers.
        let cube = image(g, T::TYPE_2D, RGBA8, (4, 4, 1), 1, 6, vk::ImageCreateFlags::CUBE_COMPATIBLE, SAMPLED, &[]);
        let o = take(6 * 16 * 4);
        for face in 0..6 {
            fill(sp.add((o + face * 64) as usize), 16, pal(10 + face as u32));
        }
        // One texel of +Z its own: (3, 1), where the direction (3, 1, 4)
        // lands once divided by its largest component - and (3, 0) if it
        // were not.
        put(sp.add((o + 4 * 64 + (4 + 3) * 4) as usize), &pal(16));
        regions.push((cube, alloc::vec![region(o, COLOR, 0, (0, 6), (0, 0, 0), (4, 4, 1))]));
        // The cube array: two cubes of 2x2, layer L colour 40 + L.
        let cubes = image(g, T::TYPE_2D, RGBA8, (2, 2, 1), 1, 12, vk::ImageCreateFlags::CUBE_COMPATIBLE, SAMPLED, &[]);
        let o = take(12 * 4 * 4);
        for layer in 0..12 {
            fill(sp.add((o + layer * 16) as usize), 4, pal(40 + layer as u32));
        }
        regions.push((cubes, alloc::vec![region(o, COLOR, 0, (0, 12), (0, 0, 0), (2, 2, 1))]));
        // The 3D texture: 4x4x4, slice z colour 20 + z, one region.
        let vol = image(g, T::TYPE_3D, RGBA8, (4, 4, 4), 1, 1, none, SAMPLED, &[]);
        let o = take(4 * 16 * 4);
        for z in 0..4 {
            fill(sp.add((o + z * 64) as usize), 16, pal(20 + z as u32));
        }
        regions.push((vol, alloc::vec![region(o, COLOR, 0, (0, 1), (0, 0, 0), (4, 4, 4))]));
        // The gather texture: 2x2, red 10 20 / 30 40.
        let gat = image(g, T::TYPE_2D, RGBA8, (2, 2, 1), 1, 1, none, SAMPLED, &[]);
        let o = take(16);
        for (k, red) in [10u8, 20, 30, 40].iter().enumerate() {
            put(sp.add(o as usize + 4 * k), &[*red, 0, 0, 255]);
        }
        regions.push((gat, alloc::vec![region(o, COLOR, 0, (0, 1), (0, 0, 0), (2, 2, 1))]));
        // The columns texture: 4x4, column c colour 50 + c.
        let cols = image(g, T::TYPE_2D, RGBA8, (4, 4, 1), 1, 1, none, SAMPLED, &[]);
        let o = take(64);
        for y in 0..4 {
            for x in 0..4u32 {
                put(sp.add(o as usize + 16 * y + 4 * x as usize), &pal(50 + x));
            }
        }
        regions.push((cols, alloc::vec![region(o, COLOR, 0, (0, 1), (0, 0, 0), (4, 4, 1))]));
        // BC1: 8x8, two levels - level 0 four blocks red, green, blue,
        // white; level 1 one yellow block.
        let bc1i = image(g, T::TYPE_2D, vk::Format::BC1_RGBA_UNORM_BLOCK, (8, 8, 1), 2, 1, none, SAMPLED, &[]);
        let o0 = take(32);
        for (k, c) in [0xf800u16, 0x07e0, 0x001f, 0xffff].iter().enumerate() {
            put(sp.add(o0 as usize + 8 * k), &bc1(*c));
        }
        let o1 = take(8);
        put(sp.add(o1 as usize), &bc1(0xffe0));
        regions.push((bc1i, alloc::vec![region(o0, COLOR, 0, (0, 1), (0, 0, 0), (8, 8, 1)),
                                        region(o1, COLOR, 1, (0, 1), (0, 0, 0), (4, 4, 1))]));
        // BC4: one block of red 200.
        let bc4i = image(g, T::TYPE_2D, vk::Format::BC4_UNORM_BLOCK, (4, 4, 1), 1, 1, none, SAMPLED, &[]);
        let o = take(8);
        put(sp.add(o as usize), &bc4(200, 100));
        regions.push((bc4i, alloc::vec![region(o, COLOR, 0, (0, 1), (0, 0, 0), (4, 4, 1))]));
        // A mutable-format 1x1 UNORM image, seen as sRGB and swizzled.
        let mutable = image(g, T::TYPE_2D, RGBA8, (1, 1, 1), 1, 1, vk::ImageCreateFlags::MUTABLE_FORMAT, SAMPLED,
                            &[RGBA8, vk::Format::R8G8B8A8_SRGB]);
        let o = take(4);
        put(sp.add(o as usize), &[128, 64, 255, 128]);
        regions.push((mutable, alloc::vec![region(o, COLOR, 0, (0, 1), (0, 0, 0), (1, 1, 1))]));
        // A depth image of two layers, cleared to 0.25 and 0.5.
        let depth = image(g, T::TYPE_2D, DEPTH, (4, 4, 1), 1, 2, none,
                          SAMPLED | vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT, &[]);

        begin(g);
        for (img, r) in &regions {
            vkCmdCopyBufferToImage(g.cmd, staging, *img, vk::ImageLayout::TRANSFER_DST_OPTIMAL, r.len() as u32,
                                   r.as_ptr());
        }
        let d = vk::ImageAspectFlags::DEPTH;
        vkCmdClearDepthStencilImage(g.cmd, depth, vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                                    &vk::ClearDepthStencilValue { depth: 0.25, stencil: 0 }, 1,
                                    &range(d, (0, 1), (0, 1)));
        vkCmdClearDepthStencilImage(g.cmd, depth, vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                                    &vk::ClearDepthStencilValue { depth: 0.5, stencil: 0 }, 1,
                                    &range(d, (0, 1), (1, 1)));
        barrier(g);
        submit(g);
        say(b"  textures made and filled: mipped 2D, 2D array, cube, cube array, 3D, BC1, BC4, depth\n");

        // ---- views, samplers, the cases -------------------------------
        let nearest = sampler(g, false, None, None);
        let aniso = sampler(g, true, Some(16.0), None);
        let shadow = sampler(g, false, None, Some(vk::CompareOp::LESS));
        let all = vk::REMAINING_MIP_LEVELS;
        let v_mip = view(g, mip, V::TYPE_2D, RGBA8, COLOR, (0, all), (0, 1), ID);
        let v_mip23 = view(g, mip, V::TYPE_2D, RGBA8, COLOR, (2, 2), (0, 1), ID);
        let v_arr = view(g, arr, V::TYPE_2D_ARRAY, RGBA8, COLOR, (0, all), (0, 4), ID);
        let v_arr23 = view(g, arr, V::TYPE_2D_ARRAY, RGBA8, COLOR, (0, all), (2, 2), ID);
        let v_cube = view(g, cube, V::CUBE, RGBA8, COLOR, (0, 1), (0, 6), ID);
        let v_cubes = view(g, cubes, V::CUBE_ARRAY, RGBA8, COLOR, (0, 1), (0, 12), ID);
        let v_vol = view(g, vol, V::TYPE_3D, RGBA8, COLOR, (0, 1), (0, 1), ID);
        let v_gat = view(g, gat, V::TYPE_2D, RGBA8, COLOR, (0, 1), (0, 1), ID);
        let v_cols = view(g, cols, V::TYPE_2D, RGBA8, COLOR, (0, 1), (0, 1), ID);
        let v_bc1 = view(g, bc1i, V::TYPE_2D, vk::Format::BC1_RGBA_UNORM_BLOCK, COLOR, (0, all), (0, 1), ID);
        let v_bc4 = view(g, bc4i, V::TYPE_2D, vk::Format::BC4_UNORM_BLOCK, COLOR, (0, 1), (0, 1), ID);
        let v_srgb = view(g, mutable, V::TYPE_2D, vk::Format::R8G8B8A8_SRGB, COLOR, (0, 1), (0, 1), ID);
        use vk::ComponentSwizzle as S;
        let v_swiz = view(g, mutable, V::TYPE_2D, RGBA8, COLOR, (0, 1), (0, 1),
                          vk::ComponentMapping { r: S::B, g: S::R, b: S::ONE, a: S::ZERO });
        let v_depth0 = view(g, depth, V::TYPE_2D, DEPTH, d, (0, 1), (0, 1), ID);
        let v_depth1 = view(g, depth, V::TYPE_2D, DEPTH, d, (0, 1), (1, 1), ID);

        let red = [255, 0, 0, 255];
        let green = [0, 255, 0, 255];
        let c = |name: &'static [u8], shader: usize, view: vk::ImageView, sampler: vk::Sampler, pc: [f32; 8],
                 want: [u8; 4]| Case { name, shader, view, sampler, pc, want, tol: 0 };
        let p = |a: [f32; 4]| [a[0], a[1], a[2], a[3], 0.0, 0.0, 0.0, 0.0];
        let cases: Vec<Case> = alloc::vec![
            c(b"2D level 0", LOD2D, v_mip, nearest, p([0.5, 0.5, 0.0, 0.0]), pal(0)),
            c(b"2D level 2", LOD2D, v_mip, nearest, p([0.5, 0.5, 2.0, 0.0]), pal(2)),
            c(b"2D level 4 (1x1)", LOD2D, v_mip, nearest, p([0.5, 0.5, 4.0, 0.0]), pal(4)),
            c(b"2D level 3 through a combined image-sampler", COMBINED, v_mip, nearest, p([0.5, 0.5, 3.0, 0.0]), pal(3)),
            c(b"2D view of levels 2-3, its level 1", LOD2D, v_mip23, nearest, p([0.5, 0.5, 1.0, 0.0]), pal(3)),
            c(b"textureGrad, two texels a pixel: level 1", GRAD, v_mip, nearest, p([0.5, 0.5, 2.0 / 16.0, 0.0]), pal(1)),
            c(b"implicit LOD 0 with bias 2: level 2", BIAS, v_mip, nearest, p([1.0 / 16.0, 1.0 / 16.0, 2.0, 0.0]), pal(2)),
            c(b"implicit LOD 0, anisotropic x16 linear: level 0", BIAS, v_mip, aniso, p([1.0 / 16.0, 1.0 / 16.0, 0.0, 0.0]),
              pal(0)),
            Case { tol: 2, ..c(b"textureQueryLod, four texels a pixel: 2 and 2, over five", QUERYLOD, v_mip, nearest,
                               p([4.0 / 16.0, 4.0 / 16.0, 0.0, 0.0]), [102, 102, 0, 255]) },
            c(b"2D array layer 2 level 0", ARRAY, v_arr, nearest, p([0.5, 0.5, 0.0, 2.0]), pal(32)),
            c(b"2D array layer 3 level 1", ARRAY, v_arr, nearest, p([0.5, 0.5, 1.0, 3.0]), pal(37)),
            c(b"2D array view of layers 2-3, its layer 1", ARRAY, v_arr23, nearest, p([0.5, 0.5, 0.0, 1.0]), pal(33)),
            c(b"texelFetch layer 1 level 1 texel (1, 2)", FETCH, v_arr, nearest,
              [0.0, 0.0, 0.0, 0.0, 1.0, 2.0, 1.0, 1.0], pal(35)),
            c(b"textureSize at level 1, textureQueryLevels", SIZE, v_arr, nearest, p([0.0, 0.0, 1.0, 0.0]), [4, 4, 4, 2]),
            c(b"cube +X", CUBE, v_cube, nearest, p([1.0, 0.0, 0.0, 0.0]), pal(10)),
            c(b"cube -X", CUBE, v_cube, nearest, p([-1.0, 0.0, 0.0, 0.0]), pal(11)),
            c(b"cube +Y", CUBE, v_cube, nearest, p([0.0, 1.0, 0.0, 0.0]), pal(12)),
            c(b"cube -Y", CUBE, v_cube, nearest, p([0.0, -1.0, 0.0, 0.0]), pal(13)),
            c(b"cube +Z", CUBE, v_cube, nearest, p([0.0, 0.0, 1.0, 0.0]), pal(14)),
            c(b"cube -Z", CUBE, v_cube, nearest, p([0.0, 0.0, -1.0, 0.0]), pal(15)),
            c(b"cube +Z direction (3, 1, 4), not unit: texel (3, 1)", CUBE, v_cube, nearest, p([3.0, 1.0, 4.0, 0.0]),
              pal(16)),
            c(b"cube array, cube 1 -Y (layer 9)", CUBEARR, v_cubes, nearest,
              [0.0, -1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0], pal(49)),
            c(b"3D slice 0", TEX3D, v_vol, nearest, p([0.5, 0.5, 0.125, 0.0]), pal(20)),
            c(b"3D slice 2", TEX3D, v_vol, nearest, p([0.5, 0.5, 0.625, 0.0]), pal(22)),
            c(b"depth layer 1 (0.5) LESS reference 0.25: passes (red)", SHADOW, v_depth1, shadow,
              p([0.5, 0.5, 0.25, 0.0]), red),
            c(b"depth layer 1 (0.5) LESS reference 0.75: fails (green)", SHADOW, v_depth1, shadow,
              p([0.5, 0.5, 0.75, 0.0]), green),
            c(b"depth layer 0 (0.25) LESS reference 0.5: fails (green)", SHADOW, v_depth0, shadow,
              p([0.5, 0.5, 0.5, 0.0]), green),
            c(b"textureGather red: (0,1) (1,1) (1,0) (0,0)", GATHER, v_gat, nearest, p([0.5, 0.5, 0.0, 0.0]),
              [30, 40, 20, 10]),
            c(b"textureLodOffset +1 from column 1: column 2", OFFSET, v_cols, nearest, p([1.5 / 4.0, 0.5, 0.0, 0.0]),
              pal(52)),
            c(b"BC1 block (1, 0): green", LOD2D, v_bc1, nearest, p([5.5 / 8.0, 1.5 / 8.0, 0.0, 0.0]), [0, 255, 0, 255]),
            c(b"BC1 block (0, 1): blue", LOD2D, v_bc1, nearest, p([1.5 / 8.0, 5.5 / 8.0, 0.0, 0.0]), [0, 0, 255, 255]),
            c(b"BC1 level 1: yellow", LOD2D, v_bc1, nearest, p([0.5, 0.5, 1.0, 0.0]), [255, 255, 0, 255]),
            c(b"BC4: red 200", LOD2D, v_bc4, nearest, p([0.5, 0.5, 0.0, 0.0]), [200, 0, 0, 255]),
            Case { tol: 1, ..c(b"sRGB view of UNORM (128, 64, 255, 128)", LOD2D, v_srgb, nearest,
                               p([0.5, 0.5, 0.0, 0.0]), [55, 13, 255, 128]) },
            c(b"view swizzled (B, R, ONE, ZERO)", LOD2D, v_swiz, nearest, p([0.5, 0.5, 0.0, 0.0]), [255, 128, 255, 0]),
        ];
        let n = cases.len() as u32;

        // ---- the pipelines ---------------------------------------------
        let set_bindings = [
            vk::DescriptorSetLayoutBinding { binding: 0, descriptor_type: vk::DescriptorType::SAMPLED_IMAGE,
                descriptor_count: 1, stage_flags: vk::ShaderStageFlags::FRAGMENT, ..Default::default() },
            vk::DescriptorSetLayoutBinding { binding: 1, descriptor_type: vk::DescriptorType::SAMPLER,
                descriptor_count: 1, stage_flags: vk::ShaderStageFlags::FRAGMENT, ..Default::default() },
            vk::DescriptorSetLayoutBinding { binding: 2, descriptor_type: vk::DescriptorType::COMBINED_IMAGE_SAMPLER,
                descriptor_count: 1, stage_flags: vk::ShaderStageFlags::FRAGMENT, ..Default::default() },
        ];
        let mut set_layout = vk::DescriptorSetLayout::null();
        check(vkCreateDescriptorSetLayout(g.device, &vk::DescriptorSetLayoutCreateInfo {
            binding_count: 3, p_bindings: set_bindings.as_ptr(), ..Default::default() }, null, &mut set_layout),
              40, b"vkCreateDescriptorSetLayout");
        let push = vk::PushConstantRange { stage_flags: vk::ShaderStageFlags::FRAGMENT, offset: 0, size: 32 };
        let mut layout = vk::PipelineLayout::null();
        check(vkCreatePipelineLayout(g.device, &vk::PipelineLayoutCreateInfo {
            set_layout_count: 1, p_set_layouts: &set_layout, push_constant_range_count: 1,
            p_push_constant_ranges: &push, ..Default::default() }, null, &mut layout), 41, b"vkCreatePipelineLayout");
        let pipelines = pipelines(g, layout, &(0..SOLID).collect::<Vec<_>>());

        // ---- the sets --------------------------------------------------
        let sizes = [
            vk::DescriptorPoolSize { ty: vk::DescriptorType::SAMPLED_IMAGE, descriptor_count: n },
            vk::DescriptorPoolSize { ty: vk::DescriptorType::SAMPLER, descriptor_count: n },
            vk::DescriptorPoolSize { ty: vk::DescriptorType::COMBINED_IMAGE_SAMPLER, descriptor_count: n },
        ];
        let mut pool = vk::DescriptorPool::null();
        check(vkCreateDescriptorPool(g.device, &vk::DescriptorPoolCreateInfo {
            max_sets: n, pool_size_count: 3, p_pool_sizes: sizes.as_ptr(), ..Default::default() }, null, &mut pool),
              42, b"vkCreateDescriptorPool");
        let layouts: Vec<vk::DescriptorSetLayout> = (0..n).map(|_| set_layout).collect();
        let mut sets: Vec<vk::DescriptorSet> = (0..n).map(|_| vk::DescriptorSet::null()).collect();
        check(vkAllocateDescriptorSets(g.device, &vk::DescriptorSetAllocateInfo {
            descriptor_pool: pool, descriptor_set_count: n, p_set_layouts: layouts.as_ptr(), ..Default::default() },
                                       sets.as_mut_ptr()), 43, b"vkAllocateDescriptorSets");
        for (k, case) in cases.iter().enumerate() {
            let image = vk::DescriptorImageInfo {
                sampler: case.sampler, image_view: case.view, image_layout: vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
            };
            let writes = [vk::DescriptorType::SAMPLED_IMAGE, vk::DescriptorType::SAMPLER,
                          vk::DescriptorType::COMBINED_IMAGE_SAMPLER].map(|ty| vk::WriteDescriptorSet {
                dst_set: sets[k], dst_binding: match ty {
                    vk::DescriptorType::SAMPLED_IMAGE => 0, vk::DescriptorType::SAMPLER => 1, _ => 2 },
                descriptor_count: 1, descriptor_type: ty, p_image_info: &image, ..Default::default()
            });
            vkUpdateDescriptorSets(g.device, 3, writes.as_ptr(), 0, core::ptr::null());
        }

        // ---- the target, one pixel a case -------------------------------
        let mut target = vk::Image::null();
        check(vkCreateImage(g.device, &vk::ImageCreateInfo {
            image_type: T::TYPE_2D, format: RGBA8, extent: vk::Extent3D { width: n, height: 1, depth: 1 },
            mip_levels: 1, array_layers: 1, samples: vk::SampleCountFlags::TYPE_1, tiling: vk::ImageTiling::LINEAR,
            usage: vk::ImageUsageFlags::COLOR_ATTACHMENT, ..Default::default() }, null, &mut target),
              44, b"vkCreateImage (target)");
        let mut req = vk::MemoryRequirements::default();
        vkGetImageMemoryRequirements(g.device, target, &mut req);
        let tmem = memory_for(g, &req, 45);
        check(vkBindImageMemory(g.device, target, tmem, 0), 46, b"vkBindImageMemory (target)");
        let mut tl = vk::SubresourceLayout::default();
        vkGetImageSubresourceLayout(g.device, target, &vk::ImageSubresource {
            aspect_mask: COLOR, mip_level: 0, array_layer: 0 }, &mut tl);
        let mut tp: *mut c_void = core::ptr::null_mut();
        check(vkMapMemory(g.device, tmem, 0, req.size, vk::MemoryMapFlags::empty(), &mut tp), 47,
              b"vkMapMemory (target)");
        let tview = view(g, target, V::TYPE_2D, RGBA8, COLOR, (0, 1), (0, 1), ID);

        begin(g);
        let attachment = vk::RenderingAttachmentInfo {
            image_view: tview, image_layout: vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
            load_op: vk::AttachmentLoadOp::CLEAR, store_op: vk::AttachmentStoreOp::STORE,
            clear_value: vk::ClearValue { color: vk::ClearColorValue { float32: [0.0, 0.0, 0.0, 0.0] } },
            ..Default::default()
        };
        let whole = vk::Rect2D { offset: vk::Offset2D { x: 0, y: 0 }, extent: vk::Extent2D { width: n, height: 1 } };
        vkCmdBeginRendering(g.cmd, &vk::RenderingInfo {
            render_area: whole, layer_count: 1, color_attachment_count: 1, p_color_attachments: &attachment,
            ..Default::default()
        });
        for (k, case) in cases.iter().enumerate() {
            let Some(p) = pipelines[case.shader] else { continue };
            vkCmdBindPipeline(g.cmd, vk::PipelineBindPoint::GRAPHICS, p);
            vkCmdBindDescriptorSets(g.cmd, vk::PipelineBindPoint::GRAPHICS, layout, 0, 1, &sets[k], 0, core::ptr::null());
            vkCmdPushConstants(g.cmd, layout, vk::ShaderStageFlags::FRAGMENT, 0, 32, case.pc.as_ptr() as *const c_void);
            vkCmdSetViewport(g.cmd, 0, 1, &vk::Viewport {
                x: k as f32, y: 0.0, width: 1.0, height: 1.0, min_depth: 0.0, max_depth: 1.0 });
            vkCmdSetScissor(g.cmd, 0, 1, &vk::Rect2D {
                offset: vk::Offset2D { x: k as i32, y: 0 }, extent: vk::Extent2D { width: 1, height: 1 } });
            vkCmdDraw(g.cmd, 3, 1, 0, 0);
        }
        vkCmdEndRendering(g.cmd);
        submit(g);

        let mut right = true;
        for (k, case) in cases.iter().enumerate() {
            let px = (tp as *const u8).add(tl.offset as usize + 4 * k);
            let got = [px.read_volatile(), px.add(1).read_volatile(), px.add(2).read_volatile(),
                       px.add(3).read_volatile()];
            if pipelines[case.shader].is_none() {
                say(b"  ");
                say(case.name);
                say(b": WRONG - its shader (");
                say(FRAGS[case.shader].1);
                say(b") did not make a pipeline\n");
                right = false;
                continue;
            }
            right &= verdict(case.name, &case.want, &got, case.tol);
        }
        right
    }
}

/// A pipeline for each fragment shader `which` names, over the
/// full-target triangle, drawing one R8G8B8A8 target - by shader index;
/// None where the shader was not asked for or was refused (the driver's
/// log says why), so one case's failure does not stop the rest.
#[inline(never)]
unsafe fn pipelines(g: &Gpu, layout: vk::PipelineLayout, which: &[usize]) -> Vec<Option<vk::Pipeline>> {
    let null = core::ptr::null();
    let vcode = words(VERT);
    let mut vmod = vk::ShaderModule::null();
    unsafe {
        check(vkCreateShaderModule(g.device, &vk::ShaderModuleCreateInfo {
            code_size: VERT.len(), p_code: vcode.as_ptr(), ..Default::default() }, null, &mut vmod),
              48, b"vkCreateShaderModule (vertex)");
    }
    let vertex_input = vk::PipelineVertexInputStateCreateInfo::default();
    let assembly = vk::PipelineInputAssemblyStateCreateInfo {
        topology: vk::PrimitiveTopology::TRIANGLE_LIST, ..Default::default()
    };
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
    let dynamic = [vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR];
    let dynamic_state = vk::PipelineDynamicStateCreateInfo {
        dynamic_state_count: 2, p_dynamic_states: dynamic.as_ptr(), ..Default::default()
    };
    let colour = RGBA8;
    let mut out = Vec::new();
    for (k, (code, name)) in FRAGS.iter().enumerate() {
        if !which.contains(&k) {
            out.push(None);
            continue;
        }
        let fcode = words(code);
        let mut fmod = vk::ShaderModule::null();
        unsafe {
            check(vkCreateShaderModule(g.device, &vk::ShaderModuleCreateInfo {
                code_size: code.len(), p_code: fcode.as_ptr(), ..Default::default() }, null, &mut fmod),
                  49, b"vkCreateShaderModule (fragment)");
        }
        let stages = [
            vk::PipelineShaderStageCreateInfo {
                stage: vk::ShaderStageFlags::VERTEX, module: vmod, p_name: c"main".as_ptr(), ..Default::default()
            },
            vk::PipelineShaderStageCreateInfo {
                stage: vk::ShaderStageFlags::FRAGMENT, module: fmod, p_name: c"main".as_ptr(), ..Default::default()
            },
        ];
        let mut rendering = vk::PipelineRenderingCreateInfo {
            color_attachment_count: 1, p_color_attachment_formats: &colour, ..Default::default()
        };
        let info = vk::GraphicsPipelineCreateInfo {
            p_next: &mut rendering as *mut _ as *const c_void,
            stage_count: 2, p_stages: stages.as_ptr(),
            p_vertex_input_state: &vertex_input, p_input_assembly_state: &assembly,
            p_viewport_state: &viewport_state, p_rasterization_state: &raster,
            p_multisample_state: &multisample, p_color_blend_state: &blend,
            p_dynamic_state: &dynamic_state, layout,
            ..Default::default()
        };
        let mut p = vk::Pipeline::null();
        let r = unsafe { vkCreateGraphicsPipelines(g.device, vk::PipelineCache::null(), 1, &info, null, &mut p) };
        if r != vk::Result::SUCCESS {
            say(b"  WRONG: the ");
            say(name);
            say(b" shader made no pipeline - result ");
            number(r.as_raw() as i64 as u64 & 0xffff_ffff);
            say(b"\n");
            out.push(None);
        } else {
            out.push(Some(p));
        }
    }
    out
}

// ---- part three: drawing into and copying out of subresources --------------

/// Texel (x, y) of a tightly packed RGBA8 readback of width `w`.
unsafe fn texel(at: *const u8, w: u32, x: u32, y: u32) -> [u8; 4] {
    let p = unsafe { at.add(((y * w + x) * 4) as usize) };
    unsafe { [p.read_volatile(), p.add(1).read_volatile(), p.add(2).read_volatile(), p.add(3).read_volatile()] }
}

#[inline(never)]
unsafe fn drawing(g: &Gpu) -> bool {
    use vk::ImageType as T;
    use vk::ImageViewType as V;
    let null = core::ptr::null();
    let rt = vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::TRANSFER_SRC | vk::ImageUsageFlags::TRANSFER_DST;
    let mut right = true;
    unsafe {
        let (rb, rp) = host_buffer(g, 65536);
        let push = vk::PushConstantRange { stage_flags: vk::ShaderStageFlags::FRAGMENT, offset: 0, size: 32 };
        let mut layout = vk::PipelineLayout::null();
        check(vkCreatePipelineLayout(g.device, &vk::PipelineLayoutCreateInfo {
            push_constant_range_count: 1, p_push_constant_ranges: &push, ..Default::default() }, null, &mut layout),
              50, b"vkCreatePipelineLayout (solid)");
        let solid = pipelines(g, layout, &[SOLID])[SOLID];
        let Some(solid) = solid else {
            say(b"  WRONG: the solid-colour shader made no pipeline\n");
            return false;
        };
        let clear = |c: [u8; 4]| vk::ClearColorValue { float32: f(c) };

        // An arrayed, mipped image: everything cleared to 60, level 2
        // layer 0 to 61, then a pass into level 1 layer 1 cleared to 62
        // with its left half drawn 63.
        let img = image(g, T::TYPE_2D, RGBA8, (16, 16, 1), 3, 2, vk::ImageCreateFlags::empty(), rt, &[]);
        // A 3D image made 2D_ARRAY_COMPATIBLE, cleared to 64, slice 2
        // drawn into, cleared by its pass to 65.
        let vol = image(g, T::TYPE_3D, RGBA8, (8, 8, 4), 1, 1, vk::ImageCreateFlags::TYPE_2D_ARRAY_COMPATIBLE, rt, &[]);
        // A 3D image like Unity's 4x4x16, its tiles sixteen slices deep:
        // cleared to 66, slice 5 written 67 by a copy.
        let deep = image(g, T::TYPE_3D, RGBA8, (4, 4, 16), 1, 1, vk::ImageCreateFlags::empty(), rt, &[]);
        // The mipped texture's level 2 copied into an image of its own.
        let copy_src = image(g, T::TYPE_2D, RGBA8, (16, 16, 1), 3, 1, vk::ImageCreateFlags::empty(), rt, &[]);
        let copy_dst = image(g, T::TYPE_2D, RGBA8, (4, 4, 1), 1, 1, vk::ImageCreateFlags::empty(), rt, &[]);
        // A BC1 image written and read back block for block.
        let bc = image(g, T::TYPE_2D, vk::Format::BC1_RGBA_UNORM_BLOCK, (8, 8, 1), 1, 1, vk::ImageCreateFlags::empty(),
                       SAMPLED, &[]);
        // A depth image of two layers cleared to 0.25 and 0.5.
        let depth = image(g, T::TYPE_2D, DEPTH, (4, 4, 1), 1, 2, vk::ImageCreateFlags::empty(),
                          SAMPLED | vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT, &[]);

        // Staging, past where the readbacks go.
        let src = 32768u64;
        fill(rp.add(src as usize), 16, pal(67));
        let bc_bytes: Vec<u8> = (0..32).map(|k| (k * 7 + 3) as u8).collect();
        put(rp.add(src as usize + 256), &bc_bytes);
        fill(rp.add(src as usize + 512), 4, pal(68));

        begin(g);
        let td = vk::ImageLayout::TRANSFER_DST_OPTIMAL;
        vkCmdClearColorImage(g.cmd, img, td, &clear(pal(60)), 1, &range(COLOR, (0, 3), (0, 2)));
        vkCmdClearColorImage(g.cmd, img, td, &clear(pal(61)), 1, &range(COLOR, (2, 1), (0, 1)));
        vkCmdClearColorImage(g.cmd, vol, td, &clear(pal(64)), 1, &range(COLOR, (0, 1), (0, 1)));
        vkCmdClearColorImage(g.cmd, deep, td, &clear(pal(66)), 1, &range(COLOR, (0, 1), (0, 1)));
        for l in 0..3u32 {
            vkCmdClearColorImage(g.cmd, copy_src, td, &clear(pal(70 + l)), 1, &range(COLOR, (l, 1), (0, 1)));
        }
        let d = vk::ImageAspectFlags::DEPTH;
        vkCmdClearDepthStencilImage(g.cmd, depth, td, &vk::ClearDepthStencilValue { depth: 0.25, stencil: 0 }, 1,
                                    &range(d, (0, 1), (0, 1)));
        vkCmdClearDepthStencilImage(g.cmd, depth, td, &vk::ClearDepthStencilValue { depth: 0.5, stencil: 0 }, 1,
                                    &range(d, (0, 1), (1, 1)));
        barrier(g);
        let r = region(src, COLOR, 0, (0, 1), (0, 0, 5), (4, 4, 1));
        vkCmdCopyBufferToImage(g.cmd, rb, deep, td, 1, &r);
        let r = region(src + 256, COLOR, 0, (0, 1), (0, 0, 0), (8, 8, 1));
        vkCmdCopyBufferToImage(g.cmd, rb, bc, td, 1, &r);
        let ic = vk::ImageCopy {
            src_subresource: vk::ImageSubresourceLayers { aspect_mask: COLOR, mip_level: 2, base_array_layer: 0, layer_count: 1 },
            src_offset: vk::Offset3D::default(),
            dst_subresource: vk::ImageSubresourceLayers { aspect_mask: COLOR, mip_level: 0, base_array_layer: 0, layer_count: 1 },
            dst_offset: vk::Offset3D::default(), extent: vk::Extent3D { width: 4, height: 4, depth: 1 },
        };
        vkCmdCopyImage(g.cmd, copy_src, vk::ImageLayout::TRANSFER_SRC_OPTIMAL, copy_dst, td, 1, &ic);
        barrier(g);

        // The passes.
        for (image_view, w, h, c, half) in [
            (view(g, img, V::TYPE_2D, RGBA8, COLOR, (1, 1), (1, 1), ID), 8u32, 8u32, pal(62), Some(pal(63))),
            (view(g, vol, V::TYPE_2D, RGBA8, COLOR, (0, 1), (2, 1), ID), 8, 8, pal(65), None),
        ] {
            let attachment = vk::RenderingAttachmentInfo {
                image_view, image_layout: vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
                load_op: vk::AttachmentLoadOp::CLEAR, store_op: vk::AttachmentStoreOp::STORE,
                clear_value: vk::ClearValue { color: clear(c) }, ..Default::default()
            };
            let area = vk::Rect2D { offset: vk::Offset2D::default(), extent: vk::Extent2D { width: w, height: h } };
            vkCmdBeginRendering(g.cmd, &vk::RenderingInfo {
                render_area: area, layer_count: 1, color_attachment_count: 1, p_color_attachments: &attachment,
                ..Default::default()
            });
            if let Some(colour) = half {
                vkCmdBindPipeline(g.cmd, vk::PipelineBindPoint::GRAPHICS, solid);
                let pc = [f(colour)[0], f(colour)[1], f(colour)[2], f(colour)[3], 0.0, 0.0, 0.0, 0.0];
                vkCmdPushConstants(g.cmd, layout, vk::ShaderStageFlags::FRAGMENT, 0, 32, pc.as_ptr() as *const c_void);
                vkCmdSetViewport(g.cmd, 0, 1, &vk::Viewport {
                    x: 0.0, y: 0.0, width: (w / 2) as f32, height: h as f32, min_depth: 0.0, max_depth: 1.0 });
                vkCmdSetScissor(g.cmd, 0, 1, &vk::Rect2D {
                    offset: vk::Offset2D::default(), extent: vk::Extent2D { width: w / 2, height: h } });
                vkCmdDraw(g.cmd, 3, 1, 0, 0);
            }
            vkCmdEndRendering(g.cmd);
        }
        barrier(g);

        // The readbacks: (what, image, aspect, level, layer, z, extent,
        // buffer offset).
        let ts = vk::ImageLayout::TRANSFER_SRC_OPTIMAL;
        let reads: Vec<(&[u8], vk::Image, vk::ImageAspectFlags, u32, u32, i32, (u32, u32), u64)> = alloc::vec![
            (b"level 1 layer 1", img, COLOR, 1, 1, 0, (8, 8), 0),
            (b"level 1 layer 0", img, COLOR, 1, 0, 0, (8, 8), 512),
            (b"level 2 layer 0", img, COLOR, 2, 0, 0, (4, 4), 1024),
            (b"level 0 layer 1", img, COLOR, 0, 1, 0, (16, 16), 2048),
            (b"level 2 layer 1", img, COLOR, 2, 1, 0, (4, 4), 3072),
            (b"3D slice 2", vol, COLOR, 0, 0, 2, (8, 8), 4096),
            (b"3D slice 1", vol, COLOR, 0, 0, 1, (8, 8), 4352),
            (b"deep 3D slice 5", deep, COLOR, 0, 0, 5, (4, 4), 4608),
            (b"deep 3D slice 6", deep, COLOR, 0, 0, 6, (4, 4), 4672),
            (b"BC1 level 0", bc, COLOR, 0, 0, 0, (8, 8), 4736),
            (b"image copy of level 2", copy_dst, COLOR, 0, 0, 0, (4, 4), 4800),
            (b"depth layers 0 and 1", depth, d, 0, 0, 0, (4, 4), 4864),
        ];
        for (_, image, aspect, level, layer, z, (w, h), offset) in reads {
            let layers = if aspect == d { 2 } else { 1 };
            let r = region(offset, aspect, level, (layer, layers), (0, 0, z), (w, h, 1));
            vkCmdCopyImageToBuffer(g.cmd, image, ts, rb, 1, &r);
        }
        submit(g);

        let at = |o: u64| rp.add(o as usize) as *const u8;
        right &= verdict(b"pass into level 1 layer 1: left half drawn", &pal(63), &texel(at(0), 8, 1, 4), 0);
        right &= verdict(b"pass into level 1 layer 1: right half its clear", &pal(62), &texel(at(0), 8, 6, 4), 0);
        right &= verdict(b"level 1 layer 0 untouched by the pass", &pal(60), &texel(at(512), 8, 3, 3), 0);
        right &= verdict(b"level 2 layer 0 cleared alone", &pal(61), &texel(at(1024), 4, 1, 1), 0);
        right &= verdict(b"level 0 layer 1 untouched", &pal(60), &texel(at(2048), 16, 8, 8), 0);
        right &= verdict(b"level 2 layer 1 untouched by layer 0's clear", &pal(60), &texel(at(3072), 4, 2, 2), 0);
        right &= verdict(b"3D (2D-array compatible) slice 2 drawn into", &pal(65), &texel(at(4096), 8, 5, 5), 0);
        right &= verdict(b"3D slice 1 untouched", &pal(64), &texel(at(4352), 8, 5, 5), 0);
        right &= verdict(b"3D, 16-slice tiles: slice 5 copied in", &pal(67), &texel(at(4608), 4, 2, 3), 0);
        right &= verdict(b"3D, 16-slice tiles: slice 6 its clear", &pal(66), &texel(at(4672), 4, 2, 3), 0);
        let mut back = [0u8; 32];
        for (k, b) in back.iter_mut().enumerate() {
            *b = at(4736).add(k).read_volatile();
        }
        right &= verdict(b"BC1 blocks copied in and out", &bc_bytes, &back, 0);
        right &= verdict(b"image-to-image copy of level 2", &pal(72), &texel(at(4800), 4, 3, 1), 0);
        let float = |o: u64| {
            let p = at(o);
            u32::from_le_bytes([p.read_volatile(), p.add(1).read_volatile(), p.add(2).read_volatile(),
                                p.add(3).read_volatile()])
        };
        let (d0, d1) = (float(4864 + 5 * 4), float(4864 + 64 + 9 * 4));
        let ok = d0 == 0.25f32.to_bits() && d1 == 0.5f32.to_bits();
        say(b"  depth layers 0 and 1 read back: want 0x3e800000 0x3f000000 got ");
        hex(d0 as u64);
        say(b" ");
        hex(d1 as u64);
        say(if ok { b" - ok\n" } else { b" - WRONG\n" });
        right &= ok;
    }
    right
}

#[unsafe(no_mangle)]
pub extern "win64" fn start() -> ! {
    say(b"vktex: images through Muninn's driver - levels, layers, cubes, 3D, BC, depth - every case read back\n");
    let null = core::ptr::null();
    unsafe {
        let app = vk::ApplicationInfo {
            p_application_name: c"vktex".as_ptr(),
            api_version: vk::make_api_version(0, 1, 3, 0),
            ..Default::default()
        };
        let mut instance = vk::Instance::null();
        check(vkCreateInstance(&vk::InstanceCreateInfo { p_application_info: &app, ..Default::default() },
                               null, &mut instance), 10, b"vkCreateInstance");
        let mut n = 1u32;
        let mut physical = vk::PhysicalDevice::null();
        check(vkEnumeratePhysicalDevices(instance, &mut n, &mut physical), 11, b"vkEnumeratePhysicalDevices");
        let offered = queries(physical);

        let priority = [1.0f32];
        let qinfo = vk::DeviceQueueCreateInfo {
            queue_family_index: 0, queue_count: 1, p_queue_priorities: priority.as_ptr(), ..Default::default()
        };
        let mut v13 = vk::PhysicalDeviceVulkan13Features { dynamic_rendering: vk::TRUE, ..Default::default() };
        let features = vk::PhysicalDeviceFeatures {
            sampler_anisotropy: vk::TRUE, image_cube_array: vk::TRUE, texture_compression_bc: vk::TRUE,
            ..Default::default()
        };
        let dinfo = vk::DeviceCreateInfo {
            p_next: &mut v13 as *mut _ as *const c_void,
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
        let g = Gpu { device, queue, cmd };

        let sampled = sampling(&g);
        let drawn = drawing(&g);
        vkDestroyDevice(device, null);
        if offered && sampled && drawn {
            say(b"  every image case as worked out by hand\n");
            ExitProcess(0)
        }
        say(b"  WRONG: an image case came back other than worked out - see the lines above\n");
        ExitProcess(5)
    }
}
