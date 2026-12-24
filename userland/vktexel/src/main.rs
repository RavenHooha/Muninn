//! Texel buffers, storage images and image atomics on Muninn's Vulkan
//! driver, proved by readback.
//!
//! What DXVK makes of Direct3D 11's typed buffers and unordered-access
//! views: uniform texel buffers (a Buffer<T> SRV), storage texel buffers
//! (a typed buffer UAV), storage buffers with atomics (a raw or
//! structured UAV), storage images at a level and a layer (a texture
//! UAV), image atomics (InterlockedAdd on a texture UAV), barriers
//! between the shaders that write them and the ones that read them, and
//! null descriptors (an unbound slot). Every case has resources of its
//! own on a device of its own, so a fault in one takes down only that
//! case's channel; every line says what was wanted and what came back,
//! so one boot settles each.
//!
//! - 0, offered: the features, limits and format features the rest
//!   relies on.
//! - 1, uniform texel buffer in a pixel shader: texelFetch through an
//!   R32_UINT view at byte 16 (so texel 0 is word 4), one past the end
//!   (0), textureSize, and an RGBA8 UNORM view of the same memory.
//! - 2, uniform texel buffers in a compute shader: the R32_UINT view
//!   again, an R32G32B32A32_SFLOAT view and an R32G32B32_SFLOAT view (12-
//!   byte texels), their sizes.
//! - 3, storage texel buffers: an r32ui imageStore read back from memory,
//!   then imageLoad and imageSize after a barrier; an rgba8 store; a
//!   store with no format in the shader (RGBA16_UINT view); a load with
//!   no format in the shader (R16G16_SFLOAT view).
//! - 4, atomics as DXVK maps UAVs: atomicAdd on a storage buffer; every
//!   image atomic (add, exchange, compare-swap, and, or, xor, signed max
//!   and min) on storage texel buffers.
//! - 5a, a storage image at level 1, layer 2 of a 3-level, 4-layer RGBA8
//!   image: every texel of it, its neighbours untouched, a sampled view
//!   seeing the writes, imageSize of a 2D and a 2D-array storage view.
//! - 5b, imageLoad (r32f) at level 1 of a mipped image a copy filled.
//! - 5c, a 3D storage view of level 1 of a 3D image; level 0 untouched.
//! - 6, image atomics on a 2D-array R32_UINT image (one texel of one
//!   layer, 256 adds) and a 2D R32_SINT one (max, compare-swap).
//! - 7, a compute shader writes a storage texel buffer and a storage
//!   image, a barrier, and a pixel shader reads both in the same command
//!   buffer - descriptors written through an update template, as DXVK
//!   writes them.
//! - 8, null descriptors: storage image, storage texel buffer and sampled
//!   image bindings never written, and the same written VK_NULL_HANDLE -
//!   loads read 0, stores go nowhere, the shader carries on.
//! - 9, stores and an atomic from a pixel shader (a storage image at
//!   each pixel's coordinate, a counter in a storage texel buffer), then
//!   a barrier from the pixel shader to a compute shader that reads them,
//!   and a copy out; 9b the same shader with early fragment tests and a
//!   depth test every fragment fails - nothing may land.
//! - 10, storage views that need care: imageSize of a cube and a cube-
//!   array view and a store through the cube view into face 4; imageSize
//!   of a 1D-array view and a store into its layer 2.
//!
//! Exit codes: 0 every case right; 3 no card or no desktop; 5 a case
//! came back wrong; 10 and up name the call that failed (the first one,
//! when a case's call failed and the rest went on).

#![no_std]
#![no_main]

extern crate alloc;

