//! Several colour targets and blending on Muninn's Vulkan driver, proved
//! by readback.
//!
//! Every target is a 4x4 optimal-tiling image, cleared by its pass's load
//! op to a known value, drawn over whole by one triangle whose pixel
//! shader writes push constants, and read back through a buffer. Each line
//! names a case and a target, how many of its texels are right, the bytes
//! wanted and got, and ok or WRONG. Every expected value was worked out by
//! hand from Vulkan's blend equations and chosen to be exact in the
//! target's format (dyadic fractions in RGBA16F; 0 and 1 in RGBA8), so a
//! right answer is right to the bit.
//!
//! - **four targets of four formats** (RGBA8, RGBA16F, R11G11B10F, R32UI),
//!   each its own output;
//! - **write masks per target** (RG, BA, none, R) over cleared values;
//! - **each blend factor and op**, colour and alpha separately, on
//!   RGBA16F: ADD, SUBTRACT, REVERSE_SUBTRACT, MIN, MAX; ZERO, ONE,
//!   SRC/DST colour and alpha and their inverses, SRC_ALPHA_SATURATE, the
//!   blend constant from the pipeline and from vkCmdSetBlendConstants;
//!   alpha-only blending; a fixed-point target clamping its source first;
//! - **independent blend**: three targets, three equations, one draw;
//! - **an unwritten location**: a shader writing locations 0 and 2 leaves
//!   attachment 1 as cleared and puts location 2 in attachment 2;
//! - **dual-source blending**: SRC1 factors from location 0 index 1;
//! - **clears per attachment**: load-op clears of three of four targets,
//!   the fourth loaded, then vkCmdClearAttachments of two of them - after a
//!   draw whose write masks are all zero, which a clear ignores;
//! - **a layered pass into two targets**, the layer from the vertex shader;
//! - **the logic op** (XOR) on RGBA8, and an RGBA16F target beside it that
//!   a logic op does not touch;
//! - **alpha to coverage and the sample mask** at one sample: alpha 0 and
//!   mask 0 write nothing, alpha 1 and mask 1 write.
//!
//! Exit codes: 0 every case right; 3 no card or no desktop; 5 a case came
//! back wrong; 10 and up name the call that failed.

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
    fn vkGetPhysicalDeviceFormatProperties(p: vk::PhysicalDevice, f: vk::Format, out: *mut vk::FormatProperties);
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
    fn vkCmdSetBlendConstants(c: vk::CommandBuffer, constants: *const [f32; 4]);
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