use alloc::vec::Vec;
use ash::vk;
use core::cell::{Cell, RefCell};
use core::ffi::{c_char, c_void};
use core::sync::atomic::{AtomicU32, Ordering};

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
    fn vkGetPhysicalDeviceFormatProperties2(p: vk::PhysicalDevice, f: vk::Format, out: *mut vk::FormatProperties2<'_>);
    fn vkCreateDevice(p: vk::PhysicalDevice, info: *const vk::DeviceCreateInfo<'_>, cb: Cb,
                      out: *mut vk::Device) -> vk::Result;
    fn vkDestroyDevice(d: vk::Device, cb: Cb);
    fn vkGetDeviceQueue(d: vk::Device, family: u32, index: u32, out: *mut vk::Queue);
    fn vkCreateCommandPool(d: vk::Device, info: *const vk::CommandPoolCreateInfo<'_>, cb: Cb,
                           out: *mut vk::CommandPool) -> vk::Result;
    fn vkAllocateCommandBuffers(d: vk::Device, info: *const vk::CommandBufferAllocateInfo<'_>,
                                out: *mut vk::CommandBuffer) -> vk::Result;
    fn vkBeginCommandBuffer(c: vk::CommandBuffer, info: *const vk::CommandBufferBeginInfo<'_>) -> vk::Result;
    fn vkEndCommandBuffer(c: vk::CommandBuffer) -> vk::Result;
    fn vkCreateFence(d: vk::Device, info: *const vk::FenceCreateInfo<'_>, cb: Cb, out: *mut vk::Fence) -> vk::Result;
    fn vkWaitForFences(d: vk::Device, n: u32, fences: *const vk::Fence, all: vk::Bool32, timeout: u64) -> vk::Result;
    fn vkQueueSubmit(q: vk::Queue, n: u32, s: *const vk::SubmitInfo<'_>, fence: vk::Fence) -> vk::Result;
    fn vkCreateBuffer(d: vk::Device, info: *const vk::BufferCreateInfo<'_>, cb: Cb, out: *mut vk::Buffer) -> vk::Result;
    fn vkGetBufferMemoryRequirements(d: vk::Device, b: vk::Buffer, out: *mut vk::MemoryRequirements);
    fn vkAllocateMemory(d: vk::Device, info: *const vk::MemoryAllocateInfo<'_>, cb: Cb,
                        out: *mut vk::DeviceMemory) -> vk::Result;
    fn vkFreeMemory(d: vk::Device, m: vk::DeviceMemory, cb: Cb);
    fn vkBindBufferMemory(d: vk::Device, b: vk::Buffer, m: vk::DeviceMemory, offset: u64) -> vk::Result;
    fn vkMapMemory(d: vk::Device, m: vk::DeviceMemory, offset: u64, size: u64, flags: vk::MemoryMapFlags,
                   out: *mut *mut c_void) -> vk::Result;
    fn vkCreateBufferView(d: vk::Device, info: *const vk::BufferViewCreateInfo<'_>, cb: Cb,
                          out: *mut vk::BufferView) -> vk::Result;
    fn vkCreateImage(d: vk::Device, info: *const vk::ImageCreateInfo<'_>, cb: Cb, out: *mut vk::Image) -> vk::Result;
    fn vkGetImageMemoryRequirements(d: vk::Device, i: vk::Image, out: *mut vk::MemoryRequirements);
    fn vkBindImageMemory(d: vk::Device, i: vk::Image, m: vk::DeviceMemory, offset: u64) -> vk::Result;
    fn vkGetImageSubresourceLayout(d: vk::Device, i: vk::Image, s: *const vk::ImageSubresource,
                                   out: *mut vk::SubresourceLayout);
    fn vkCreateImageView(d: vk::Device, info: *const vk::ImageViewCreateInfo<'_>, cb: Cb,
                         out: *mut vk::ImageView) -> vk::Result;
    fn vkCreateSampler(d: vk::Device, info: *const vk::SamplerCreateInfo<'_>, cb: Cb,
                       out: *mut vk::Sampler) -> vk::Result;
    fn vkCreateShaderModule(d: vk::Device, info: *const vk::ShaderModuleCreateInfo<'_>, cb: Cb,
                            out: *mut vk::ShaderModule) -> vk::Result;
    fn vkCreateDescriptorSetLayout(d: vk::Device, info: *const vk::DescriptorSetLayoutCreateInfo<'_>, cb: Cb,
                                   out: *mut vk::DescriptorSetLayout) -> vk::Result;
    fn vkCreatePipelineLayout(d: vk::Device, info: *const vk::PipelineLayoutCreateInfo<'_>, cb: Cb,
                              out: *mut vk::PipelineLayout) -> vk::Result;
    fn vkCreateDescriptorPool(d: vk::Device, info: *const vk::DescriptorPoolCreateInfo<'_>, cb: Cb,
                              out: *mut vk::DescriptorPool) -> vk::Result;
    fn vkAllocateDescriptorSets(d: vk::Device, info: *const vk::DescriptorSetAllocateInfo<'_>,
                                out: *mut vk::DescriptorSet) -> vk::Result;
    fn vkUpdateDescriptorSets(d: vk::Device, n: u32, w: *const vk::WriteDescriptorSet<'_>, c: u32,
                              copies: *const vk::CopyDescriptorSet<'_>);
    fn vkCreateDescriptorUpdateTemplate(d: vk::Device, info: *const vk::DescriptorUpdateTemplateCreateInfo<'_>,
                                        cb: Cb, out: *mut vk::DescriptorUpdateTemplate) -> vk::Result;
    fn vkUpdateDescriptorSetWithTemplate(d: vk::Device, set: vk::DescriptorSet, t: vk::DescriptorUpdateTemplate,
                                         data: *const c_void);
    fn vkCreateComputePipelines(d: vk::Device, cache: vk::PipelineCache, n: u32,
                                infos: *const vk::ComputePipelineCreateInfo<'_>, cb: Cb,
                                out: *mut vk::Pipeline) -> vk::Result;
    fn vkCreateGraphicsPipelines(d: vk::Device, cache: vk::PipelineCache, n: u32,
                                 infos: *const vk::GraphicsPipelineCreateInfo<'_>, cb: Cb,
                                 out: *mut vk::Pipeline) -> vk::Result;
    fn vkCmdBindPipeline(c: vk::CommandBuffer, point: vk::PipelineBindPoint, p: vk::Pipeline);
    fn vkCmdBindDescriptorSets(c: vk::CommandBuffer, point: vk::PipelineBindPoint, layout: vk::PipelineLayout,
                               first: u32, n: u32, sets: *const vk::DescriptorSet, d: u32, offsets: *const u32);
    fn vkCmdPushConstants(c: vk::CommandBuffer, layout: vk::PipelineLayout, stages: vk::ShaderStageFlags,
                          offset: u32, size: u32, values: *const c_void);
    fn vkCmdDispatch(c: vk::CommandBuffer, x: u32, y: u32, z: u32);
    fn vkCmdPipelineBarrier(c: vk::CommandBuffer, src: vk::PipelineStageFlags, dst: vk::PipelineStageFlags,
                            dep: vk::DependencyFlags, m: u32, mb: *const vk::MemoryBarrier<'_>, b: u32,
                            bb: *const vk::BufferMemoryBarrier<'_>, i: u32, ib: *const vk::ImageMemoryBarrier<'_>);
    fn vkCmdClearColorImage(c: vk::CommandBuffer, i: vk::Image, l: vk::ImageLayout, v: *const vk::ClearColorValue,
                            n: u32, r: *const vk::ImageSubresourceRange);
    fn vkCmdCopyBufferToImage(c: vk::CommandBuffer, b: vk::Buffer, i: vk::Image, l: vk::ImageLayout, n: u32,
                              r: *const vk::BufferImageCopy);
    fn vkCmdCopyImageToBuffer(c: vk::CommandBuffer, i: vk::Image, l: vk::ImageLayout, b: vk::Buffer, n: u32,
                              r: *const vk::BufferImageCopy);
    fn vkCmdBeginRendering(c: vk::CommandBuffer, info: *const vk::RenderingInfo<'_>);
    fn vkCmdEndRendering(c: vk::CommandBuffer);
    fn vkCmdSetViewport(c: vk::CommandBuffer, first: u32, n: u32, v: *const vk::Viewport);
    fn vkCmdSetScissor(c: vk::CommandBuffer, first: u32, n: u32, r: *const vk::Rect2D);
    fn vkCmdDraw(c: vk::CommandBuffer, vertices: u32, instances: u32, first: u32, first_instance: u32);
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
        if (d as usize) < (s as usize) {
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
pub unsafe extern "C" fn strlen(s: *const c_char) -> usize {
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

// ---- saying things -----------------------------------------------------------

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

fn signed(v: i64) {
    if v < 0 {
        say(b"-");
    }
    number(v.unsigned_abs());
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

/// A float to four places - enough for every value here, which are all
/// exact in binary or compared within a tolerance.
fn float(v: f32) {
    if v.is_nan() {
        say(b"nan");
        return;
    }
    let a = if v < 0.0 {
        say(b"-");
        -v
    } else {
        v
    };
    if a > 1.0e12 {
        say(b"huge");
        return;
    }
    let scaled = (a as f64 * 10000.0 + 0.5) as u64;
    number(scaled / 10000);
    say(b".");
    let frac = scaled % 10000;
    for d in [1000, 100, 10, 1] {
        say(&[b'0' + (frac / d % 10) as u8]);
    }
}

/// How a 32-bit value is shown on a line.
type Show = fn(u32);
fn dec(v: u32) { number(v as u64) }
fn int(v: u32) { signed(v as i32 as i64) }
fn hx(v: u32) { hex(v as u64) }
fn flt(v: u32) { float(f32::from_bits(v)) }
fn rgba(v: u32) {
    let b = v.to_le_bytes();
    say(b"(");
    for (k, c) in b.iter().enumerate() {
        if k > 0 {
            say(b" ");
        }
        number(*c as u64);
    }
    say(b")");
}

fn tail(right: bool) -> bool {
    say(if right { b" - ok\n" } else { b" - WRONG\n" });
    right
}

/// One line: the values wanted, the values got, exactly.
fn verdict(name: &[u8], show: Show, want: &[u32], got: &[u32]) -> bool {
    say(b"  ");
    say(name);
    say(b": want");
    for w in want {
        say(b" ");
        show(*w);
    }
    say(b" got");
    for g in got {
        say(b" ");
        show(*g);
    }
    tail(want == got)
}

/// One line of floats: `got` are the bits a shader wrote; each within
/// `tol` of what was wanted.
fn near(name: &[u8], want: &[f32], got: &[u32], tol: f32) -> bool {
    say(b"  ");
    say(name);
    say(b": want");
    for w in want {
        say(b" ");
        float(*w);
    }
    say(b" got");
    for g in got {
        say(b" ");
        flt(*g);
    }
    let right = want.len() == got.len() && want.iter().zip(got).all(|(w, g)| {
        let d = f32::from_bits(*g) - w;
        d <= tol && -d <= tol
    });
    tail(right)
}

/// One line of bytes, each within `tol`.
fn bytes(name: &[u8], want: &[u8], got: &[u8], tol: u8) -> bool {
    say(b"  ");
    say(name);
    say(b": want");
    for w in want {
        say(b" ");
        number(*w as u64);
    }
    say(b" got");
    for g in got {
        say(b" ");
        number(*g as u64);
    }
    tail(want.len() == got.len() && want.iter().zip(got).all(|(w, g)| (*w as i32 - *g as i32).abs() <= tol as i32))
}

/// Every one of `n` values: all right, or how many were wrong and the
/// first of them.
fn sweep(name: &[u8], show: Show, n: usize, want: &dyn Fn(usize) -> u32, got: &dyn Fn(usize) -> u32) -> bool {
    let mut wrong = 0u64;
    let mut first = None;
    for k in 0..n {
        let (w, g) = (want(k), got(k));
        if w != g {
            wrong += 1;
            if first.is_none() {
                first = Some((k, w, g));
            }
        }
    }
    say(b"  ");
    say(name);
    say(b": ");
    match first {
        None => {
            say(b"all ");
            number(n as u64);
            say(b" as wanted (the first: want ");
            show(want(0));
            say(b" got ");
            show(got(0));
            say(b")");
        }
        Some((k, w, g)) => {
            number(wrong);
            say(b" of ");
            number(n as u64);
            say(b" wrong, the first number ");
            number(k as u64);
            say(b": want ");
            show(w);
            say(b" got ");
            show(g);
        }
    }
    tail(first.is_none())
}

// ---- calls that fail -----------------------------------------------------------

/// The code of the first call that failed in a case that then went on.
static FIRST_FAILED: AtomicU32 = AtomicU32::new(0);

/// A case stops at the first call that fails; the line above says which.
type R<T> = Result<T, ()>;

fn ok(r: vk::Result, code: u32, what: &[u8]) -> R<()> {
    if r == vk::Result::SUCCESS {
        return Ok(());
    }
    say(b"  WRONG: ");
    say(what);
    say(b" returned ");
    signed(r.as_raw() as i64);
    say(b"\n");
    let _ = FIRST_FAILED.compare_exchange(0, code, Ordering::Relaxed, Ordering::Relaxed);
    Err(())
}

/// A call without which nothing can run: the program says which and
/// stops.
fn check(r: vk::Result, code: u32, what: &[u8]) {
    if ok(r, code, what).is_err() {
        unsafe { ExitProcess(code) }
    }
}

fn words(bytes: &[u8]) -> Vec<u32> {
    bytes.chunks(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
}

// ---- the shaders -----------------------------------------------------------------

static VERT: &[u8] = include_bytes!("../shaders/quad.vert.spv");
static UBUF_FETCH: &[u8] = include_bytes!("../shaders/ubuf_fetch.frag.spv");
static UBUF_SIZE: &[u8] = include_bytes!("../shaders/ubuf_size.frag.spv");
static UBUF_UNORM: &[u8] = include_bytes!("../shaders/ubuf_unorm.frag.spv");
static UBUF_COMP: &[u8] = include_bytes!("../shaders/ubuf.comp.spv");
static SBUF_STORE: &[u8] = include_bytes!("../shaders/sbuf_store.comp.spv");
static SBUF_LOAD: &[u8] = include_bytes!("../shaders/sbuf_load.comp.spv");
static SBUF_RGBA8: &[u8] = include_bytes!("../shaders/sbuf_rgba8.comp.spv");
static SBUF_NOFMT: &[u8] = include_bytes!("../shaders/sbuf_nofmt.comp.spv");
static SBUF_READFMT: &[u8] = include_bytes!("../shaders/sbuf_readfmt.comp.spv");
static SSBO_ATOMIC: &[u8] = include_bytes!("../shaders/ssbo_atomic.comp.spv");
static TBUF_ATOMIC: &[u8] = include_bytes!("../shaders/tbuf_atomic.comp.spv");
static IMG_LAYER: &[u8] = include_bytes!("../shaders/img_layer.comp.spv");
static IMG_FETCH: &[u8] = include_bytes!("../shaders/img_fetch.comp.spv");
static IMG_R32F: &[u8] = include_bytes!("../shaders/img_r32f.comp.spv");
static IMG_3D: &[u8] = include_bytes!("../shaders/img_3d.comp.spv");
static IMG_ATOMIC: &[u8] = include_bytes!("../shaders/img_atomic.comp.spv");
static G_WRITE: &[u8] = include_bytes!("../shaders/g_write.comp.spv");
static G_READ: &[u8] = include_bytes!("../shaders/g_read.frag.spv");
static NULL_RW: &[u8] = include_bytes!("../shaders/null_rw.comp.spv");
static NULL_SAMPLE: &[u8] = include_bytes!("../shaders/null_sample.comp.spv");
static PSTORE: &[u8] = include_bytes!("../shaders/pstore.frag.spv");
static PSTORE_EARLY: &[u8] = include_bytes!("../shaders/pstore_early.frag.spv");
static PSTORE_READ: &[u8] = include_bytes!("../shaders/pstore_read.comp.spv");
static IMG_CUBE: &[u8] = include_bytes!("../shaders/img_cube.comp.spv");

// ---- names ---------------------------------------------------------------------------

type F = vk::Format;
type P = vk::PipelineStageFlags;
type A = vk::AccessFlags;
type BU = vk::BufferUsageFlags;
type IU = vk::ImageUsageFlags;
type T = vk::ImageType;
type V = vk::ImageViewType;
type D = vk::DescriptorType;

const UTB: D = D::UNIFORM_TEXEL_BUFFER;
const STB: D = D::STORAGE_TEXEL_BUFFER;
const SI: D = D::STORAGE_IMAGE;
const SSBO: D = D::STORAGE_BUFFER;
const CIS: D = D::COMBINED_IMAGE_SAMPLER;
const SIMG: D = D::SAMPLED_IMAGE;
const SMP: D = D::SAMPLER;
const CS: vk::ShaderStageFlags = vk::ShaderStageFlags::COMPUTE;
const FS: vk::ShaderStageFlags = vk::ShaderStageFlags::FRAGMENT;
const GENERAL: vk::ImageLayout = vk::ImageLayout::GENERAL;
const RGBA8: vk::Format = vk::Format::R8G8B8A8_UNORM;
/// Every pixel-shader case draws one pixel each of a linear target of this.
const TARGET: vk::Format = vk::Format::R32G32B32A32_UINT;
/// The depth format of case 9b.
const DEPTH: vk::Format = vk::Format::D32_SFLOAT;
/// What a buffer holds where nothing should have written.
const UNTOUCHED: u32 = 0xeeee_eeee;

// ---- the plumbing -------------------------------------------------------------------

/// One case's device: its queue, command buffer and descriptor pool, the
/// memory it allocated, and whether its channel hung.
struct Gpu {
    device: vk::Device,
    queue: vk::Queue,
    cmd: vk::CommandBuffer,
    pool: vk::DescriptorPool,
    memories: RefCell<Vec<vk::DeviceMemory>>,
    hung: Cell<bool>,
}

/// A device with everything the cases use turned on: robustness 2's
/// robust buffer access and null descriptors, maintenance 5 (buffer
/// usage flags 2 on a view), storage images read and written without a
/// format, stores from pixel shaders, cube arrays, dynamic rendering.
unsafe fn open(physical: vk::PhysicalDevice) -> R<Gpu> {
    let null = core::ptr::null();
    unsafe {
        let priority = [1.0f32];
        let qinfo = vk::DeviceQueueCreateInfo {
            queue_family_index: 0, queue_count: 1, p_queue_priorities: priority.as_ptr(), ..Default::default()
        };
        let mut robust = vk::PhysicalDeviceRobustness2FeaturesEXT {
            robust_buffer_access2: vk::TRUE, null_descriptor: vk::TRUE, ..Default::default()
        };
        let mut m5 = vk::PhysicalDeviceMaintenance5FeaturesKHR {
            p_next: &mut robust as *mut _ as *mut c_void, maintenance5: vk::TRUE, ..Default::default()
        };
        let mut v13 = vk::PhysicalDeviceVulkan13Features {
            p_next: &mut m5 as *mut _ as *mut c_void, dynamic_rendering: vk::TRUE, ..Default::default()
        };
        let features = vk::PhysicalDeviceFeatures {
            robust_buffer_access: vk::TRUE,
            image_cube_array: vk::TRUE,
            fragment_stores_and_atomics: vk::TRUE,
            shader_storage_image_read_without_format: vk::TRUE,
            shader_storage_image_write_without_format: vk::TRUE,
            ..Default::default()
        };
        let extensions = [c"VK_EXT_robustness2".as_ptr(), c"VK_KHR_maintenance5".as_ptr()];
        let dinfo = vk::DeviceCreateInfo {
            p_next: &mut v13 as *mut _ as *const c_void,
            queue_create_info_count: 1, p_queue_create_infos: &qinfo,
            enabled_extension_count: extensions.len() as u32, pp_enabled_extension_names: extensions.as_ptr(),
            p_enabled_features: &features,
            ..Default::default()
        };
        let mut device = vk::Device::null();
        ok(vkCreateDevice(physical, &dinfo, null, &mut device), 20, b"vkCreateDevice")?;
        let mut g = Gpu {
            device, queue: vk::Queue::null(), cmd: vk::CommandBuffer::null(), pool: vk::DescriptorPool::null(),
            memories: RefCell::new(Vec::new()), hung: Cell::new(false),
        };
        let mut rest = || -> R<()> {
            vkGetDeviceQueue(device, 0, 0, &mut g.queue);
            let mut pool = vk::CommandPool::null();
            // One command buffer, begun again for each submit of a case.
            ok(vkCreateCommandPool(device, &vk::CommandPoolCreateInfo {
                flags: vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER, ..Default::default() }, null, &mut pool),
               21, b"vkCreateCommandPool")?;
            ok(vkAllocateCommandBuffers(device, &vk::CommandBufferAllocateInfo {
                command_pool: pool, level: vk::CommandBufferLevel::PRIMARY, command_buffer_count: 1,
                ..Default::default() }, &mut g.cmd), 22, b"vkAllocateCommandBuffers")?;
            let sizes = [UTB, STB, SI, SSBO, CIS, SIMG, SMP]
                .map(|ty| vk::DescriptorPoolSize { ty, descriptor_count: 16 });
            ok(vkCreateDescriptorPool(device, &vk::DescriptorPoolCreateInfo {
                max_sets: 8, pool_size_count: sizes.len() as u32, p_pool_sizes: sizes.as_ptr(), ..Default::default() },
                null, &mut g.pool), 23, b"vkCreateDescriptorPool")
        };
        if rest().is_err() {
            vkDestroyDevice(device, null);
            return Err(());
        }
        Ok(g)
    }
}

/// The device goes, and its memory first - unless its channel hung, when
/// what the card might still be doing with that memory is not known.
unsafe fn close(g: Gpu) {
    unsafe {
        if !g.hung.get() {
            for m in g.memories.borrow().iter() {
                vkFreeMemory(g.device, *m, core::ptr::null());
            }
        }
        vkDestroyDevice(g.device, core::ptr::null());
    }
}

unsafe fn memory(g: &Gpu, req: &vk::MemoryRequirements) -> R<vk::DeviceMemory> {
    let mut m = vk::DeviceMemory::null();
    unsafe {
        ok(vkAllocateMemory(g.device, &vk::MemoryAllocateInfo {
            allocation_size: req.size, memory_type_index: 0, ..Default::default() }, core::ptr::null(), &mut m),
           25, b"vkAllocateMemory")?;
    }
    g.memories.borrow_mut().push(m);
    Ok(m)
}

/// A buffer both sides see, for `usage` and copies: the buffer and where
/// the program sees it.
unsafe fn buffer(g: &Gpu, bytes: u64, usage: vk::BufferUsageFlags) -> R<(vk::Buffer, *mut u8)> {
    let null = core::ptr::null();
    let mut b = vk::Buffer::null();
    unsafe {
        ok(vkCreateBuffer(g.device, &vk::BufferCreateInfo {
            size: bytes, usage: usage | BU::TRANSFER_SRC | BU::TRANSFER_DST, ..Default::default() }, null, &mut b),
           24, b"vkCreateBuffer")?;
        let mut req = vk::MemoryRequirements::default();
        vkGetBufferMemoryRequirements(g.device, b, &mut req);
        let m = memory(g, &req)?;
        ok(vkBindBufferMemory(g.device, b, m, 0), 26, b"vkBindBufferMemory")?;
        let mut p: *mut c_void = core::ptr::null_mut();
        ok(vkMapMemory(g.device, m, 0, bytes, vk::MemoryMapFlags::empty(), &mut p), 27, b"vkMapMemory")?;
        Ok((b, p as *mut u8))
    }
}

fn put32(p: *mut u8, word: usize, v: u32) {
    unsafe { (p as *mut u32).add(word).write_volatile(v) };
}

fn get32(p: *const u8, word: usize) -> u32 {
    unsafe { (p as *const u32).add(word).read_volatile() }
}

fn get16(p: *const u8, at: usize) -> u32 {
    unsafe { (p.add(at) as *const u16).read_volatile() as u32 }
}

fn get8(p: *const u8, at: usize) -> u8 {
    unsafe { p.add(at).read_volatile() }
}

fn fill32(p: *mut u8, n: usize, v: u32) {
    for k in 0..n {
        put32(p, k, v);
    }
}

/// A view of `range` bytes of a buffer at `offset`; with usage flags 2
/// in its chain when `usage2` is given, as DXVK makes them.
unsafe fn buffer_view(g: &Gpu, buffer: vk::Buffer, format: vk::Format, offset: u64, range: u64,
                      usage2: Option<vk::BufferUsageFlags2KHR>) -> R<vk::BufferView> {
    let u2 = vk::BufferUsageFlags2CreateInfoKHR { usage: usage2.unwrap_or_default(), ..Default::default() };
    let mut v = vk::BufferView::null();
    unsafe {
        ok(vkCreateBufferView(g.device, &vk::BufferViewCreateInfo {
            p_next: if usage2.is_some() { &u2 as *const _ as *const c_void } else { core::ptr::null() },
            buffer, format, offset, range, ..Default::default() }, core::ptr::null(), &mut v),
           28, b"vkCreateBufferView")?;
    }
    Ok(v)
}

/// An image of optimal tiling, its memory bound.
unsafe fn image(g: &Gpu, ty: vk::ImageType, format: vk::Format, extent: (u32, u32, u32), levels: u32, layers: u32,
                usage: vk::ImageUsageFlags) -> R<vk::Image> {
    unsafe { image_with(g, vk::ImageCreateFlags::empty(), ty, format, extent, levels, layers, usage) }
}

/// The same, made with `flags`.
#[allow(clippy::too_many_arguments)]
unsafe fn image_with(g: &Gpu, flags: vk::ImageCreateFlags, ty: vk::ImageType, format: vk::Format,
                     extent: (u32, u32, u32), levels: u32, layers: u32, usage: vk::ImageUsageFlags) -> R<vk::Image> {
    let mut i = vk::Image::null();
    unsafe {
        ok(vkCreateImage(g.device, &vk::ImageCreateInfo {
            flags, image_type: ty, format,
            extent: vk::Extent3D { width: extent.0, height: extent.1, depth: extent.2 },
            mip_levels: levels, array_layers: layers, samples: vk::SampleCountFlags::TYPE_1,
            tiling: vk::ImageTiling::OPTIMAL, usage, ..Default::default() }, core::ptr::null(), &mut i),
           29, b"vkCreateImage")?;
        let mut req = vk::MemoryRequirements::default();
        vkGetImageMemoryRequirements(g.device, i, &mut req);
        let m = memory(g, &req)?;
        ok(vkBindImageMemory(g.device, i, m, 0), 30, b"vkBindImageMemory")?;
    }
    Ok(i)
}

fn range(levels: (u32, u32), layers: (u32, u32)) -> vk::ImageSubresourceRange {
    range_of(vk::ImageAspectFlags::COLOR, levels, layers)
}

fn range_of(aspect: vk::ImageAspectFlags, levels: (u32, u32), layers: (u32, u32)) -> vk::ImageSubresourceRange {
    vk::ImageSubresourceRange {
        aspect_mask: aspect, base_mip_level: levels.0, level_count: levels.1,
        base_array_layer: layers.0, layer_count: layers.1,
    }
}

/// The aspect a view of `format` sees: depth for the one depth format
/// used here, else colour.
fn aspect_of(format: vk::Format) -> vk::ImageAspectFlags {
    if format == DEPTH { vk::ImageAspectFlags::DEPTH } else { vk::ImageAspectFlags::COLOR }
}

/// A view of levels (first, count) and layers (first, count); with a
/// VkImageViewUsageCreateInfo of `usage` in its chain when given (as DXVK
/// always does), else the view has the image's usage.
#[allow(clippy::too_many_arguments)]
unsafe fn view(g: &Gpu, image: vk::Image, ty: vk::ImageViewType, format: vk::Format, levels: (u32, u32),
               layers: (u32, u32), usage: Option<vk::ImageUsageFlags>) -> R<vk::ImageView> {
    let u = vk::ImageViewUsageCreateInfo { usage: usage.unwrap_or_default(), ..Default::default() };
    let mut v = vk::ImageView::null();
    unsafe {
        ok(vkCreateImageView(g.device, &vk::ImageViewCreateInfo {
            p_next: if usage.is_some() { &u as *const _ as *const c_void } else { core::ptr::null() },
            image, view_type: ty, format, subresource_range: range_of(aspect_of(format), levels, layers),
            ..Default::default() }, core::ptr::null(), &mut v), 31, b"vkCreateImageView")?;
    }
    Ok(v)
}

unsafe fn sampler(g: &Gpu) -> R<vk::Sampler> {
    let mut s = vk::Sampler::null();
    unsafe {
        ok(vkCreateSampler(g.device, &vk::SamplerCreateInfo {
            mag_filter: vk::Filter::NEAREST, min_filter: vk::Filter::NEAREST,
            mipmap_mode: vk::SamplerMipmapMode::NEAREST,
            address_mode_u: vk::SamplerAddressMode::CLAMP_TO_EDGE,
            address_mode_v: vk::SamplerAddressMode::CLAMP_TO_EDGE,
            address_mode_w: vk::SamplerAddressMode::CLAMP_TO_EDGE,
            min_lod: 0.0, max_lod: vk::LOD_CLAMP_NONE,
            ..Default::default() }, core::ptr::null(), &mut s), 32, b"vkCreateSampler")?;
    }
    Ok(s)
}

/// A set layout of one descriptor at each (binding, type), seen by
/// `stages`, and a pipeline layout of it with `push` bytes of push
/// constants.
unsafe fn set_layout(g: &Gpu, bindings: &[(u32, vk::DescriptorType)], stages: vk::ShaderStageFlags, push: u32)
                     -> R<(vk::DescriptorSetLayout, vk::PipelineLayout)> {
    let null = core::ptr::null();
    let b: Vec<vk::DescriptorSetLayoutBinding<'_>> = bindings.iter().map(|&(binding, descriptor_type)| {
        vk::DescriptorSetLayoutBinding { binding, descriptor_type, descriptor_count: 1, stage_flags: stages,
                                         ..Default::default() }
    }).collect();
    let mut set = vk::DescriptorSetLayout::null();
    let mut pl = vk::PipelineLayout::null();
    unsafe {
        ok(vkCreateDescriptorSetLayout(g.device, &vk::DescriptorSetLayoutCreateInfo {
            binding_count: b.len() as u32, p_bindings: b.as_ptr(), ..Default::default() }, null, &mut set),
           34, b"vkCreateDescriptorSetLayout")?;
        let pr = vk::PushConstantRange { stage_flags: stages, offset: 0, size: push };
        ok(vkCreatePipelineLayout(g.device, &vk::PipelineLayoutCreateInfo {
            set_layout_count: 1, p_set_layouts: &set,
            push_constant_range_count: (push > 0) as u32, p_push_constant_ranges: &pr,
            ..Default::default() }, null, &mut pl), 35, b"vkCreatePipelineLayout")?;
    }
    Ok((set, pl))
}

unsafe fn new_set(g: &Gpu, layout: vk::DescriptorSetLayout) -> R<vk::DescriptorSet> {
    let mut s = vk::DescriptorSet::null();
    unsafe {
        ok(vkAllocateDescriptorSets(g.device, &vk::DescriptorSetAllocateInfo {
            descriptor_pool: g.pool, descriptor_set_count: 1, p_set_layouts: &layout, ..Default::default() },
            &mut s), 36, b"vkAllocateDescriptorSets")?;
    }
    Ok(s)
}

/// A texel buffer descriptor, through pTexelBufferView.
unsafe fn write_texel(g: &Gpu, set: vk::DescriptorSet, binding: u32, ty: vk::DescriptorType, view: vk::BufferView) {
    let v = view;
    let w = vk::WriteDescriptorSet {
        dst_set: set, dst_binding: binding, descriptor_count: 1, descriptor_type: ty, p_texel_buffer_view: &v,
        ..Default::default()
    };
    unsafe { vkUpdateDescriptorSets(g.device, 1, &w, 0, core::ptr::null()) };
}

/// An image, sampler or image-and-sampler descriptor, in layout GENERAL.
unsafe fn write_image(g: &Gpu, set: vk::DescriptorSet, binding: u32, ty: vk::DescriptorType, view: vk::ImageView,
                      sampler: vk::Sampler) {
    let info = vk::DescriptorImageInfo { sampler, image_view: view, image_layout: GENERAL };
    let w = vk::WriteDescriptorSet {
        dst_set: set, dst_binding: binding, descriptor_count: 1, descriptor_type: ty, p_image_info: &info,
        ..Default::default()
    };
    unsafe { vkUpdateDescriptorSets(g.device, 1, &w, 0, core::ptr::null()) };
}

unsafe fn write_buffer(g: &Gpu, set: vk::DescriptorSet, binding: u32, buffer: vk::Buffer, range: u64) {
    let info = vk::DescriptorBufferInfo { buffer, offset: 0, range };
    let w = vk::WriteDescriptorSet {
        dst_set: set, dst_binding: binding, descriptor_count: 1, descriptor_type: SSBO, p_buffer_info: &info,
        ..Default::default()
    };
    unsafe { vkUpdateDescriptorSets(g.device, 1, &w, 0, core::ptr::null()) };
}

unsafe fn module(g: &Gpu, spirv: &[u8]) -> R<vk::ShaderModule> {
    let w = words(spirv);
    let mut m = vk::ShaderModule::null();
    unsafe {
        ok(vkCreateShaderModule(g.device, &vk::ShaderModuleCreateInfo {
            code_size: spirv.len(), p_code: w.as_ptr(), ..Default::default() }, core::ptr::null(), &mut m),
           33, b"vkCreateShaderModule")?;
    }
    Ok(m)
}

unsafe fn compute(g: &Gpu, layout: vk::PipelineLayout, spirv: &[u8]) -> R<vk::Pipeline> {
    let mut p = vk::Pipeline::null();
    unsafe {
        let m = module(g, spirv)?;
        let info = vk::ComputePipelineCreateInfo {
            stage: vk::PipelineShaderStageCreateInfo {
                stage: CS, module: m, p_name: c"main".as_ptr(), ..Default::default()
            },
            layout,
            ..Default::default()
        };
        ok(vkCreateComputePipelines(g.device, vk::PipelineCache::null(), 1, &info, core::ptr::null(), &mut p),
           37, b"vkCreateComputePipelines")?;
    }
    Ok(p)
}

/// A pipeline of the full-target triangle and the pixel shader `frag`,
/// drawing one R32G32B32A32_UINT target.
unsafe fn graphics(g: &Gpu, layout: vk::PipelineLayout, frag: &[u8]) -> R<vk::Pipeline> {
    unsafe { graphics_for(g, layout, frag, TARGET, false) }
}

/// The same, drawing a `colour` target - and, when `depth`, a D32_SFLOAT
/// attachment tested LESS, not written.
unsafe fn graphics_for(g: &Gpu, layout: vk::PipelineLayout, frag: &[u8], colour: vk::Format, depth: bool)
                       -> R<vk::Pipeline> {
    unsafe {
        let stages = [
            vk::PipelineShaderStageCreateInfo {
                stage: vk::ShaderStageFlags::VERTEX, module: module(g, VERT)?, p_name: c"main".as_ptr(),
                ..Default::default()
            },
            vk::PipelineShaderStageCreateInfo {
                stage: FS, module: module(g, frag)?, p_name: c"main".as_ptr(), ..Default::default()
            },
        ];
        let vertex_input = vk::PipelineVertexInputStateCreateInfo::default();
        let assembly = vk::PipelineInputAssemblyStateCreateInfo {
            topology: vk::PrimitiveTopology::TRIANGLE_LIST, ..Default::default()
        };
        let viewport_state = vk::PipelineViewportStateCreateInfo { viewport_count: 1, scissor_count: 1, ..Default::default() };
        let raster = vk::PipelineRasterizationStateCreateInfo {
            polygon_mode: vk::PolygonMode::FILL, cull_mode: vk::CullModeFlags::NONE, line_width: 1.0,
            ..Default::default()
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
        let mut rendering = vk::PipelineRenderingCreateInfo {
            color_attachment_count: 1, p_color_attachment_formats: &colour,
            depth_attachment_format: if depth { DEPTH } else { vk::Format::UNDEFINED },
            ..Default::default()
        };
        let depth_state = vk::PipelineDepthStencilStateCreateInfo {
            depth_test_enable: vk::TRUE, depth_write_enable: vk::FALSE, depth_compare_op: vk::CompareOp::LESS,
            min_depth_bounds: 0.0, max_depth_bounds: 1.0, ..Default::default()
        };
        let info = vk::GraphicsPipelineCreateInfo {
            p_next: &mut rendering as *mut _ as *const c_void,
            stage_count: 2, p_stages: stages.as_ptr(),
            p_vertex_input_state: &vertex_input, p_input_assembly_state: &assembly,
            p_viewport_state: &viewport_state, p_rasterization_state: &raster,
            p_multisample_state: &multisample, p_color_blend_state: &blend,
            p_depth_stencil_state: if depth { &depth_state } else { core::ptr::null() },
            p_dynamic_state: &dynamic_state, layout,
            ..Default::default()
        };
        let mut p = vk::Pipeline::null();
        ok(vkCreateGraphicsPipelines(g.device, vk::PipelineCache::null(), 1, &info, core::ptr::null(), &mut p),
           38, b"vkCreateGraphicsPipelines")?;
        Ok(p)
    }
}

/// The linear target, `width` pixels of one row, and where its first
/// row is seen (a linear target may be read through its own memory).
unsafe fn target(g: &Gpu, width: u32) -> R<(vk::Image, vk::ImageView, *const u8)> {
    unsafe { target_of(g, TARGET, width, 1).map(|(t, v, p, _)| (t, v, p)) }
}

/// A linear target of `format`, `width` x `height`: the image, its view,
/// where its first row is seen, and its row pitch.
unsafe fn target_of(g: &Gpu, format: vk::Format, width: u32, height: u32)
                    -> R<(vk::Image, vk::ImageView, *const u8, usize)> {
    let null = core::ptr::null();
    unsafe {
        let mut t = vk::Image::null();
        ok(vkCreateImage(g.device, &vk::ImageCreateInfo {
            image_type: T::TYPE_2D, format, extent: vk::Extent3D { width, height, depth: 1 },
            mip_levels: 1, array_layers: 1, samples: vk::SampleCountFlags::TYPE_1, tiling: vk::ImageTiling::LINEAR,
            usage: IU::COLOR_ATTACHMENT, ..Default::default() }, null, &mut t), 29, b"vkCreateImage (target)")?;
        let mut req = vk::MemoryRequirements::default();
        vkGetImageMemoryRequirements(g.device, t, &mut req);
        let m = memory(g, &req)?;
        ok(vkBindImageMemory(g.device, t, m, 0), 30, b"vkBindImageMemory (target)")?;
        let mut tl = vk::SubresourceLayout::default();
        vkGetImageSubresourceLayout(g.device, t, &vk::ImageSubresource {
            aspect_mask: vk::ImageAspectFlags::COLOR, mip_level: 0, array_layer: 0 }, &mut tl);
        let mut p: *mut c_void = core::ptr::null_mut();
        ok(vkMapMemory(g.device, m, 0, req.size, vk::MemoryMapFlags::empty(), &mut p), 27, b"vkMapMemory (target)")?;
        let v = view(g, t, V::TYPE_2D, format, (0, 1), (0, 1), None)?;
        Ok((t, v, (p as *const u8).add(tl.offset as usize), tl.row_pitch as usize))
    }
}

/// Pixel `k` of the target: four words.
fn pixel(at: *const u8, k: usize) -> [u32; 4] {
    [get32(at, 4 * k), get32(at, 4 * k + 1), get32(at, 4 * k + 2), get32(at, 4 * k + 3)]
}

unsafe fn begin(g: &Gpu) -> R<()> {
    unsafe {
        ok(vkBeginCommandBuffer(g.cmd, &vk::CommandBufferBeginInfo::default()), 40, b"vkBeginCommandBuffer")
    }
}

/// Submit and wait at most two seconds: a grid that faults leaves its
/// channel dead, and a wait without an end would hold the boot.
unsafe fn submit(g: &Gpu) -> R<()> {
    unsafe {
        ok(vkEndCommandBuffer(g.cmd), 41, b"vkEndCommandBuffer")?;
        let mut fence = vk::Fence::null();
        ok(vkCreateFence(g.device, &vk::FenceCreateInfo::default(), core::ptr::null(), &mut fence),
           43, b"vkCreateFence")?;
        ok(vkQueueSubmit(g.queue, 1, &vk::SubmitInfo {
            command_buffer_count: 1, p_command_buffers: &g.cmd, ..Default::default() }, fence),
           42, b"vkQueueSubmit")?;
        if vkWaitForFences(g.device, 1, &fence, vk::TRUE, 2_000_000_000) != vk::Result::SUCCESS {
            g.hung.set(true);
            say(b"  WRONG: the work did not finish in 2 s - it faulted or hung (the firmware's lines above say how)\n");
            return Err(());
        }
        Ok(())
    }
}

/// A memory barrier: what `src_access` wrote at `src` is seen by
/// `dst_access` at `dst`.
unsafe fn barrier(g: &Gpu, src: vk::PipelineStageFlags, dst: vk::PipelineStageFlags, src_access: vk::AccessFlags,
                  dst_access: vk::AccessFlags) {
    let mb = vk::MemoryBarrier { src_access_mask: src_access, dst_access_mask: dst_access, ..Default::default() };
    unsafe {
        vkCmdPipelineBarrier(g.cmd, src, dst, vk::DependencyFlags::empty(), 1, &mb, 0, core::ptr::null(), 0,
                             core::ptr::null());
    }
}

/// An image's first layout: from UNDEFINED to `layout`, every level and
/// layer, before `stage`'s `access`.
unsafe fn first_layout(g: &Gpu, image: vk::Image, layout: vk::ImageLayout, stage: vk::PipelineStageFlags,
                       access: vk::AccessFlags) {
    let b = vk::ImageMemoryBarrier {
        src_access_mask: A::empty(), dst_access_mask: access,
        old_layout: vk::ImageLayout::UNDEFINED, new_layout: layout,
        src_queue_family_index: vk::QUEUE_FAMILY_IGNORED, dst_queue_family_index: vk::QUEUE_FAMILY_IGNORED,
        image, subresource_range: range((0, vk::REMAINING_MIP_LEVELS), (0, vk::REMAINING_ARRAY_LAYERS)),
        ..Default::default()
    };
    unsafe {
        vkCmdPipelineBarrier(g.cmd, P::TOP_OF_PIPE, stage, vk::DependencyFlags::empty(), 0, core::ptr::null(), 0,
                             core::ptr::null(), 1, &b);
    }
}

unsafe fn clear(g: &Gpu, image: vk::Image, value: vk::ClearColorValue, levels: (u32, u32), layers: (u32, u32)) {
    unsafe { vkCmdClearColorImage(g.cmd, image, GENERAL, &value, 1, &range(levels, layers)) };
}

fn region(offset: u64, level: u32, layers: (u32, u32), extent: (u32, u32, u32)) -> vk::BufferImageCopy {
    vk::BufferImageCopy {
        buffer_offset: offset, buffer_row_length: 0, buffer_image_height: 0,
        image_subresource: vk::ImageSubresourceLayers {
            aspect_mask: vk::ImageAspectFlags::COLOR, mip_level: level, base_array_layer: layers.0,
            layer_count: layers.1,
        },
        image_offset: vk::Offset3D::default(),
        image_extent: vk::Extent3D { width: extent.0, height: extent.1, depth: extent.2 },
    }
}

/// Level `level`, layers (first, count), of `extent` copied to `offset`
/// of a buffer, tightly packed.
unsafe fn copy_out(g: &Gpu, image: vk::Image, buffer: vk::Buffer, offset: u64, level: u32, layers: (u32, u32),
                   extent: (u32, u32, u32)) {
    let r = region(offset, level, layers, extent);
    unsafe { vkCmdCopyImageToBuffer(g.cmd, image, GENERAL, buffer, 1, &r) };
}

unsafe fn copy_in(g: &Gpu, buffer: vk::Buffer, offset: u64, image: vk::Image, level: u32, extent: (u32, u32, u32)) {
    let r = region(offset, level, (0, 1), extent);
    unsafe { vkCmdCopyBufferToImage(g.cmd, buffer, image, GENERAL, 1, &r) };
}

unsafe fn dispatch(g: &Gpu, pipeline: vk::Pipeline, layout: vk::PipelineLayout, set: vk::DescriptorSet,
                   groups: (u32, u32, u32)) {
    unsafe {
        vkCmdBindPipeline(g.cmd, vk::PipelineBindPoint::COMPUTE, pipeline);
        vkCmdBindDescriptorSets(g.cmd, vk::PipelineBindPoint::COMPUTE, layout, 0, 1, &set, 0, core::ptr::null());
        vkCmdDispatch(g.cmd, groups.0, groups.1, groups.2);
    }
}

/// A pass over the target, cleared to 0xeeeeeeee in every channel.
unsafe fn begin_pass(g: &Gpu, image: vk::Image, view: vk::ImageView, width: u32) {
    unsafe {
        begin_pass_with(g, image, view, (width, 1), vk::ClearColorValue { uint32: [UNTOUCHED; 4] }, None);
    }
}

/// A pass over a `size` target cleared to `clear` - and, when given, a
/// depth attachment cleared to 0.
unsafe fn begin_pass_with(g: &Gpu, image: vk::Image, view: vk::ImageView, size: (u32, u32),
                          clear: vk::ClearColorValue, depth: Option<(vk::Image, vk::ImageView)>) {
    unsafe {
        first_layout(g, image, vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL, P::COLOR_ATTACHMENT_OUTPUT,
                     A::COLOR_ATTACHMENT_WRITE);
        let zs_layout = vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL;
        if let Some((zimage, _)) = depth {
            let b = vk::ImageMemoryBarrier {
                src_access_mask: A::empty(),
                dst_access_mask: A::DEPTH_STENCIL_ATTACHMENT_READ | A::DEPTH_STENCIL_ATTACHMENT_WRITE,
                old_layout: vk::ImageLayout::UNDEFINED, new_layout: zs_layout,
                src_queue_family_index: vk::QUEUE_FAMILY_IGNORED, dst_queue_family_index: vk::QUEUE_FAMILY_IGNORED,
                image: zimage, subresource_range: range_of(vk::ImageAspectFlags::DEPTH, (0, 1), (0, 1)),
                ..Default::default()
            };
            vkCmdPipelineBarrier(g.cmd, P::TOP_OF_PIPE, P::EARLY_FRAGMENT_TESTS | P::LATE_FRAGMENT_TESTS,
                                 vk::DependencyFlags::empty(), 0, core::ptr::null(), 0, core::ptr::null(), 1, &b);
        }
        let attachment = vk::RenderingAttachmentInfo {
            image_view: view, image_layout: vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
            load_op: vk::AttachmentLoadOp::CLEAR, store_op: vk::AttachmentStoreOp::STORE,
            clear_value: vk::ClearValue { color: clear },
            ..Default::default()
        };
        let zs = vk::RenderingAttachmentInfo {
            image_view: depth.map(|d| d.1).unwrap_or_default(), image_layout: zs_layout,
            load_op: vk::AttachmentLoadOp::CLEAR, store_op: vk::AttachmentStoreOp::DONT_CARE,
            clear_value: vk::ClearValue { depth_stencil: vk::ClearDepthStencilValue { depth: 0.0, stencil: 0 } },
            ..Default::default()
        };
        let whole = vk::Rect2D {
            offset: vk::Offset2D { x: 0, y: 0 }, extent: vk::Extent2D { width: size.0, height: size.1 }
        };
        vkCmdBeginRendering(g.cmd, &vk::RenderingInfo {
            render_area: whole, layer_count: 1, color_attachment_count: 1, p_color_attachments: &attachment,
            p_depth_attachment: if depth.is_some() { &zs } else { core::ptr::null() },
            ..Default::default()
        });
    }
}

/// The pass ends; what it drew is seen by the program.
unsafe fn end_pass(g: &Gpu) {
    unsafe {
        vkCmdEndRendering(g.cmd);
        barrier(g, P::COLOR_ATTACHMENT_OUTPUT, P::HOST, A::COLOR_ATTACHMENT_WRITE, A::HOST_READ);
    }
}

/// One pixel, x, of the target: `pipeline` with `set`, and `push` as
/// push constants when there are any.
unsafe fn draw(g: &Gpu, pipeline: vk::Pipeline, layout: vk::PipelineLayout, set: vk::DescriptorSet, x: u32,
               push: &[u32]) {
    unsafe {
        vkCmdBindPipeline(g.cmd, vk::PipelineBindPoint::GRAPHICS, pipeline);
        vkCmdBindDescriptorSets(g.cmd, vk::PipelineBindPoint::GRAPHICS, layout, 0, 1, &set, 0, core::ptr::null());
        if !push.is_empty() {
            vkCmdPushConstants(g.cmd, layout, FS, 0, (push.len() * 4) as u32, push.as_ptr() as *const c_void);
        }
        vkCmdSetViewport(g.cmd, 0, 1, &vk::Viewport {
            x: x as f32, y: 0.0, width: 1.0, height: 1.0, min_depth: 0.0, max_depth: 1.0 });
        vkCmdSetScissor(g.cmd, 0, 1, &vk::Rect2D {
            offset: vk::Offset2D { x: x as i32, y: 0 }, extent: vk::Extent2D { width: 1, height: 1 } });
        vkCmdDraw(g.cmd, 3, 1, 0, 0);
    }
}

/// vktex's palette: colour k, exact bytes, as a little-endian word.
const fn pal(k: u32) -> u32 {
    u32::from_le_bytes([((k * 37 + 20) & 0xff) as u8, ((255 - k * 29) & 0xff) as u8, ((k * 61 + 5) & 0xff) as u8, 255])
}

/// The float clear value that is exactly the bytes of `c`.
fn unorm_clear(c: u32) -> vk::ClearColorValue {
    let b = c.to_le_bytes();
    vk::ClearColorValue { float32: b.map(|x| x as f32 / 255.0) }
}

fn rgba8(r: u32, g: u32, b: u32, a: u32) -> u32 {
    r | g << 8 | b << 16 | a << 24
}

/// A float a shader wrote, as the byte UNORM would make of it.
fn to_byte(bits: u32) -> u8 {
    let f = f32::from_bits(bits);
    if f.is_nan() || f <= 0.0 { 0 } else if f >= 1.0 { 255 } else { (f * 255.0 + 0.5) as u8 }
}

/// A half float, for values exact in one (no rounding, no denormals).
fn half(f: f32) -> u16 {
    if f == 0.0 {
        return 0;
    }
    let bits = f.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exp = ((bits >> 23) & 0xff) as i32 - 127 + 15;
    let mant = ((bits >> 13) & 0x3ff) as u16;
    sign | (exp as u16) << 10 | mant
}

// ---- case 0: what is offered -----------------------------------------------------

#[inline(never)]
unsafe fn offered(physical: vk::PhysicalDevice) -> bool {
    type FF = vk::FormatFeatureFlags2;
    say(b"case 0: the features, limits and format features the cases use\n");
    unsafe {
        let mut robust = vk::PhysicalDeviceRobustness2FeaturesEXT::default();
        let mut f2 = vk::PhysicalDeviceFeatures2 { p_next: &mut robust as *mut _ as *mut c_void, ..Default::default() };
        vkGetPhysicalDeviceFeatures2(physical, &mut f2);
        let f = f2.features;
        let mut right = verdict(
            b"storage image read and write without format, fragment stores and atomics, robustBufferAccess2, nullDescriptor",
            dec, &[1, 1, 1, 1, 1],
            &[f.shader_storage_image_read_without_format, f.shader_storage_image_write_without_format,
              f.fragment_stores_and_atomics, robust.robust_buffer_access2, robust.null_descriptor]);
        let mut props = vk::PhysicalDeviceProperties::default();
        vkGetPhysicalDeviceProperties(physical, &mut props);
        right &= verdict(b"minTexelBufferOffsetAlignment, minStorageBufferOffsetAlignment", dec, &[16, 16],
                         &[props.limits.min_texel_buffer_offset_alignment as u32,
                           props.limits.min_storage_buffer_offset_alignment as u32]);
        // (format, buffer features wanted, optimal-tiling features wanted)
        let asks: [(&[u8], vk::Format, FF, FF); 8] = [
            (b"R32_UINT", F::R32_UINT, FF::UNIFORM_TEXEL_BUFFER | FF::STORAGE_TEXEL_BUFFER | FF::STORAGE_TEXEL_BUFFER_ATOMIC,
             FF::STORAGE_IMAGE | FF::STORAGE_IMAGE_ATOMIC),
            (b"R32_SINT", F::R32_SINT, FF::STORAGE_TEXEL_BUFFER | FF::STORAGE_TEXEL_BUFFER_ATOMIC,
             FF::STORAGE_IMAGE | FF::STORAGE_IMAGE_ATOMIC),
            (b"R8G8B8A8_UNORM", RGBA8, FF::UNIFORM_TEXEL_BUFFER | FF::STORAGE_TEXEL_BUFFER,
             FF::STORAGE_IMAGE | FF::SAMPLED_IMAGE),
            (b"R32G32B32_SFLOAT", F::R32G32B32_SFLOAT, FF::UNIFORM_TEXEL_BUFFER, FF::empty()),
            (b"R32G32B32A32_SFLOAT", F::R32G32B32A32_SFLOAT, FF::UNIFORM_TEXEL_BUFFER, FF::empty()),
            (b"R16G16B16A16_UINT", F::R16G16B16A16_UINT, FF::STORAGE_TEXEL_BUFFER | FF::STORAGE_WRITE_WITHOUT_FORMAT,
             FF::empty()),
            (b"R16G16_SFLOAT", F::R16G16_SFLOAT, FF::STORAGE_TEXEL_BUFFER | FF::STORAGE_READ_WITHOUT_FORMAT, FF::empty()),
            (b"R32_SFLOAT", F::R32_SFLOAT, FF::empty(), FF::STORAGE_IMAGE),
        ];
        for (name, format, buffer, optimal) in asks {
            let mut p3 = vk::FormatProperties3::default();
            let mut p2 = vk::FormatProperties2 { p_next: &mut p3 as *mut _ as *mut c_void, ..Default::default() };
            vkGetPhysicalDeviceFormatProperties2(physical, format, &mut p2);
            let good = p3.buffer_features.contains(buffer) && p3.optimal_tiling_features.contains(optimal);
            say(b"  offered: ");
            say(name);
            say(b": buffer ");
            hex(p3.buffer_features.as_raw());
            say(b" (wanted at least ");
            hex(buffer.as_raw());
            say(b"), optimal ");
            hex(p3.optimal_tiling_features.as_raw());
            say(b" (wanted at least ");
            hex(optimal.as_raw());
            say(b")");
            right &= tail(good);
        }
        right
    }
}

// ---- case 1: a uniform texel buffer in a pixel shader -------------------------

#[inline(never)]
unsafe fn case1(g: &Gpu) -> R<bool> {
    unsafe {
        // Words 0-63 are 1000 + 7i; word 64 is 0xf0b4400a, bytes 10 64
        // 180 240 - for the RGBA8 view; the rest 0.
        let (buf, p) = buffer(g, 512, BU::UNIFORM_TEXEL_BUFFER)?;
        for i in 0..128 {
            put32(p, i, if i < 64 { 1000 + 7 * i as u32 } else if i == 64 { 0xf0b4_400a } else { 0 });
        }
        let vu = buffer_view(g, buf, F::R32_UINT, 16, 240, Some(vk::BufferUsageFlags2KHR::UNIFORM_TEXEL_BUFFER))?;
        let vf = buffer_view(g, buf, RGBA8, 0, 512, None)?;
        let (sl, pl) = set_layout(g, &[(0, UTB), (1, UTB)], FS, 4)?;
        let set = new_set(g, sl)?;
        write_texel(g, set, 0, UTB, vu);
        write_texel(g, set, 1, UTB, vf);
        let fetch = graphics(g, pl, UBUF_FETCH)?;
        let size = graphics(g, pl, UBUF_SIZE)?;
        let unorm = graphics(g, pl, UBUF_UNORM)?;
        let (timg, tview, tp) = target(g, 4)?;
        begin(g)?;
        begin_pass(g, timg, tview, 4);
        draw(g, fetch, pl, set, 0, &[]);
        draw(g, size, pl, set, 1, &[]);
        draw(g, unorm, pl, set, 2, &[64]);
        draw(g, unorm, pl, set, 3, &[9]);
        end_pass(g);
        submit(g)?;
        let mut right = verdict(b"R32_UINT view at byte 16: texelFetch 0, 5, 59, and 60 (one past the end: 0)", dec,
                                &[1028, 1063, 1441, 0], &pixel(tp, 0));
        right &= verdict(b"textureSize of the R32_UINT view (240 bytes) and the RGBA8 view (512 bytes), 0, 0", dec,
                         &[60, 128, 0, 0], &pixel(tp, 1));
        let n = |b: [u8; 4]| b.map(|x| x as f32 / 255.0);
        right &= near(b"RGBA8 UNORM view, texel 64 (word 0xf0b4400a): 10 64 180 240 / 255", &n([10, 64, 180, 240]),
                      &pixel(tp, 2), 0.001);
        right &= near(b"RGBA8 UNORM view, texel 9 (word 4 + 5 = 1063 = 0x427): 39 4 0 0 / 255", &n([39, 4, 0, 0]),
                      &pixel(tp, 3), 0.001);
        Ok(right)
    }
}

// ---- case 2: uniform texel buffers in a compute shader -------------------------

#[inline(never)]
unsafe fn case2(g: &Gpu) -> R<bool> {
    unsafe {
        let (ubuf, up) = buffer(g, 256, BU::UNIFORM_TEXEL_BUFFER)?;
        for i in 0..64 {
            put32(up, i, 1000 + 7 * i as u32);
        }
        // Floats 0.25 + 0.5 j, j = 0..47.
        let (fbuf, fp) = buffer(g, 192, BU::UNIFORM_TEXEL_BUFFER)?;
        for j in 0..48 {
            put32(fp, j, (0.25 + 0.5 * j as f32).to_bits());
        }
        let (out, op) = buffer(g, 64, BU::STORAGE_BUFFER)?;
        fill32(op, 16, UNTOUCHED);
        let vu = buffer_view(g, ubuf, F::R32_UINT, 16, 240, None)?;
        let v4 = buffer_view(g, fbuf, F::R32G32B32A32_SFLOAT, 0, 192, None)?;
        let v3 = buffer_view(g, fbuf, F::R32G32B32_SFLOAT, 48, 132, None)?;
        let (sl, pl) = set_layout(g, &[(0, UTB), (1, UTB), (2, UTB), (3, SSBO)], CS, 0)?;
        let set = new_set(g, sl)?;
        write_texel(g, set, 0, UTB, vu);
        write_texel(g, set, 1, UTB, v4);
        write_texel(g, set, 2, UTB, v3);
        write_buffer(g, set, 3, out, 64);
        let pipe = compute(g, pl, UBUF_COMP)?;
        begin(g)?;
        dispatch(g, pipe, pl, set, (1, 1, 1));
        barrier(g, P::COMPUTE_SHADER, P::HOST, A::SHADER_WRITE, A::HOST_READ);
        submit(g)?;
        let w = |k: usize| get32(op, k);
        let mut right = verdict(b"R32_UINT view at byte 16: texelFetch 0, 5, 59, and 60 (one past the end: 0)", dec,
                                &[1028, 1063, 1441, 0], &[w(0), w(1), w(2), w(3)]);
        right &= verdict(b"textureSize of the R32_UINT (240 bytes), RGBA32F (192) and RGB32F (132) views", dec,
                         &[60, 12, 11], &[w(4), w(13), w(14)]);
        right &= near(b"R32G32B32A32_SFLOAT view, texel 2 (floats 8-11)", &[4.25, 4.75, 5.25, 5.75],
                      &[w(5), w(6), w(7), w(8)], 0.0);
        right &= near(b"R32G32B32_SFLOAT view at byte 48, texel 3 (floats 21-23, alpha 1)", &[10.75, 11.25, 11.75, 1.0],
                      &[w(9), w(10), w(11), w(12)], 0.0);
        Ok(right)
    }
}

// ---- case 3: storage texel buffers ------------------------------------------------

#[inline(never)]
unsafe fn case3(g: &Gpu) -> R<bool> {
    unsafe {
        let (sl, pl) = set_layout(g, &[(0, STB), (1, SSBO)], CS, 0)?;
        // r32ui: 256 texels at byte 32 of 1088, the words around them
        // untouched.
        let (abuf, ap) = buffer(g, 1088, BU::STORAGE_TEXEL_BUFFER)?;
        fill32(ap, 272, UNTOUCHED);
        let av = buffer_view(g, abuf, F::R32_UINT, 32, 1024, Some(vk::BufferUsageFlags2KHR::STORAGE_TEXEL_BUFFER))?;
        let (aout, aop) = buffer(g, 1040, BU::STORAGE_BUFFER)?;
        fill32(aop, 260, UNTOUCHED);
        // rgba8: 8 texels at byte 16.
        let (bbuf, bp) = buffer(g, 64, BU::STORAGE_TEXEL_BUFFER)?;
        fill32(bp, 16, UNTOUCHED);
        let bv = buffer_view(g, bbuf, RGBA8, 16, 32, None)?;
        // RGBA16_UINT, no format in the shader: 6 texels at byte 16.
        let (cbuf, cp) = buffer(g, 64, BU::STORAGE_TEXEL_BUFFER)?;
        fill32(cp, 16, UNTOUCHED);
        let cv = buffer_view(g, cbuf, F::R16G16B16A16_UINT, 16, 48, None)?;
        // R16G16_SFLOAT, no format in the shader: 8 texels at byte 16,
        // texel k = (k + 1.5, -(2k + 0.25)).
        let (dbuf, dp) = buffer(g, 64, BU::STORAGE_TEXEL_BUFFER)?;
        fill32(dp, 16, UNTOUCHED);
        for k in 0..8 {
            let (r, gg) = (half(k as f32 + 1.5), half(-(2.0 * k as f32 + 0.25)));
            put32(dp, 4 + k, r as u32 | (gg as u32) << 16);
        }
        let dv = buffer_view(g, dbuf, F::R16G16_SFLOAT, 16, 32, None)?;
        let (dout, dop) = buffer(g, 32, BU::STORAGE_BUFFER)?;
        fill32(dop, 8, UNTOUCHED);

        let sa = new_set(g, sl)?;
        write_texel(g, sa, 0, STB, av);
        write_buffer(g, sa, 1, aout, 1040);
        let sb = new_set(g, sl)?;
        write_texel(g, sb, 0, STB, bv);
        let sc = new_set(g, sl)?;
        write_texel(g, sc, 0, STB, cv);
        let sd = new_set(g, sl)?;
        write_texel(g, sd, 0, STB, dv);
        write_buffer(g, sd, 1, dout, 32);
        let store = compute(g, pl, SBUF_STORE)?;
        let load = compute(g, pl, SBUF_LOAD)?;
        let rgba = compute(g, pl, SBUF_RGBA8)?;
        let nofmt = compute(g, pl, SBUF_NOFMT)?;
        let readfmt = compute(g, pl, SBUF_READFMT)?;

        begin(g)?;
        dispatch(g, store, pl, sa, (4, 1, 1));
        barrier(g, P::COMPUTE_SHADER, P::COMPUTE_SHADER, A::SHADER_WRITE, A::SHADER_READ);
        dispatch(g, load, pl, sa, (4, 1, 1));
        dispatch(g, rgba, pl, sb, (1, 1, 1));
        dispatch(g, nofmt, pl, sc, (1, 1, 1));
        dispatch(g, readfmt, pl, sd, (1, 1, 1));
        barrier(g, P::COMPUTE_SHADER, P::HOST, A::SHADER_WRITE, A::HOST_READ);
        submit(g)?;

        let mut right = sweep(b"r32ui imageStore of i*i + 3, 256 texels, read from the buffer's memory", dec, 256,
                              &|k| (k * k + 3) as u32, &|k| get32(ap, 8 + k));
        right &= verdict(b"the words either side of the r32ui view untouched", hx, &[UNTOUCHED, UNTOUCHED],
                         &[get32(ap, 7), get32(ap, 264)]);
        right &= sweep(b"r32ui imageLoad after a barrier, texel 255 - i, plus 1", dec, 256,
                       &|k| ((255 - k) * (255 - k) + 4) as u32, &|k| get32(aop, 4 + k));
        right &= verdict(b"imageSize of the r32ui view", dec, &[256], &[get32(aop, 0)]);
        right &= bytes(b"rgba8 imageStore of (0.25, 0.5, 0.75, 1) at texel 1", &[64, 128, 191, 255],
                       &[get8(bp, 20), get8(bp, 21), get8(bp, 22), get8(bp, 23)], 1);
        right &= bytes(b"rgba8 texels 0 and 2 untouched", &[0xee; 8],
                       &[get8(bp, 16), get8(bp, 17), get8(bp, 18), get8(bp, 19),
                         get8(bp, 24), get8(bp, 25), get8(bp, 26), get8(bp, 27)], 0);
        right &= verdict(b"no-format imageStore into RGBA16_UINT, texel 2", dec, &[1111, 2222, 3333, 4444],
                         &[get16(cp, 32), get16(cp, 34), get16(cp, 36), get16(cp, 38)]);
        right &= verdict(b"RGBA16_UINT texels 1 and 3 untouched", hx, &[0xeeee; 8],
                         &[get16(cp, 24), get16(cp, 26), get16(cp, 28), get16(cp, 30),
                           get16(cp, 40), get16(cp, 42), get16(cp, 44), get16(cp, 46)]);
        right &= near(b"no-format imageLoad from R16G16_SFLOAT, texel 3", &[4.5, -6.25, 0.0, 1.0],
                      &[get32(dop, 0), get32(dop, 1), get32(dop, 2), get32(dop, 3)], 0.0);
        right &= verdict(b"imageSize of the R16G16_SFLOAT view", dec, &[8], &[get32(dop, 4)]);
        Ok(right)
    }
}

// ---- case 4: atomics, as DXVK maps UAVs ------------------------------------------

#[inline(never)]
unsafe fn case4(g: &Gpu) -> R<bool> {
    unsafe {
        // (a) A storage buffer: counter, 128 returned values, 128 plain
        // stores.
        let (abuf, ap) = buffer(g, 1028, BU::STORAGE_BUFFER)?;
        fill32(ap, 257, UNTOUCHED);
        put32(ap, 0, 0);
        let (asl, apl) = set_layout(g, &[(0, SSBO)], CS, 0)?;
        let aset = new_set(g, asl)?;
        write_buffer(g, aset, 0, abuf, 1028);
        let apipe = compute(g, apl, SSBO_ATOMIC)?;

        // (b) Storage texel buffers: u, six R32_UINT texels at byte 16
        // with sentinels around them; s, two R32_SINT texels.
        let (ubuf, up) = buffer(g, 48, BU::STORAGE_TEXEL_BUFFER)?;
        let sentinel = 0x5e5e_5e5e;
        for (k, v) in [sentinel, sentinel, sentinel, sentinel, 0, 0xaaaa, 42, 0xffff_ffff, 0, 0x1234_5678,
                       sentinel, sentinel].iter().enumerate() {
            put32(up, k, *v);
        }
        let uv = buffer_view(g, ubuf, F::R32_UINT, 16, 24, Some(vk::BufferUsageFlags2KHR::STORAGE_TEXEL_BUFFER))?;
        let (sbuf, sp) = buffer(g, 8, BU::STORAGE_TEXEL_BUFFER)?;
        put32(sp, 0, -1000i32 as u32);
        put32(sp, 1, 50);
        let sv = buffer_view(g, sbuf, F::R32_SINT, 0, 8, None)?;
        let (out, op) = buffer(g, 1536, BU::STORAGE_BUFFER)?;
        fill32(op, 384, UNTOUCHED);
        let (bsl, bpl) = set_layout(g, &[(0, STB), (1, STB), (2, SSBO)], CS, 0)?;
        let bset = new_set(g, bsl)?;
        write_texel(g, bset, 0, STB, uv);
        write_texel(g, bset, 1, STB, sv);
        write_buffer(g, bset, 2, out, 1536);
        let bpipe = compute(g, bpl, TBUF_ATOMIC)?;

        begin(g)?;
        dispatch(g, apipe, apl, aset, (2, 1, 1));
        dispatch(g, bpipe, bpl, bset, (2, 1, 1));
        barrier(g, P::COMPUTE_SHADER, P::HOST, A::SHADER_WRITE, A::HOST_READ);
        submit(g)?;

        // Returned values: their sum, their largest, and how many
        // different ones below `n` there were.
        let tally = |at: *const u8, first: usize, n: usize| {
            let mut seen = [false; 128];
            let (mut sum, mut max, mut distinct) = (0u32, 0u32, 0u32);
            for k in 0..n {
                let v = get32(at, first + k);
                sum = sum.wrapping_add(v);
                max = max.max(v);
                if (v as usize) < n && !seen[v as usize] {
                    seen[v as usize] = true;
                    distinct += 1;
                }
            }
            [sum, max, distinct]
        };
        let mut right = verdict(b"storage buffer atomicAdd 1 from 128 threads: the counter", dec, &[128], &[get32(ap, 0)]);
        right &= verdict(b"storage buffer atomicAdd returned: sum, largest, different values below 128", dec,
                         &[8128, 127, 128], &tally(ap, 1, 128));
        right &= sweep(b"storage buffer plain stores 3i + 1", dec, 128, &|k| 3 * k as u32 + 1, &|k| get32(ap, 129 + k));

        right &= verdict(b"texel buffer imageAtomicAdd 1 from 128 threads on u[0]", dec, &[128], &[get32(up, 4)]);
        right &= verdict(b"imageAtomicAdd returned: sum, largest, different values below 128", dec, &[8128, 127, 128],
                         &tally(op, 0, 128));
        // Exchange: the returned values and the final one are 0xaaaa and
        // 700..827, each exactly once.
        let mut seen = [0u32; 129];
        let mut strays = 0u32;
        let final1 = get32(up, 5);
        for v in (0..128).map(|k| get32(op, 256 + k)).chain(core::iter::once(final1)) {
            match v {
                0xaaaa => seen[128] += 1,
                700..=827 => seen[v as usize - 700] += 1,
                _ => strays += 1,
            }
        }
        let once = seen.iter().filter(|n| **n == 1).count() as u32;
        let twice = seen.iter().filter(|n| **n > 1).count() as u32;
        right &= verdict(b"imageAtomicExchange 700 + i on u[1] (0xaaaa): final in 700..827, values seen once, twice, strays",
                         dec, &[1, 129, 0, 0], &[(700..=827).contains(&final1) as u32, once, twice, strays]);
        let mut winners = 0u32;
        let mut winner = u32::MAX;
        let mut others = 0u32;
        for k in 0..128u32 {
            let v = get32(op, 128 + k as usize);
            if v == k {
                winners += 1;
                winner = k;
            } else if v != 42 && v != 1042 {
                others += 1;
            }
        }
        right &= verdict(b"imageAtomicCompSwap(i, 1000 + i) on u[2] (42): final, threads whose compare held, which, strays",
                         dec, &[1042, 1, 42, 0], &[get32(up, 6), winners, winner, others]);
        right &= verdict(b"imageAtomicAnd / Or / Xor on u[3], u[4], u[5]", hx, &[0xffff_0000, 0x00ff_ff00, 0xedcb_a988],
                         &[get32(up, 7), get32(up, 8), get32(up, 9)]);
        right &= verdict(b"r32i imageAtomicMax i - 100 on s[0] (-1000), imageAtomicMin -3i on s[1] (50)", int,
                         &[27, -381i32 as u32], &[get32(sp, 0), get32(sp, 1)]);
        right &= verdict(b"the words either side of u's view untouched", hx, &[sentinel, sentinel],
                         &[get32(up, 3), get32(up, 10)]);
        Ok(right)
    }
}

// ---- case 5a: a storage image at a level and a layer ---------------------------

#[inline(never)]
unsafe fn case5a(g: &Gpu) -> R<bool> {
    unsafe {
        let usage = IU::STORAGE | IU::SAMPLED | IU::TRANSFER_SRC | IU::TRANSFER_DST;
        let img = image(g, T::TYPE_2D, RGBA8, (16, 16, 1), 3, 4, usage)?;
        let vw = view(g, img, V::TYPE_2D, RGBA8, (1, 1), (2, 1), Some(IU::STORAGE))?;
        let varr = view(g, img, V::TYPE_2D_ARRAY, RGBA8, (2, 1), (1, 3), None)?;
        let vs = view(g, img, V::TYPE_2D_ARRAY, RGBA8, (0, 3), (0, 4), Some(IU::SAMPLED))?;
        let smp = sampler(g)?;
        let (out, op) = buffer(g, 64, BU::STORAGE_BUFFER)?;
        fill32(op, 16, UNTOUCHED);
        let (rb, rp) = buffer(g, 1600, BU::empty())?;
        let (sl, pl) = set_layout(g, &[(0, SI), (1, SI), (2, SSBO), (3, CIS)], CS, 0)?;
        let set = new_set(g, sl)?;
        write_image(g, set, 0, SI, vw, vk::Sampler::null());
        write_image(g, set, 1, SI, varr, vk::Sampler::null());
        write_buffer(g, set, 2, out, 64);
        write_image(g, set, 3, CIS, vs, smp);
        let write = compute(g, pl, IMG_LAYER)?;
        let fetch = compute(g, pl, IMG_FETCH)?;
        // Level l, layer L cleared to palette colour 4l + L.
        let col = |l: u32, layer: u32| pal(4 * l + layer);

        begin(g)?;
        first_layout(g, img, GENERAL, P::TRANSFER, A::TRANSFER_WRITE);
        for l in 0..3 {
            for layer in 0..4 {
                clear(g, img, unorm_clear(col(l, layer)), (l, 1), (layer, 1));
            }
        }
        barrier(g, P::TRANSFER, P::COMPUTE_SHADER, A::TRANSFER_WRITE, A::SHADER_READ | A::SHADER_WRITE);
        dispatch(g, write, pl, set, (1, 1, 1));
        barrier(g, P::COMPUTE_SHADER, P::COMPUTE_SHADER | P::TRANSFER, A::SHADER_WRITE, A::SHADER_READ | A::TRANSFER_READ);
        dispatch(g, fetch, pl, set, (1, 1, 1));
        copy_out(g, img, rb, 0, 1, (2, 1), (8, 8, 1));
        copy_out(g, img, rb, 256, 1, (1, 1), (8, 8, 1));
        copy_out(g, img, rb, 512, 0, (2, 1), (16, 16, 1));
        copy_out(g, img, rb, 1536, 2, (2, 1), (4, 4, 1));
        barrier(g, P::COMPUTE_SHADER | P::TRANSFER, P::HOST, A::SHADER_WRITE | A::TRANSFER_WRITE, A::HOST_READ);
        submit(g)?;

        let mut right = sweep(b"imageStore into level 1 layer 2: 8x8 texels (16x, 16y, 200, 255)", rgba, 64,
                              &|k| rgba8(16 * (k % 8) as u32, 16 * (k / 8) as u32, 200, 255), &|k| get32(rp, k));
        right &= sweep(b"level 1 layer 1 untouched: its clear", rgba, 64, &|_| col(1, 1), &|k| get32(rp, 64 + k));
        right &= sweep(b"level 0 layer 2 untouched: its clear", rgba, 256, &|_| col(0, 2), &|k| get32(rp, 128 + k));
        right &= sweep(b"level 2 layer 2 untouched: its clear", rgba, 16, &|_| col(2, 2), &|k| get32(rp, 384 + k));
        let fetched = |w: usize| [to_byte(get32(op, w)), to_byte(get32(op, w + 1)), to_byte(get32(op, w + 2)),
                                  to_byte(get32(op, w + 3))];
        right &= bytes(b"texelFetch level 1 layer 2 texel (3, 5) through a sampled 2D-array view", &[48, 80, 200, 255],
                       &fetched(8), 0);
        right &= bytes(b"texelFetch level 1 layer 2 texel (7, 0) through a sampled 2D-array view", &[112, 0, 200, 255],
                       &fetched(12), 0);
        right &= verdict(b"imageSize of the 2D storage view of level 1 layer 2", dec, &[8, 8],
                         &[get32(op, 0), get32(op, 1)]);
        right &= verdict(b"imageSize of the 2D-array storage view of level 2 layers 1-3", dec, &[4, 4, 3],
                         &[get32(op, 4), get32(op, 5), get32(op, 6)]);
        Ok(right)
    }
}

// ---- case 5b: imageLoad r32f at level 1 of a mipped image --------------------

#[inline(never)]
unsafe fn case5b(g: &Gpu) -> R<bool> {
    unsafe {
        let img = image(g, T::TYPE_2D, F::R32_SFLOAT, (8, 8, 1), 2, 1, IU::STORAGE | IU::TRANSFER_DST)?;
        let v = view(g, img, V::TYPE_2D, F::R32_SFLOAT, (1, 1), (0, 1), None)?;
        // Level 0 all 7777; level 1 texel (x, y) 100 + x + y/4.
        let (st, sp) = buffer(g, 320, BU::empty())?;
        fill32(sp, 64, 7777.0f32.to_bits());
        let want = |k: usize| (100.0 + (k % 4) as f32 + 0.25 * (k / 4) as f32).to_bits();
        for k in 0..16 {
            put32(sp, 64 + k, want(k));
        }
        let (out, op) = buffer(g, 72, BU::STORAGE_BUFFER)?;
        fill32(op, 18, UNTOUCHED);
        let (sl, pl) = set_layout(g, &[(0, SI), (1, SSBO)], CS, 0)?;
        let set = new_set(g, sl)?;
        write_image(g, set, 0, SI, v, vk::Sampler::null());
        write_buffer(g, set, 1, out, 72);
        let pipe = compute(g, pl, IMG_R32F)?;

        begin(g)?;
        first_layout(g, img, GENERAL, P::TRANSFER, A::TRANSFER_WRITE);
        copy_in(g, st, 0, img, 0, (8, 8, 1));
        copy_in(g, st, 256, img, 1, (4, 4, 1));
        barrier(g, P::TRANSFER, P::COMPUTE_SHADER, A::TRANSFER_WRITE, A::SHADER_READ);
        dispatch(g, pipe, pl, set, (1, 1, 1));
        barrier(g, P::COMPUTE_SHADER, P::HOST, A::SHADER_WRITE, A::HOST_READ);
        submit(g)?;

        let mut right = sweep(b"r32f imageLoad of level 1 (4x4, 100 + x + y/4; level 0 is 7777)", flt, 16, &want,
                              &|k| get32(op, k));
        right &= verdict(b"imageSize of the level 1 view", dec, &[4, 4], &[get32(op, 16), get32(op, 17)]);
        Ok(right)
    }
}

// ---- case 5c: a 3D storage view of one level ------------------------------------

#[inline(never)]
unsafe fn case5c(g: &Gpu) -> R<bool> {
    unsafe {
        let img = image(g, T::TYPE_3D, F::R32_UINT, (8, 8, 8), 2, 1, IU::STORAGE | IU::TRANSFER_SRC | IU::TRANSFER_DST)?;
        let v = view(g, img, V::TYPE_3D, F::R32_UINT, (1, 1), (0, 1), Some(IU::STORAGE))?;
        let (out, op) = buffer(g, 16, BU::STORAGE_BUFFER)?;
        fill32(op, 4, UNTOUCHED);
        let (rb, rp) = buffer(g, 2304, BU::empty())?;
        let (sl, pl) = set_layout(g, &[(0, SI), (1, SSBO)], CS, 0)?;
        let set = new_set(g, sl)?;
        write_image(g, set, 0, SI, v, vk::Sampler::null());
        write_buffer(g, set, 1, out, 16);
        let pipe = compute(g, pl, IMG_3D)?;

        begin(g)?;
        first_layout(g, img, GENERAL, P::TRANSFER, A::TRANSFER_WRITE);
        clear(g, img, vk::ClearColorValue { uint32: [0xdead, 0, 0, 0] }, (0, 2), (0, 1));
        barrier(g, P::TRANSFER, P::COMPUTE_SHADER, A::TRANSFER_WRITE, A::SHADER_WRITE);
        dispatch(g, pipe, pl, set, (1, 1, 1));
        barrier(g, P::COMPUTE_SHADER, P::TRANSFER, A::SHADER_WRITE, A::TRANSFER_READ);
        copy_out(g, img, rb, 0, 1, (0, 1), (4, 4, 4));
        copy_out(g, img, rb, 256, 0, (0, 1), (8, 8, 8));
        barrier(g, P::COMPUTE_SHADER | P::TRANSFER, P::HOST, A::SHADER_WRITE | A::TRANSFER_WRITE, A::HOST_READ);
        submit(g)?;

        let mut right = sweep(b"3D imageStore into level 1, 4x4x4 texels x + 10y + 100z", dec, 64,
                              &|k| (k % 4 + 10 * (k / 4 % 4) + 100 * (k / 16)) as u32, &|k| get32(rp, k));
        right &= sweep(b"level 0, 8x8x8, untouched: its clear 0xdead", hx, 512, &|_| 0xdead, &|k| get32(rp, 64 + k));
        right &= verdict(b"imageSize of the 3D view of level 1", dec, &[4, 4, 4],
                         &[get32(op, 0), get32(op, 1), get32(op, 2)]);
        Ok(right)
    }
}

// ---- case 6: image atomics --------------------------------------------------------

#[inline(never)]
unsafe fn case6(g: &Gpu) -> R<bool> {
    unsafe {
        let usage = IU::STORAGE | IU::TRANSFER_SRC | IU::TRANSFER_DST;
        let u = image(g, T::TYPE_2D, F::R32_UINT, (8, 8, 1), 1, 3, usage)?;
        let s = image(g, T::TYPE_2D, F::R32_SINT, (4, 4, 1), 1, 1, usage)?;
        let uv = view(g, u, V::TYPE_2D_ARRAY, F::R32_UINT, (0, 1), (0, 3), Some(IU::STORAGE))?;
        let sv = view(g, s, V::TYPE_2D, F::R32_SINT, (0, 1), (0, 1), None)?;
        let (out, op) = buffer(g, 1024, BU::STORAGE_BUFFER)?;
        fill32(op, 256, UNTOUCHED);
        let (rb, rp) = buffer(g, 832, BU::empty())?;
        let (sl, pl) = set_layout(g, &[(0, SI), (1, SI), (2, SSBO)], CS, 0)?;
        let set = new_set(g, sl)?;
        write_image(g, set, 0, SI, uv, vk::Sampler::null());
        write_image(g, set, 1, SI, sv, vk::Sampler::null());
        write_buffer(g, set, 2, out, 1024);
        let pipe = compute(g, pl, IMG_ATOMIC)?;

        begin(g)?;
        first_layout(g, u, GENERAL, P::TRANSFER, A::TRANSFER_WRITE);
        first_layout(g, s, GENERAL, P::TRANSFER, A::TRANSFER_WRITE);
        clear(g, u, vk::ClearColorValue { uint32: [0; 4] }, (0, 1), (0, 3));
        clear(g, s, vk::ClearColorValue { int32: [-500, 0, 0, 0] }, (0, 1), (0, 1));
        barrier(g, P::TRANSFER, P::COMPUTE_SHADER, A::TRANSFER_WRITE, A::SHADER_READ | A::SHADER_WRITE);
        dispatch(g, pipe, pl, set, (4, 1, 1));
        barrier(g, P::COMPUTE_SHADER, P::TRANSFER, A::SHADER_WRITE, A::TRANSFER_READ);
        copy_out(g, u, rb, 0, 0, (0, 3), (8, 8, 1));
        copy_out(g, s, rb, 768, 0, (0, 1), (4, 4, 1));
        barrier(g, P::COMPUTE_SHADER | P::TRANSFER, P::HOST, A::SHADER_WRITE | A::TRANSFER_WRITE, A::HOST_READ);
        submit(g)?;

        let at = 4 * 8 + 3;
        let mut right = verdict(b"imageAtomicAdd 1 x256 at (3, 4) of layer 1: that texel in layers 0, 1, 2", dec,
                                &[0, 256, 0], &[get32(rp, at), get32(rp, 64 + at), get32(rp, 128 + at)]);
        right &= sweep(b"every texel of the three layers (256 at layer 1 (3, 4), else 0)", dec, 192,
                       &|k| if k == 64 + at { 256 } else { 0 }, &|k| get32(rp, k));
        let sw = |k: usize| get32(rp, 192 + k);
        right &= verdict(b"r32i imageAtomicMax i - 200 at (1, 2), cleared -500", int, &[55], &[sw(2 * 4 + 1)]);
        let mut winners = 0u32;
        let mut winner = u32::MAX;
        let mut others = 0u32;
        for k in 0..256i32 {
            let v = get32(op, k as usize) as i32;
            if v == -2 * k - 300 {
                winners += 1;
                winner = k as u32;
            } else if v != -500 && v != 4100 {
                others += 1;
            }
        }
        right &= verdict(b"r32i imageAtomicCompSwap(-2i - 300, 4000 + i) at (3, 0): final, threads whose compare held, which, strays",
                         dec, &[4100, 1, 100, 0], &[sw(3), winners, winner, others]);
        right &= sweep(b"every texel of the r32i image (55 at (1, 2), 4100 at (3, 0), else -500)", int, 16,
                       &|k| match k { 9 => 55, 3 => 4100, _ => -500i32 as u32 }, &sw);
        Ok(right)
    }
}

// ---- case 7: compute writes, a barrier, a pixel shader reads ------------------

/// What an update template reads for case 7's compute set: a storage
/// texel buffer (a VkBufferView) and a storage image (a
/// VkDescriptorImageInfo), as DXVK lays them out.
#[repr(C)]
struct Case7Data {
    texels: vk::BufferView,
    image: vk::DescriptorImageInfo,
}

#[inline(never)]
unsafe fn case7(g: &Gpu) -> R<bool> {
    unsafe {
        let (buf, p) = buffer(g, 64, BU::STORAGE_TEXEL_BUFFER | BU::UNIFORM_TEXEL_BUFFER)?;
        fill32(p, 16, 0x7777);
        let stv = buffer_view(g, buf, F::R32_UINT, 0, 64, None)?;
        let utv = buffer_view(g, buf, F::R32_UINT, 0, 64, Some(vk::BufferUsageFlags2KHR::UNIFORM_TEXEL_BUFFER))?;
        let img = image(g, T::TYPE_2D, RGBA8, (4, 4, 1), 1, 1, IU::STORAGE | IU::SAMPLED | IU::TRANSFER_DST)?;
        let siv = view(g, img, V::TYPE_2D, RGBA8, (0, 1), (0, 1), Some(IU::STORAGE))?;
        let sav = view(g, img, V::TYPE_2D, RGBA8, (0, 1), (0, 1), Some(IU::SAMPLED))?;
        let smp = sampler(g)?;

        let (csl, cpl) = set_layout(g, &[(0, STB), (1, SI)], CS, 0)?;
        let cset = new_set(g, csl)?;
        let entries = [
            vk::DescriptorUpdateTemplateEntry {
                dst_binding: 0, dst_array_element: 0, descriptor_count: 1, descriptor_type: STB,
                offset: core::mem::offset_of!(Case7Data, texels), stride: core::mem::size_of::<vk::BufferView>(),
            },
            vk::DescriptorUpdateTemplateEntry {
                dst_binding: 1, dst_array_element: 0, descriptor_count: 1, descriptor_type: SI,
                offset: core::mem::offset_of!(Case7Data, image),
                stride: core::mem::size_of::<vk::DescriptorImageInfo>(),
            },
        ];
        let mut template = vk::DescriptorUpdateTemplate::null();
        ok(vkCreateDescriptorUpdateTemplate(g.device, &vk::DescriptorUpdateTemplateCreateInfo {
            descriptor_update_entry_count: entries.len() as u32, p_descriptor_update_entries: entries.as_ptr(),
            template_type: vk::DescriptorUpdateTemplateType::DESCRIPTOR_SET, descriptor_set_layout: csl,
            ..Default::default() }, core::ptr::null(), &mut template), 39, b"vkCreateDescriptorUpdateTemplate")?;
        let data = Case7Data {
            texels: stv,
            image: vk::DescriptorImageInfo { sampler: vk::Sampler::null(), image_view: siv, image_layout: GENERAL },
        };
        vkUpdateDescriptorSetWithTemplate(g.device, cset, template, &data as *const _ as *const c_void);
        let cpipe = compute(g, cpl, G_WRITE)?;

        let (gsl, gpl) = set_layout(g, &[(0, UTB), (1, SIMG), (2, SMP)], FS, 16)?;
        let gset = new_set(g, gsl)?;
        write_texel(g, gset, 0, UTB, utv);
        write_image(g, gset, 1, SIMG, sav, vk::Sampler::null());
        write_image(g, gset, 2, SMP, vk::ImageView::null(), smp);
        let gpipe = graphics(g, gpl, G_READ)?;
        let (timg, tview, tp) = target(g, 2)?;

        begin(g)?;
        first_layout(g, img, GENERAL, P::TRANSFER, A::TRANSFER_WRITE);
        clear(g, img, unorm_clear(rgba8(1, 2, 3, 255)), (0, 1), (0, 1));
        barrier(g, P::TRANSFER, P::COMPUTE_SHADER, A::TRANSFER_WRITE, A::SHADER_WRITE);
        dispatch(g, cpipe, cpl, cset, (1, 1, 1));
        barrier(g, P::COMPUTE_SHADER, P::FRAGMENT_SHADER | P::HOST, A::SHADER_WRITE, A::SHADER_READ | A::HOST_READ);
        begin_pass(g, timg, tview, 2);
        draw(g, gpipe, gpl, gset, 0, &[11, 2, 3, 0]);
        draw(g, gpipe, gpl, gset, 1, &[4, 1, 0, 0]);
        end_pass(g);
        submit(g)?;

        let mut right = sweep(b"the storage texel buffer's memory: 5000 + 3i (it was 0x7777)", dec, 16,
                              &|k| 5000 + 3 * k as u32, &|k| get32(p, k));
        right &= verdict(b"pixel shader after the barrier: texel 11, image (2, 3) as bytes (it was 1 2 3)", dec,
                         &[5033, 130, 180, 95], &pixel(tp, 0));
        right &= verdict(b"pixel shader after the barrier: texel 4, image (1, 0) as bytes (it was 1 2 3)", dec,
                         &[5012, 80, 60, 91], &pixel(tp, 1));
        Ok(right)
    }
}

// ---- case 8: null descriptors ---------------------------------------------------

#[inline(never)]
unsafe fn case8(g: &Gpu) -> R<bool> {
    unsafe {
        let (sl, pl) = set_layout(g, &[(0, SI), (1, STB), (2, SSBO), (3, SIMG), (4, SMP)], CS, 0)?;
        let smp = sampler(g)?;
        let rw = compute(g, pl, NULL_RW)?;
        let sample = compute(g, pl, NULL_SAMPLE)?;
        let mut right = true;
        for explicit in [false, true] {
            let (out, op) = buffer(g, 48, BU::STORAGE_BUFFER)?;
            fill32(op, 12, UNTOUCHED);
            let set = new_set(g, sl)?;
            write_buffer(g, set, 2, out, 48);
            write_image(g, set, 4, SMP, vk::ImageView::null(), smp);
            // Unwritten, the bindings are what the set was allocated as;
            // written, they are VK_NULL_HANDLE, as DXVK writes an unbound
            // slot.
            if explicit {
                write_image(g, set, 0, SI, vk::ImageView::null(), vk::Sampler::null());
                write_texel(g, set, 1, STB, vk::BufferView::null());
                write_image(g, set, 3, SIMG, vk::ImageView::null(), vk::Sampler::null());
            }
            let how: &[u8] = if explicit { b"written VK_NULL_HANDLE" } else { b"never written" };
            begin(g)?;
            dispatch(g, rw, pl, set, (1, 1, 1));
            barrier(g, P::COMPUTE_SHADER, P::HOST, A::SHADER_WRITE, A::HOST_READ);
            submit(g)?;
            say(b"  storage image and storage texel buffer ");
            say(how);
            say(b":\n");
            right &= verdict(b"  loads (+5, +7), loads after stores of 99 (+11, +13), the marker after", hx,
                             &[5, 7, 11, 13, 0xc0ffee], &[get32(op, 0), get32(op, 1), get32(op, 2), get32(op, 3),
                                                          get32(op, 4)]);
            begin(g)?;
            dispatch(g, sample, pl, set, (1, 1, 1));
            barrier(g, P::COMPUTE_SHADER, P::HOST, A::SHADER_WRITE, A::HOST_READ);
            submit(g)?;
            say(b"  sampled image ");
            say(how);
            say(b", a later dispatch:\n");
            right &= near(b"  texelFetch", &[0.0, 0.0, 0.0, 0.0], &[get32(op, 8), get32(op, 9), get32(op, 10),
                                                                     get32(op, 11)], 0.0);
            right &= verdict(b"  the marker after it", hx, &[0xbeef], &[get32(op, 5)]);
        }
        Ok(right)
    }
}

// ---- cases 9 and 9b: stores from a pixel shader, read by compute ---------------

/// One draw over a 4x4 RGBA8 linear target whose pixel shader stores
/// 100x + y + 7 into a 4x4 R32_UINT storage image (cleared to 0xdead) and
/// adds 1 to a counter in a storage texel buffer; a barrier from the
/// pixel shader to compute; a compute shader loads all 16 texels and the
/// counter; a barrier to transfer and a copy of the image out. When
/// `early`, the shader has early fragment tests and a D32_SFLOAT
/// attachment cleared to 0 is tested LESS - every fragment fails before
/// the shader runs, so the image, the counter and the target keep what
/// they had.
#[inline(never)]
unsafe fn pixel_stores(g: &Gpu, early: bool) -> R<bool> {
    unsafe {
        let img = image(g, T::TYPE_2D, F::R32_UINT, (4, 4, 1), 1, 1, IU::STORAGE | IU::TRANSFER_SRC | IU::TRANSFER_DST)?;
        let iv = view(g, img, V::TYPE_2D, F::R32_UINT, (0, 1), (0, 1), Some(IU::STORAGE))?;
        let (cbuf, cp) = buffer(g, 16, BU::STORAGE_TEXEL_BUFFER)?;
        fill32(cp, 4, 0);
        let cv = buffer_view(g, cbuf, F::R32_UINT, 0, 16, None)?;
        let (out, op) = buffer(g, 68, BU::STORAGE_BUFFER)?;
        fill32(op, 17, UNTOUCHED);
        let (rb, rp) = buffer(g, 64, BU::empty())?;
        let (sl, pl) = set_layout(g, &[(0, SI), (1, STB), (2, SSBO)], FS | CS, 0)?;
        let set = new_set(g, sl)?;
        write_image(g, set, 0, SI, iv, vk::Sampler::null());
        write_texel(g, set, 1, STB, cv);
        write_buffer(g, set, 2, out, 68);
        let shade = graphics_for(g, pl, if early { PSTORE_EARLY } else { PSTORE }, RGBA8, early)?;
        let read = compute(g, pl, PSTORE_READ)?;
        let (timg, tview, tp, pitch) = target_of(g, RGBA8, 4, 4)?;
        let depth = if early {
            let z = image(g, T::TYPE_2D, DEPTH, (4, 4, 1), 1, 1, IU::DEPTH_STENCIL_ATTACHMENT)?;
            Some((z, view(g, z, V::TYPE_2D, DEPTH, (0, 1), (0, 1), None)?))
        } else {
            None
        };
        let cleared = rgba8(10, 20, 30, 40);

        begin(g)?;
        first_layout(g, img, GENERAL, P::TRANSFER, A::TRANSFER_WRITE);
        clear(g, img, vk::ClearColorValue { uint32: [0xdead, 0, 0, 0] }, (0, 1), (0, 1));
        barrier(g, P::TRANSFER, P::FRAGMENT_SHADER, A::TRANSFER_WRITE, A::SHADER_READ | A::SHADER_WRITE);
        begin_pass_with(g, timg, tview, (4, 4), unorm_clear(cleared), depth);
        vkCmdBindPipeline(g.cmd, vk::PipelineBindPoint::GRAPHICS, shade);
        vkCmdBindDescriptorSets(g.cmd, vk::PipelineBindPoint::GRAPHICS, pl, 0, 1, &set, 0, core::ptr::null());
        vkCmdSetViewport(g.cmd, 0, 1, &vk::Viewport {
            x: 0.0, y: 0.0, width: 4.0, height: 4.0, min_depth: 0.0, max_depth: 1.0 });
        vkCmdSetScissor(g.cmd, 0, 1, &vk::Rect2D {
            offset: vk::Offset2D { x: 0, y: 0 }, extent: vk::Extent2D { width: 4, height: 4 } });
        vkCmdDraw(g.cmd, 3, 1, 0, 0);
        end_pass(g);
        barrier(g, P::FRAGMENT_SHADER, P::COMPUTE_SHADER, A::SHADER_WRITE, A::SHADER_READ);
        dispatch(g, read, pl, set, (1, 1, 1));
        barrier(g, P::COMPUTE_SHADER, P::TRANSFER, A::SHADER_WRITE, A::TRANSFER_READ);
        copy_out(g, img, rb, 0, 0, (0, 1), (4, 4, 1));
        barrier(g, P::COMPUTE_SHADER | P::TRANSFER, P::HOST, A::SHADER_WRITE | A::TRANSFER_WRITE, A::HOST_READ);
        submit(g)?;

        let want = |k: usize| if early { 0xdead } else { (100 * (k % 4) + k / 4 + 7) as u32 };
        let count = if early { 0 } else { 16 };
        let mut right = sweep(if early { b"compute imageLoad after the pixel-shader barrier: all still 0xdead" }
                              else { b"compute imageLoad after the pixel-shader barrier: 100x + y + 7" },
                              dec, 16, &want, &|k| get32(op, k));
        right &= verdict(b"the counter, by compute imageLoad and in the texel buffer's memory", dec, &[count, count],
                         &[get32(op, 16), get32(cp, 0)]);
        right &= sweep(b"the storage image copied out after a compute-to-transfer barrier", dec, 16, &want,
                       &|k| get32(rp, k));
        let colour = if early { cleared } else { rgba8(51, 102, 153, 255) };
        right &= sweep(if early { b"the colour target: its clear, every pixel" }
                       else { b"the colour target: the shader's colour, every pixel" }, rgba, 16, &|_| colour,
                       &|k| get32(tp.add(k / 4 * pitch), k % 4));
        Ok(right)
    }
}

unsafe fn case9(g: &Gpu) -> R<bool> {
    unsafe { pixel_stores(g, false) }
}

unsafe fn case9b(g: &Gpu) -> R<bool> {
    unsafe { pixel_stores(g, true) }
}

// ---- case 10: cube, cube-array and 1D-array storage views --------------------

#[inline(never)]
unsafe fn case10(g: &Gpu) -> R<bool> {
    unsafe {
        let usage = IU::STORAGE | IU::TRANSFER_SRC | IU::TRANSFER_DST;
        let cube = image_with(g, vk::ImageCreateFlags::CUBE_COMPATIBLE, T::TYPE_2D, F::R32_UINT, (8, 8, 1), 1, 12,
                              usage)?;
        let vc = view(g, cube, V::CUBE, F::R32_UINT, (0, 1), (0, 6), Some(IU::STORAGE))?;
        let vca = view(g, cube, V::CUBE_ARRAY, F::R32_UINT, (0, 1), (0, 12), None)?;
        let line = image(g, T::TYPE_1D, F::R32_UINT, (16, 1, 1), 1, 3, usage)?;
        let vl = view(g, line, V::TYPE_1D_ARRAY, F::R32_UINT, (0, 1), (0, 3), None)?;
        let (out, op) = buffer(g, 48, BU::STORAGE_BUFFER)?;
        fill32(op, 12, UNTOUCHED);
        let (rb, rp) = buffer(g, 3264, BU::empty())?;
        let (sl, pl) = set_layout(g, &[(0, SI), (1, SI), (2, SI), (3, SSBO)], CS, 0)?;
        let set = new_set(g, sl)?;
        write_image(g, set, 0, SI, vc, vk::Sampler::null());
        write_image(g, set, 1, SI, vca, vk::Sampler::null());
        write_image(g, set, 2, SI, vl, vk::Sampler::null());
        write_buffer(g, set, 3, out, 48);
        let pipe = compute(g, pl, IMG_CUBE)?;

        begin(g)?;
        first_layout(g, cube, GENERAL, P::TRANSFER, A::TRANSFER_WRITE);
        first_layout(g, line, GENERAL, P::TRANSFER, A::TRANSFER_WRITE);
        let was = vk::ClearColorValue { uint32: [0x1111, 0, 0, 0] };
        clear(g, cube, was, (0, 1), (0, 12));
        clear(g, line, was, (0, 1), (0, 3));
        barrier(g, P::TRANSFER, P::COMPUTE_SHADER, A::TRANSFER_WRITE, A::SHADER_WRITE);
        dispatch(g, pipe, pl, set, (1, 1, 1));
        barrier(g, P::COMPUTE_SHADER, P::TRANSFER, A::SHADER_WRITE, A::TRANSFER_READ);
        copy_out(g, cube, rb, 0, 0, (0, 12), (8, 8, 1));
        copy_out(g, line, rb, 3072, 0, (0, 3), (16, 1, 1));
        barrier(g, P::COMPUTE_SHADER | P::TRANSFER, P::HOST, A::SHADER_WRITE | A::TRANSFER_WRITE, A::HOST_READ);
        submit(g)?;

        // Layer 4 (face 4) starts at word 256; texel (x, y) is 8y + x.
        let (at12, at21) = (256 + 2 * 8 + 1, 256 + 8 + 2);
        let mut right = verdict(b"imageSize of the cube storage view (layers 0-5)", dec, &[8, 8],
                                &[get32(op, 0), get32(op, 1)]);
        right &= verdict(b"imageSize of the cube-array storage view (12 layers: two cubes)", dec, &[8, 8, 2],
                         &[get32(op, 4), get32(op, 5), get32(op, 6)]);
        right &= verdict(b"imageSize of the 1D-array storage view (16 wide, 3 layers)", dec, &[16, 3],
                         &[get32(op, 8), get32(op, 9)]);
        right &= verdict(b"cube imageStore at (1, 2) of face 4: layer 4 texels (1, 2) and (2, 1)", hx,
                         &[0x4444, 0x1111], &[get32(rp, at12), get32(rp, at21)]);
        right &= sweep(b"every texel of the 12 layers (0x4444 at layer 4 (1, 2), else 0x1111)", hx, 768,
                       &|k| if k == at12 { 0x4444 } else { 0x1111 }, &|k| get32(rp, k));
        right &= sweep(b"1D-array imageStore at texel 5 of layer 2: every texel of the 3 layers", hx, 48,
                       &|k| if k == 2 * 16 + 5 { 0x5252 } else { 0x1111 }, &|k| get32(rp, 768 + k));
        Ok(right)
    }
}

// ---- the cases, each on a device of its own ------------------------------------

type Case = unsafe fn(&Gpu) -> R<bool>;

static CASES: [(&[u8], Case); 13] = [
    (b"case 1: a uniform texel buffer in a pixel shader", case1),
    (b"case 2: uniform texel buffers in a compute shader", case2),
    (b"case 3: storage texel buffers - r32ui, rgba8, no format written, no format read", case3),
    (b"case 4: atomics on a storage buffer and on storage texel buffers", case4),
    (b"case 5a: a storage image at level 1, layer 2 of an arrayed, mipped RGBA8 image", case5a),
    (b"case 5b: imageLoad r32f at level 1 of a mipped image a copy filled", case5b),
    (b"case 5c: a 3D storage view of level 1 of a 3D image", case5c),
    (b"case 6: image atomics on a 2D-array r32ui image and a 2D r32i image", case6),
    (b"case 7: compute writes a texel buffer and an image, a barrier, a pixel shader reads them", case7),
    (b"case 8: null descriptors - storage image, storage texel buffer, sampled image", case8),
    (b"case 9: stores and an atomic from a pixel shader, a barrier, read by compute", case9),
    (b"case 9b: the same with early fragment tests and a depth test every fragment fails", case9b),
    (b"case 10: cube, cube-array and 1D-array storage views - sizes and stores", case10),
];

unsafe fn run(physical: vk::PhysicalDevice, name: &[u8], case: Case) -> bool {
    say(name);
    say(b"\n");
    unsafe {
        let Ok(g) = open(physical) else {
            say(b"  WRONG: no device for this case\n");
            return false;
        };
        let right = match case(&g) {
            Ok(right) => right,
            Err(()) => {
                say(b"  WRONG: the case stopped at the line above\n");
                false
            }
        };
        close(g);
        right
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn start() -> ! {
    say(b"vktexel: texel buffers, storage images and image atomics through Muninn's driver - every case read back\n");
    let null = core::ptr::null();
    unsafe {
        let app = vk::ApplicationInfo {
            p_application_name: c"vktexel".as_ptr(),
            api_version: vk::make_api_version(0, 1, 3, 0),
            ..Default::default()
        };
        let mut instance = vk::Instance::null();
        check(vkCreateInstance(&vk::InstanceCreateInfo { p_application_info: &app, ..Default::default() },
                               null, &mut instance), 10, b"vkCreateInstance");
        let mut n = 1u32;
        let mut physical = vk::PhysicalDevice::null();
        check(vkEnumeratePhysicalDevices(instance, &mut n, &mut physical), 11, b"vkEnumeratePhysicalDevices");
        // A plain device first, to tell no card from a broken case.
        {
            let priority = [1.0f32];
            let q = vk::DeviceQueueCreateInfo {
                queue_family_index: 0, queue_count: 1, p_queue_priorities: priority.as_ptr(), ..Default::default()
            };
            let mut probe = vk::Device::null();
            let r = vkCreateDevice(physical, &vk::DeviceCreateInfo {
                queue_create_info_count: 1, p_queue_create_infos: &q, ..Default::default() }, null, &mut probe);
            if r == vk::Result::ERROR_INITIALIZATION_FAILED {
                say(b"  no device - no card here, or no desktop on it.\n");
                ExitProcess(3);
            }
            check(r, 12, b"vkCreateDevice");
            vkDestroyDevice(probe, null);
        }

        let mut right = offered(physical);
        let mut cases_right = 0u32;
        for (name, case) in CASES.iter() {
            let r = run(physical, name, *case);
            cases_right += r as u32;
            right &= r;
        }
        say(b"  cases right: ");
        number(cases_right as u64);
        say(b" of ");
        number(CASES.len() as u64);
        say(b"\n");
        let failed = FIRST_FAILED.load(Ordering::Relaxed);
        if failed != 0 {
            say(b"  WRONG: a call failed (see the lines above); the exit code is the first one's\n");
            ExitProcess(failed);
        }
        if right {
            say(b"  every texel buffer, storage image and atomic case as worked out by hand\n");
            ExitProcess(0)
        }
        say(b"  WRONG: a case came back other than worked out - see the lines above\n");
        ExitProcess(5)
    }
}