/// Bytes as hex, two digits each.
fn bytes_hex(b: &[u8]) {
    const D: &[u8; 16] = b"0123456789abcdef";
    for x in b {
        say(&[D[(x >> 4) as usize], D[(x & 15) as usize]]);
    }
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

// ---- values, exactly ---------------------------------------------------------

/// An f32 that is exact as a half (a normal or zero with no more than
/// ten mantissa bits - every value below is) as its sixteen bits.
fn half(f: f32) -> u16 {
    let b = f.to_bits();
    let sign = ((b >> 16) & 0x8000) as u16;
    let e = ((b >> 23) & 0xff) as i32;
    let m = b & 0x7f_ffff;
    if e == 0 && m == 0 {
        return sign;
    }
    sign | (((e - 127 + 15) as u16) << 10) | (m >> 13) as u16
}

/// An RGBA16F texel.
fn h4(c: [f32; 4]) -> Vec<u8> {
    c.iter().flat_map(|x| half(*x).to_le_bytes()).collect()
}

/// An unsigned float of `mantissa` bits and a five-bit exponent (bias
/// 15), exact for these values.
fn uf(f: f32, mantissa: u32) -> u32 {
    let b = f.to_bits();
    if b == 0 {
        return 0;
    }
    let e = ((b >> 23) & 0xff) as i32 - 127 + 15;
    ((e as u32) << mantissa) | ((b & 0x7f_ffff) >> (23 - mantissa))
}

/// An R11G11B10F texel (VK_FORMAT_B10G11R11_UFLOAT_PACK32: R in bits
/// 10:0, G 21:11, B 31:22).
fn rgb11(r: f32, g: f32, b: f32) -> Vec<u8> {
    (uf(r, 6) | uf(g, 6) << 11 | uf(b, 5) << 22).to_le_bytes().to_vec()
}

fn u32le(v: u32) -> Vec<u8> {
    v.to_le_bytes().to_vec()
}

fn rgba8(c: [u8; 4]) -> Vec<u8> {
    c.to_vec()
}

/// An RGBA8 value as the floats that store as exactly it.
fn unorm(c: [u8; 4]) -> [f32; 4] {
    c.map(|v| v as f32 / 255.0)
}

fn float_clear(c: [f32; 4]) -> vk::ClearColorValue {
    vk::ClearColorValue { float32: c }
}

fn uint_clear(v: u32) -> vk::ClearColorValue {
    vk::ClearColorValue { uint32: [v, 0, 0, 0] }
}

// ---- what is drawn -----------------------------------------------------------

static TRI_VERT: &[u8] = include_bytes!("../shaders/tri.vert.spv");
static LAYER_VERT: &[u8] = include_bytes!("../shaders/layer.vert.spv");
static MRT_FRAG: &[u8] = include_bytes!("../shaders/mrt.frag.spv");
static ONE_FRAG: &[u8] = include_bytes!("../shaders/one.frag.spv");
static DUAL_FRAG: &[u8] = include_bytes!("../shaders/dual.frag.spv");
static GAP_FRAG: &[u8] = include_bytes!("../shaders/gap.frag.spv");
static LAYER_FRAG: &[u8] = include_bytes!("../shaders/layer.frag.spv");

const RGBA8: vk::Format = vk::Format::R8G8B8A8_UNORM;
const RGBA16F: vk::Format = vk::Format::R16G16B16A16_SFLOAT;
const RGB11: vk::Format = vk::Format::B10G11R11_UFLOAT_PACK32;
const R32UI: vk::Format = vk::Format::R32_UINT;
const COLOR: vk::ImageAspectFlags = vk::ImageAspectFlags::COLOR;
/// Every target is 4x4.
const N: u32 = 4;

fn texel_bytes(f: vk::Format) -> u32 {
    if f == RGBA16F { 8 } else { 4 }
}

/// The source and destination most blend cases use, and a constant.
const S: [f32; 4] = [0.75, 0.5, 0.25, 0.5];
const D: [f32; 4] = [0.25, 0.5, 1.0, 0.75];
const K: [f32; 4] = [0.5, 0.25, 0.75, 0.25];

/// The push constants: three colours and an integer, the fragment
/// shaders' block.
#[derive(Clone, Copy)]
#[repr(C)]
struct Push {
    c0: [f32; 4],
    c1: [f32; 4],
    c2: [f32; 4],
    u: [u32; 4],
}

impl Push {
    const fn of(c0: [f32; 4]) -> Push {
        Push { c0, c1: [0.0; 4], c2: [0.0; 4], u: [0; 4] }
    }
}

// ---- the plumbing ------------------------------------------------------------

struct Gpu {
    device: vk::Device,
    queue: vk::Queue,
    cmd: vk::CommandBuffer,
    layout: vk::PipelineLayout,
    /// The readback buffer, where the program sees it, and how much of it
    /// is spoken for this submission.
    rb: vk::Buffer,
    at: *mut u8,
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

const TARGET: vk::ImageUsageFlags = vk::ImageUsageFlags::from_raw(
    vk::ImageUsageFlags::COLOR_ATTACHMENT.as_raw() | vk::ImageUsageFlags::TRANSFER_DST.as_raw()
        | vk::ImageUsageFlags::TRANSFER_SRC.as_raw());

/// A 4x4 image of optimal tiling with `layers` layers, its memory bound,
/// and a 2D-array view of every layer.
unsafe fn target(g: &Gpu, format: vk::Format, layers: u32) -> (vk::Image, vk::ImageView) {
    let null = core::ptr::null();
    let mut i = vk::Image::null();
    let mut v = vk::ImageView::null();
    unsafe {
        check(vkCreateImage(g.device, &vk::ImageCreateInfo {
            image_type: vk::ImageType::TYPE_2D, format, extent: vk::Extent3D { width: N, height: N, depth: 1 },
            mip_levels: 1, array_layers: layers, samples: vk::SampleCountFlags::TYPE_1,
            tiling: vk::ImageTiling::OPTIMAL, usage: TARGET, ..Default::default() }, null, &mut i),
              20, b"vkCreateImage");
        let mut req = vk::MemoryRequirements::default();
        vkGetImageMemoryRequirements(g.device, i, &mut req);
        let m = memory_for(g, &req, 21);
        check(vkBindImageMemory(g.device, i, m, 0), 22, b"vkBindImageMemory");
        check(vkCreateImageView(g.device, &vk::ImageViewCreateInfo {
            image: i, view_type: vk::ImageViewType::TYPE_2D_ARRAY, format,
            subresource_range: range(layers), ..Default::default() }, null, &mut v), 23, b"vkCreateImageView");
    }
    (i, v)
}

fn range(layers: u32) -> vk::ImageSubresourceRange {
    vk::ImageSubresourceRange {
        aspect_mask: COLOR, base_mip_level: 0, level_count: 1, base_array_layer: 0, layer_count: layers,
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

/// Every layer of an image into the readback buffer at `offset`.
unsafe fn read_back(g: &Gpu, image: vk::Image, layers: u32, offset: u64) {
    let r = vk::BufferImageCopy {
        buffer_offset: offset, buffer_row_length: 0, buffer_image_height: 0,
        image_subresource: vk::ImageSubresourceLayers {
            aspect_mask: COLOR, mip_level: 0, base_array_layer: 0, layer_count: layers,
        },
        image_offset: vk::Offset3D::default(),
        image_extent: vk::Extent3D { width: N, height: N, depth: 1 },
    };
    unsafe { vkCmdCopyImageToBuffer(g.cmd, image, vk::ImageLayout::TRANSFER_SRC_OPTIMAL, g.rb, 1, &r) };
}

/// One layer of a readback (texels `texel` bytes, at `offset`) against
/// what each texel should be: a line naming the case, how many texels
/// are right, texel (0,0) wanted and got, and the first wrong one.
unsafe fn judge(g: &Gpu, name: &[u8], offset: u64, texel: u32, want: &dyn Fn(u32, u32) -> Vec<u8>) -> bool {
    let got = |x: u32, y: u32| -> Vec<u8> {
        let p = unsafe { g.at.add(offset as usize + ((y * N + x) * texel) as usize) };
        (0..texel as usize).map(|i| unsafe { p.add(i).read_volatile() }).collect()
    };
    let mut right = 0u32;
    let mut wrong: Option<(u32, u32)> = None;
    for y in 0..N {
        for x in 0..N {
            if got(x, y) == want(x, y) {
                right += 1;
            } else if wrong.is_none() {
                wrong = Some((x, y));
            }
        }
    }
    say(b"  ");
    say(name);
    say(b": ");
    number(right as u64);
    say(b" of ");
    number((N * N) as u64);
    say(b" texels; (0,0) want ");
    bytes_hex(&want(0, 0));
    say(b" got ");
    bytes_hex(&got(0, 0));
    if let Some((x, y)) = wrong {
        say(b"; first wrong (");
        number(x as u64);
        say(b",");
        number(y as u64);
        say(b") want ");
        bytes_hex(&want(x, y));
        say(b" got ");
        bytes_hex(&got(x, y));
    }
    let ok = right == N * N;
    say(if ok { b" - ok\n" } else { b" - WRONG\n" });
    ok
}

unsafe fn module(g: &Gpu, code: &[u8]) -> vk::ShaderModule {
    let w = words(code);
    let mut m = vk::ShaderModule::null();
    unsafe {
        check(vkCreateShaderModule(g.device, &vk::ShaderModuleCreateInfo {
            code_size: code.len(), p_code: w.as_ptr(), ..Default::default() }, core::ptr::null(), &mut m),
              48, b"vkCreateShaderModule");
    }
    m
}

/// A blend attachment state: off, every component.
const OPAQUE: vk::PipelineColorBlendAttachmentState = vk::PipelineColorBlendAttachmentState {
    blend_enable: vk::FALSE,
    src_color_blend_factor: vk::BlendFactor::ONE, dst_color_blend_factor: vk::BlendFactor::ZERO,
    color_blend_op: vk::BlendOp::ADD,
    src_alpha_blend_factor: vk::BlendFactor::ONE, dst_alpha_blend_factor: vk::BlendFactor::ZERO,
    alpha_blend_op: vk::BlendOp::ADD,
    color_write_mask: vk::ColorComponentFlags::RGBA,
};

/// One equation for colour and one for alpha: (src, dst, op) each.
fn eq(c: (vk::BlendFactor, vk::BlendFactor, vk::BlendOp), a: (vk::BlendFactor, vk::BlendFactor, vk::BlendOp))
      -> vk::PipelineColorBlendAttachmentState {
    vk::PipelineColorBlendAttachmentState {
        blend_enable: vk::TRUE, src_color_blend_factor: c.0, dst_color_blend_factor: c.1, color_blend_op: c.2,
        src_alpha_blend_factor: a.0, dst_alpha_blend_factor: a.1, alpha_blend_op: a.2,
        color_write_mask: vk::ColorComponentFlags::RGBA,
    }
}

fn masked(b: vk::PipelineColorBlendAttachmentState, mask: vk::ColorComponentFlags)
          -> vk::PipelineColorBlendAttachmentState {
    vk::PipelineColorBlendAttachmentState { color_write_mask: mask, ..b }
}

/// What a pipeline is, beyond its shaders: the attachments' formats and
/// blend states, the logic op, the blend constant (or dynamic), alpha to
/// coverage, the sample mask.
struct Pipe<'a> {
    vs: &'a [u8],
    fs: &'a [u8],
    formats: &'a [vk::Format],
    blends: &'a [vk::PipelineColorBlendAttachmentState],
    logic: Option<vk::LogicOp>,
    constants: [f32; 4],
    dynamic_constants: bool,
    alpha_to_coverage: bool,
    sample_mask: Option<u32>,
}

impl<'a> Pipe<'a> {
    fn new(fs: &'a [u8], formats: &'a [vk::Format], blends: &'a [vk::PipelineColorBlendAttachmentState]) -> Pipe<'a> {
        Pipe { vs: TRI_VERT, fs, formats, blends, logic: None, constants: [0.0; 4], dynamic_constants: false,
               alpha_to_coverage: false, sample_mask: None }
    }
}

/// The pipeline, or None, said, if it is refused.
unsafe fn pipeline(g: &Gpu, name: &[u8], p: &Pipe<'_>) -> Option<vk::Pipeline> {
    let vertex_input = vk::PipelineVertexInputStateCreateInfo::default();
    let assembly = vk::PipelineInputAssemblyStateCreateInfo {
        topology: vk::PrimitiveTopology::TRIANGLE_LIST, ..Default::default()
    };
    let viewport_state = vk::PipelineViewportStateCreateInfo { viewport_count: 1, scissor_count: 1, ..Default::default() };
    let raster = vk::PipelineRasterizationStateCreateInfo {
        polygon_mode: vk::PolygonMode::FILL, cull_mode: vk::CullModeFlags::NONE, line_width: 1.0, ..Default::default()
    };
    let mask = p.sample_mask.unwrap_or(0);
    let multisample = vk::PipelineMultisampleStateCreateInfo {
        rasterization_samples: vk::SampleCountFlags::TYPE_1,
        alpha_to_coverage_enable: p.alpha_to_coverage as u32,
        p_sample_mask: if p.sample_mask.is_some() { &mask } else { core::ptr::null() },
        ..Default::default()
    };
    let blend = vk::PipelineColorBlendStateCreateInfo {
        logic_op_enable: p.logic.is_some() as u32, logic_op: p.logic.unwrap_or(vk::LogicOp::COPY),
        attachment_count: p.blends.len() as u32, p_attachments: p.blends.as_ptr(),
        blend_constants: p.constants, ..Default::default()
    };
    let dynamic = [vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR, vk::DynamicState::BLEND_CONSTANTS];
    let dynamic_state = vk::PipelineDynamicStateCreateInfo {
        dynamic_state_count: if p.dynamic_constants { 3 } else { 2 }, p_dynamic_states: dynamic.as_ptr(),
        ..Default::default()
    };
    let stages = unsafe {
        [vk::PipelineShaderStageCreateInfo {
            stage: vk::ShaderStageFlags::VERTEX, module: module(g, p.vs), p_name: c"main".as_ptr(),
            ..Default::default() },
         vk::PipelineShaderStageCreateInfo {
            stage: vk::ShaderStageFlags::FRAGMENT, module: module(g, p.fs), p_name: c"main".as_ptr(),
            ..Default::default() }]
    };
    let mut rendering = vk::PipelineRenderingCreateInfo {
        color_attachment_count: p.formats.len() as u32, p_color_attachment_formats: p.formats.as_ptr(),
        ..Default::default()
    };
    let info = vk::GraphicsPipelineCreateInfo {
        p_next: &mut rendering as *mut _ as *const c_void,
        stage_count: 2, p_stages: stages.as_ptr(),
        p_vertex_input_state: &vertex_input, p_input_assembly_state: &assembly,
        p_viewport_state: &viewport_state, p_rasterization_state: &raster,
        p_multisample_state: &multisample, p_color_blend_state: &blend,
        p_dynamic_state: &dynamic_state, layout: g.layout,
        ..Default::default()
    };
    let mut out = vk::Pipeline::null();
    let r = unsafe { vkCreateGraphicsPipelines(g.device, vk::PipelineCache::null(), 1, &info, core::ptr::null(),
                                               &mut out) };
    if r != vk::Result::SUCCESS {
        say(b"  WRONG: the ");
        say(name);
        say(b" pipeline was refused - result ");
        number(r.as_raw() as i64 as u64 & 0xffff_ffff);
        say(b"\n");
        return None;
    }
    Some(out)
}

/// A pass over the views, `layers` of them, each loaded (None) or
/// cleared to its value; the viewport and scissor the whole target.
unsafe fn pass(g: &Gpu, views: &[(vk::ImageView, Option<vk::ClearColorValue>)], layers: u32) {
    let attachments: Vec<vk::RenderingAttachmentInfo<'_>> = views.iter().map(|(v, c)| vk::RenderingAttachmentInfo {
        image_view: *v, image_layout: vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
        load_op: if c.is_some() { vk::AttachmentLoadOp::CLEAR } else { vk::AttachmentLoadOp::LOAD },
        store_op: vk::AttachmentStoreOp::STORE,
        clear_value: vk::ClearValue { color: c.unwrap_or(uint_clear(0)) },
        ..Default::default()
    }).collect();
    let whole = vk::Rect2D { offset: vk::Offset2D { x: 0, y: 0 }, extent: vk::Extent2D { width: N, height: N } };
    unsafe {
        vkCmdBeginRendering(g.cmd, &vk::RenderingInfo {
            render_area: whole, layer_count: layers, color_attachment_count: attachments.len() as u32,
            p_color_attachments: attachments.as_ptr(), ..Default::default()
        });
        vkCmdSetViewport(g.cmd, 0, 1, &vk::Viewport {
            x: 0.0, y: 0.0, width: N as f32, height: N as f32, min_depth: 0.0, max_depth: 1.0 });
        vkCmdSetScissor(g.cmd, 0, 1, &whole);
    }
}

/// The pipeline bound, the push constants pushed, the triangle drawn.
unsafe fn draw(g: &Gpu, p: vk::Pipeline, push: &Push, instances: u32) {
    unsafe {
        vkCmdBindPipeline(g.cmd, vk::PipelineBindPoint::GRAPHICS, p);
        vkCmdPushConstants(g.cmd, g.layout, vk::ShaderStageFlags::FRAGMENT, 0, 64,
                           push as *const Push as *const c_void);
        vkCmdDraw(g.cmd, 3, instances, 0, 0);
    }
}

/// One whole case: targets of `formats`, cleared to `clears`, one draw
/// with `pipe` and `push`, every target read back and judged against
/// `want` (texel bytes for target i). False, said, if the pipeline is
/// refused.
unsafe fn case(g: &Gpu, name: &[u8], pipe: &Pipe<'_>, clears: &[vk::ClearColorValue], push: &Push,
               dynamic: Option<[f32; 4]>, want: &[Vec<u8>]) -> bool {
    unsafe {
        let Some(p) = pipeline(g, name, pipe) else { return false };
        let targets: Vec<(vk::Image, vk::ImageView)> = pipe.formats.iter().map(|f| target(g, *f, 1)).collect();
        begin(g);
        let views: Vec<(vk::ImageView, Option<vk::ClearColorValue>)> = targets.iter().zip(clears)
            .map(|(t, c)| (t.1, Some(*c))).collect();
        pass(g, &views, 1);
        if let Some(k) = dynamic {
            vkCmdSetBlendConstants(g.cmd, &k);
        }
        draw(g, p, push, 1);
        vkCmdEndRendering(g.cmd);
        barrier(g);
        let mut offset = 0u64;
        let mut offsets = Vec::new();
        for (t, f) in targets.iter().zip(pipe.formats) {
            offsets.push(offset);
            read_back(g, t.0, 1, offset);
            offset += (N * N * texel_bytes(*f)) as u64;
        }
        submit(g);
        let mut right = true;
        for (i, w) in want.iter().enumerate() {
            let mut line = Vec::from(name);
            line.extend_from_slice(b", target ");
            line.push(b'0' + i as u8);
            right &= judge(g, &line, offsets[i], texel_bytes(pipe.formats[i]), &|_, _| w.clone());
        }
        right
    }
}

// ---- the cases ---------------------------------------------------------------

use vk::BlendFactor as F;
use vk::BlendOp as O;

/// Four targets of four formats, each its own output; then the same
/// with a write mask per target.
#[inline(never)]
unsafe fn targets_and_masks(g: &Gpu) -> bool {
    let formats = [RGBA8, RGBA16F, RGB11, R32UI];
    let push = Push { c0: unorm([51, 102, 153, 204]), c1: [1.5, -2.0, 0.375, 8.0], c2: [0.5, 2.0, 0.25, 0.0],
                      u: [0xdead_beef, 0, 0, 0] };
    let zero = [float_clear([0.0; 4]), float_clear([0.0; 4]), float_clear([0.0; 4]), uint_clear(0)];
    let blends = [OPAQUE; 4];
    let mut right = unsafe {
        case(g, b"four targets, four formats", &Pipe::new(MRT_FRAG, &formats, &blends), &zero, &push, None,
             &[rgba8([51, 102, 153, 204]), h4([1.5, -2.0, 0.375, 8.0]), rgb11(0.5, 2.0, 0.25), u32le(0xdead_beef)])
    };
    use vk::ColorComponentFlags as C;
    let blends = [masked(OPAQUE, C::R | C::G), masked(OPAQUE, C::B | C::A), masked(OPAQUE, C::empty()),
                  masked(OPAQUE, C::R)];
    let clears = [float_clear(unorm([10, 20, 30, 40])), float_clear([0.125, 0.25, 0.5, 1.0]),
                  float_clear([1.0, 1.0, 1.0, 1.0]), uint_clear(7)];
    right &= unsafe {
        case(g, b"write masks RG, BA, none, R", &Pipe::new(MRT_FRAG, &formats, &blends), &clears, &push, None,
             &[rgba8([51, 102, 30, 40]), h4([0.125, 0.25, 0.375, 8.0]), rgb11(1.0, 1.0, 1.0), u32le(0xdead_beef)])
    };
    right
}

/// Each factor and op family on RGBA16F, source S over destination D.
#[inline(never)]
unsafe fn factors_and_ops(g: &Gpu) -> bool {
    use vk::ColorComponentFlags as C;
    let f16 = [RGBA16F];
    let d = [float_clear(D)];
    let push = Push::of(S);
    // (name, blend state, pipeline constant, dynamic constant, wanted).
    let cases: [(&[u8], vk::PipelineColorBlendAttachmentState, [f32; 4], Option<[f32; 4]>, [f32; 4]); 14] = [
        (b"ADD, ONE + ONE", eq((F::ONE, F::ONE, O::ADD), (F::ONE, F::ONE, O::ADD)), K, None, [1.0, 1.0, 1.25, 1.25]),
        (b"ADD, SRC_ALPHA + ONE_MINUS_SRC_ALPHA; alpha ONE + ZERO",
         eq((F::SRC_ALPHA, F::ONE_MINUS_SRC_ALPHA, O::ADD), (F::ONE, F::ZERO, O::ADD)), K, None, [0.5, 0.5, 0.625, 0.5]),
        (b"SUBTRACT, SRC_COLOR - DST_COLOR; alpha ONE - ONE",
         eq((F::SRC_COLOR, F::DST_COLOR, O::SUBTRACT), (F::ONE, F::ONE, O::SUBTRACT)), K, None,
         [0.5, 0.0, -0.9375, -0.25]),
        (b"REVERSE_SUBTRACT, ONE ONE; alpha DST_ALPHA, ONE_MINUS_DST_ALPHA",
         eq((F::ONE, F::ONE, O::REVERSE_SUBTRACT), (F::DST_ALPHA, F::ONE_MINUS_DST_ALPHA, O::REVERSE_SUBTRACT)), K,
         None, [-0.5, 0.0, 0.75, -0.1875]),
        (b"MIN colour, MAX alpha (factors ZERO, ignored)", eq((F::ZERO, F::ZERO, O::MIN), (F::ZERO, F::ZERO, O::MAX)),
         K, None, [0.25, 0.5, 0.25, 0.75]),
        (b"MAX colour, MIN alpha (factors ZERO, ignored)", eq((F::ZERO, F::ZERO, O::MAX), (F::ZERO, F::ZERO, O::MIN)),
         K, None, [0.75, 0.5, 1.0, 0.5]),
        (b"blend constant from the pipeline: CONSTANT_COLOR, ONE_MINUS_CONSTANT_COLOR; alpha CONSTANT_ALPHA, ONE_MINUS_CONSTANT_ALPHA",
         eq((F::CONSTANT_COLOR, F::ONE_MINUS_CONSTANT_COLOR, O::ADD),
            (F::CONSTANT_ALPHA, F::ONE_MINUS_CONSTANT_ALPHA, O::ADD)), K, None, [0.5, 0.5, 0.4375, 0.6875]),
        (b"blend constant from vkCmdSetBlendConstants (the pipeline's left at K)",
         eq((F::CONSTANT_COLOR, F::ONE_MINUS_CONSTANT_COLOR, O::ADD),
            (F::CONSTANT_ALPHA, F::ONE_MINUS_CONSTANT_ALPHA, O::ADD)), K, Some([0.25, 0.5, 0.5, 0.5]),
         [0.375, 0.5, 0.625, 0.625]),
        (b"DST_ALPHA + ONE_MINUS_SRC_COLOR; alpha ONE_MINUS_DST_COLOR + SRC_ALPHA",
         eq((F::DST_ALPHA, F::ONE_MINUS_SRC_COLOR, O::ADD), (F::ONE_MINUS_DST_COLOR, F::SRC_ALPHA, O::ADD)), K, None,
         [0.625, 0.625, 0.9375, 0.5]),
        (b"DST_COLOR + ONE_MINUS_DST_ALPHA; alpha ONE_MINUS_SRC_ALPHA + ONE_MINUS_SRC_COLOR",
         eq((F::DST_COLOR, F::ONE_MINUS_DST_ALPHA, O::ADD), (F::ONE_MINUS_SRC_ALPHA, F::ONE_MINUS_SRC_COLOR, O::ADD)),
         K, None, [0.25, 0.375, 0.5, 0.625]),
        (b"SRC_ALPHA_SATURATE + ZERO; alpha ONE + ZERO",
         eq((F::SRC_ALPHA_SATURATE, F::ZERO, O::ADD), (F::ONE, F::ZERO, O::ADD)), K, None, [0.1875, 0.125, 0.0625, 0.5]),
        (b"alpha-only blending: colour ONE + ZERO, alpha ONE + ONE",
         eq((F::ONE, F::ZERO, O::ADD), (F::ONE, F::ONE, O::ADD)), K, None, [0.75, 0.5, 0.25, 1.25]),
        (b"ONE + ONE, write mask A alone", masked(eq((F::ONE, F::ONE, O::ADD), (F::ONE, F::ONE, O::ADD)), C::A), K,
         None, [0.25, 0.5, 1.0, 1.25]),
        (b"blending off, write mask R and A", masked(OPAQUE, C::R | C::A), K, None, [0.75, 0.5, 1.0, 0.5]),
    ];
    let mut right = true;
    for (name, b, k, dynamic, want) in cases.iter() {
        let blends = [*b];
        let mut p = Pipe::new(ONE_FRAG, &f16, &blends);
        p.constants = *k;
        p.dynamic_constants = dynamic.is_some();
        right &= unsafe { case(g, name, &p, &d, &push, *dynamic, &[h4(*want)]) };
    }
    // A fixed-point target clamps the source to [0, 1] before blending:
    // 2.0 - 1.0 is 0, not the 1.0 an unclamped source would leave.
    let blends = [eq((F::ONE, F::ONE, O::SUBTRACT), (F::ONE, F::ZERO, O::ADD))];
    right &= unsafe {
        case(g, b"RGBA8, SUBTRACT ONE - ONE, source (2, 1, 1, 1) clamped first", &Pipe::new(ONE_FRAG, &[RGBA8], &blends),
             &[float_clear([1.0, 1.0, 0.0, 1.0])], &Push::of([2.0, 1.0, 1.0, 1.0]), None, &[rgba8([0, 0, 255, 255])])
    };
    right
}

/// Three targets, three equations; a shader leaving location 1 unwritten;
/// a dual-source blend.
#[inline(never)]
unsafe fn independent_gap_dual(g: &Gpu) -> bool {
    let three = [RGBA16F; 3];
    let d3 = [float_clear(D); 3];
    let push = Push { c0: S, c1: S, c2: S, u: [9, 0, 0, 0] };
    // Attachment 0 ADD ONE ONE, 1 REVERSE_SUBTRACT ONE ONE, 2 not blended;
    // the shader's location 3 has no attachment and goes nowhere.
    let blends = [eq((F::ONE, F::ONE, O::ADD), (F::ONE, F::ONE, O::ADD)),
                  eq((F::ONE, F::ONE, O::REVERSE_SUBTRACT), (F::ONE, F::ONE, O::REVERSE_SUBTRACT)), OPAQUE];
    let mut right = unsafe {
        case(g, b"independent blend: ADD, REVERSE_SUBTRACT, off", &Pipe::new(MRT_FRAG, &three, &blends), &d3, &push,
             None, &[h4([1.0, 1.0, 1.25, 1.25]), h4([-0.5, 0.0, 0.75, 0.25]), h4(S)])
    };
    let push = Push { c0: S, c1: [8.0; 4], c2: K, u: [0; 4] };
    right &= unsafe {
        case(g, b"locations 0 and 2 written, attachment 1 left as cleared", &Pipe::new(GAP_FRAG, &three, &[OPAQUE; 3]),
             &d3, &push, None, &[h4(S), h4(D), h4(K)])
    };
    // The second colour S1 of location 0 in the SRC1 factors.
    let s0 = [0.5, 0.25, 1.0, 0.75];
    let s1 = [0.25, 1.0, 0.5, 0.5];
    let dd = [float_clear([1.0, 0.5, 0.25, 0.5])];
    let push = Push { c0: s0, c1: s1, c2: [0.0; 4], u: [0; 4] };
    let blends = [eq((F::ONE, F::SRC1_COLOR, O::ADD), (F::ONE_MINUS_SRC1_ALPHA, F::SRC1_ALPHA, O::ADD))];
    right &= unsafe {
        case(g, b"dual-source: ONE + SRC1_COLOR; alpha ONE_MINUS_SRC1_ALPHA + SRC1_ALPHA",
             &Pipe::new(DUAL_FRAG, &[RGBA16F], &blends), &dd, &push, None, &[h4([0.75, 0.75, 1.125, 0.625])])
    };
    let blends = [eq((F::SRC1_ALPHA, F::ONE_MINUS_SRC1_COLOR, O::ADD), (F::ONE, F::ONE, O::ADD))];
    right &= unsafe {
        case(g, b"dual-source: SRC1_ALPHA + ONE_MINUS_SRC1_COLOR; alpha ONE + ONE",
             &Pipe::new(DUAL_FRAG, &[RGBA16F], &blends), &dd, &push, None, &[h4([1.0, 0.125, 0.625, 1.25])])
    };
    right
}

/// The logic op, and a float target beside it; alpha to coverage and the
/// sample mask.
#[inline(never)]
unsafe fn logic_and_coverage(g: &Gpu) -> bool {
    let formats = [RGBA8, RGBA16F];
    let push = Push { c0: unorm([0xff, 0xff, 0x00, 0x0f]), c1: S, c2: [0.0; 4], u: [0; 4] };
    let mut p = Pipe::new(MRT_FRAG, &formats, &[OPAQUE; 2]);
    p.logic = Some(vk::LogicOp::XOR);
    let mut right = unsafe {
        case(g, b"logic op XOR on RGBA8, RGBA16F beside it untouched by it", &p,
             &[float_clear(unorm([0x0f, 0xf0, 0x55, 0xaa])), float_clear(D)], &push, None,
             &[rgba8([0xf0, 0x0f, 0x55, 0xa5]), h4(S)])
    };
    let start = [float_clear(unorm([1, 2, 3, 4]))];
    let drawn = [10u8, 20, 30, 255];
    for (name, a2c, mask, alpha, written) in [
        (&b"alpha to coverage, alpha 0: nothing written"[..], true, None, 0.0f32, false),
        (b"alpha to coverage, alpha 1: written", true, None, 1.0, true),
        (b"sample mask 0: nothing written", false, Some(0u32), 1.0, false),
        (b"sample mask 1: written", false, Some(1), 1.0, true),
    ] {
        let mut colour = unorm(drawn);
        colour[3] = alpha;
        let mut p = Pipe::new(ONE_FRAG, &[RGBA8], &[OPAQUE]);
        p.alpha_to_coverage = a2c;
        p.sample_mask = mask;
        let want = if written { [drawn[0], drawn[1], drawn[2], (alpha * 255.0) as u8] } else { [1, 2, 3, 4] };
        right &= unsafe { case(g, name, &p, &start, &Push::of(colour), None, &[rgba8(want)]) };
    }
    right
}

/// Load-op clears of three of four targets and a load of the fourth; a
/// draw that writes nothing (every mask zero); then vkCmdClearAttachments
/// of the left half of the loaded one and the whole of the integer one.
#[inline(never)]
unsafe fn clears(g: &Gpu) -> bool {
    let formats = [RGBA8, RGBA16F, RGB11, R32UI];
    let blends = [masked(OPAQUE, vk::ColorComponentFlags::empty()); 4];
    unsafe {
        let Some(p) = pipeline(g, b"every mask zero", &Pipe::new(MRT_FRAG, &formats, &blends)) else { return false };
        let t: Vec<(vk::Image, vk::ImageView)> = formats.iter().map(|f| target(g, *f, 1)).collect();
        begin(g);
        let before = float_clear([0.125, 0.125, 0.125, 0.125]);
        vkCmdClearColorImage(g.cmd, t[1].0, vk::ImageLayout::TRANSFER_DST_OPTIMAL, &before, 1, &range(1));
        barrier(g);
        pass(g, &[(t[0].1, Some(float_clear(unorm([10, 20, 30, 40])))), (t[1].1, None),
                  (t[2].1, Some(float_clear([0.5, 0.5, 0.5, 0.5]))), (t[3].1, Some(uint_clear(0x1234_5678)))], 1);
        let push = Push { c0: [1.0; 4], c1: [1.0; 4], c2: [1.0; 4], u: [0xffff_ffff; 4] };
        draw(g, p, &push, 1);
        let ca = [vk::ClearAttachment { aspect_mask: COLOR, color_attachment: 1,
                                        clear_value: vk::ClearValue { color: float_clear([2.0, 4.0, -1.0, 0.5]) } },
                  vk::ClearAttachment { aspect_mask: COLOR, color_attachment: 3,
                                        clear_value: vk::ClearValue { color: uint_clear(0xcafe_f00d) } }];
        let left = vk::ClearRect {
            rect: vk::Rect2D { offset: vk::Offset2D { x: 0, y: 0 }, extent: vk::Extent2D { width: N / 2, height: N } },
            base_array_layer: 0, layer_count: 1,
        };
        vkCmdClearAttachments(g.cmd, 1, &ca[0], 1, &left);
        let whole = vk::ClearRect { rect: vk::Rect2D { extent: vk::Extent2D { width: N, height: N }, ..left.rect },
                                    ..left };
        vkCmdClearAttachments(g.cmd, 1, &ca[1], 1, &whole);
        vkCmdEndRendering(g.cmd);
        barrier(g);
        let mut offsets = [0u64; 4];
        let mut offset = 0u64;
        for i in 0..4 {
            offsets[i] = offset;
            read_back(g, t[i].0, 1, offset);
            offset += (N * N * texel_bytes(formats[i])) as u64;
        }
        submit(g);
        let mut right = judge(g, b"clears: target 0, load-op clear, masked draw", offsets[0], 4,
                              &|_, _| rgba8([10, 20, 30, 40]));
        right &= judge(g, b"clears: target 1, loaded, left half vkCmdClearAttachments", offsets[1], 8,
                       &|x, _| if x < N / 2 { h4([2.0, 4.0, -1.0, 0.5]) } else { h4([0.125; 4]) });
        right &= judge(g, b"clears: target 2, load-op clear", offsets[2], 4, &|_, _| rgb11(0.5, 0.5, 0.5));
        right &= judge(g, b"clears: target 3, load-op clear then vkCmdClearAttachments", offsets[3], 4,
                       &|_, _| u32le(0xcafe_f00d));
        right
    }
}

/// A layered pass into an RGBA8 and an R32UI target of two layers each,
/// the layer from the vertex shader (one instance a layer).
#[inline(never)]
unsafe fn layered(g: &Gpu) -> bool {
    let formats = [RGBA8, R32UI];
    let mut p = Pipe::new(LAYER_FRAG, &formats, &[OPAQUE; 2]);
    p.vs = LAYER_VERT;
    unsafe {
        let Some(p) = pipeline(g, b"layered two-target", &p) else { return false };
        let a = target(g, RGBA8, 2);
        let b = target(g, R32UI, 2);
        begin(g);
        pass(g, &[(a.1, Some(float_clear([0.0; 4]))), (b.1, Some(uint_clear(5)))], 2);
        draw(g, p, &Push::of([0.0; 4]), 2);
        vkCmdEndRendering(g.cmd);
        barrier(g);
        let layer = (N * N * 4) as u64;
        read_back(g, a.0, 2, 0);
        read_back(g, b.0, 2, 2 * layer);
        submit(g);
        let mut right = true;
        for l in 0..2u32 {
            right &= judge(g, if l == 0 { b"layered MRT: RGBA8, layer 0" } else { b"layered MRT: RGBA8, layer 1" },
                           l as u64 * layer, 4, &|_, _| rgba8([16 + l as u8, 32 + l as u8, 200, 255]));
            right &= judge(g, if l == 0 { b"layered MRT: R32UI, layer 0" } else { b"layered MRT: R32UI, layer 1" },
                           (2 + l as u64) * layer, 4, &|_, _| u32le(1000 + l));
        }
        right
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn start() -> ! {
    say(b"vkblend: several colour targets, write masks, every blend factor and op, dual-source, clears per \
          attachment, a layered MRT pass, the logic op - each target read back\n");
    let null = core::ptr::null();
    unsafe {
        let app = vk::ApplicationInfo {
            p_application_name: c"vkblend".as_ptr(), api_version: vk::make_api_version(0, 1, 3, 0),
            ..Default::default()
        };
        let mut instance = vk::Instance::null();
        check(vkCreateInstance(&vk::InstanceCreateInfo { p_application_info: &app, ..Default::default() },
                               null, &mut instance), 10, b"vkCreateInstance");
        let mut n = 1u32;
        let mut physical = vk::PhysicalDevice::null();
        check(vkEnumeratePhysicalDevices(instance, &mut n, &mut physical), 11, b"vkEnumeratePhysicalDevices");

        // What the device says: the blend features, the limits, and which
        // formats blend - RGBA16F and R11G11B10F yes, R32UI no.
        let mut v12q = vk::PhysicalDeviceVulkan12Features::default();
        let mut f2 = vk::PhysicalDeviceFeatures2 { p_next: &mut v12q as *mut _ as *mut c_void, ..Default::default() };
        vkGetPhysicalDeviceFeatures2(physical, &mut f2);
        let mut props = vk::PhysicalDeviceProperties::default();
        vkGetPhysicalDeviceProperties(physical, &mut props);
        let blends = |f: vk::Format| {
            let mut fp = vk::FormatProperties::default();
            vkGetPhysicalDeviceFormatProperties(physical, f, &mut fp);
            fp.optimal_tiling_features.contains(vk::FormatFeatureFlags::COLOR_ATTACHMENT_BLEND)
        };
        let f = &f2.features;
        let l = &props.limits;
        let offered = f.independent_blend == vk::TRUE && f.dual_src_blend == vk::TRUE && f.logic_op == vk::TRUE
            && l.max_color_attachments >= 4 && l.max_fragment_output_attachments >= 4
            && l.max_fragment_dual_src_attachments >= 1 && v12q.shader_output_layer == vk::TRUE
            && blends(RGBA16F) && blends(RGB11) && blends(RGBA8) && !blends(R32UI);
        say(b"  features: independentBlend ");
        number(f.independent_blend as u64);
        say(b", dualSrcBlend ");
        number(f.dual_src_blend as u64);
        say(b", logicOp ");
        number(f.logic_op as u64);
        say(b", maxColorAttachments ");
        number(l.max_color_attachments as u64);
        say(b", maxFragmentOutputAttachments ");
        number(l.max_fragment_output_attachments as u64);
        say(b", maxFragmentDualSrcAttachments ");
        number(l.max_fragment_dual_src_attachments as u64);
        say(b", blend RGBA8/RGBA16F/R11G11B10F/R32UI ");
        for x in [RGBA8, RGBA16F, RGB11, R32UI] {
            number(blends(x) as u64);
        }
        say(if offered { b" - want 1 1 1, >= 4, >= 4, >= 1, 1110 - ok\n" }
            else { b" - want 1 1 1, >= 4, >= 4, >= 1, 1110 - WRONG\n" });

        let priority = [1.0f32];
        let qinfo = vk::DeviceQueueCreateInfo {
            queue_family_index: 0, queue_count: 1, p_queue_priorities: priority.as_ptr(), ..Default::default()
        };
        let mut v13 = vk::PhysicalDeviceVulkan13Features { dynamic_rendering: vk::TRUE, ..Default::default() };
        let mut v12 = vk::PhysicalDeviceVulkan12Features {
            p_next: &mut v13 as *mut _ as *mut c_void, shader_output_layer: vk::TRUE, ..Default::default()
        };
        let features = vk::PhysicalDeviceFeatures {
            independent_blend: vk::TRUE, dual_src_blend: vk::TRUE, logic_op: vk::TRUE, ..Default::default()
        };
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
        let push = vk::PushConstantRange { stage_flags: vk::ShaderStageFlags::FRAGMENT, offset: 0, size: 64 };
        let mut layout = vk::PipelineLayout::null();
        check(vkCreatePipelineLayout(device, &vk::PipelineLayoutCreateInfo {
            push_constant_range_count: 1, p_push_constant_ranges: &push, ..Default::default() }, null, &mut layout),
              19, b"vkCreatePipelineLayout");
        // The readback buffer: 4 KiB is room for any case's targets.
        let bytes = 4096u64;
        let mut rb = vk::Buffer::null();
        check(vkCreateBuffer(device, &vk::BufferCreateInfo {
            size: bytes, usage: vk::BufferUsageFlags::TRANSFER_DST, ..Default::default() }, null, &mut rb),
              15, b"vkCreateBuffer");
        let mut g = Gpu { device, queue, cmd, layout, rb, at: core::ptr::null_mut() };
        let mut req = vk::MemoryRequirements::default();
        vkGetBufferMemoryRequirements(device, rb, &mut req);
        let m = memory_for(&g, &req, 16);
        check(vkBindBufferMemory(device, rb, m, 0), 17, b"vkBindBufferMemory");
        let mut p: *mut c_void = core::ptr::null_mut();
        check(vkMapMemory(device, m, 0, bytes, vk::MemoryMapFlags::empty(), &mut p), 18, b"vkMapMemory");
        g.at = p as *mut u8;

        let mut right = offered;
        right &= targets_and_masks(&g);
        right &= factors_and_ops(&g);
        right &= independent_gap_dual(&g);
        right &= clears(&g);
        right &= layered(&g);
        right &= logic_and_coverage(&g);
        vkDestroyDevice(device, null);
        if right {
            say(b"  every target as worked out by hand\n");
            ExitProcess(0)
        }
        say(b"  WRONG: a target came back other than worked out - see the lines above\n");
        ExitProcess(5)
    }
}
