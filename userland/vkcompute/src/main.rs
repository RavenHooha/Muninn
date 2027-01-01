//! Compute shaders and storage buffers on Muninn's Vulkan driver,
//! proved by readback.
//!
//! Two cases, every value worked out by hand and printed as wanted and
//! got, so one boot settles it:
//!
//! - **reduce**: four workgroups of 64 threads over a storage buffer of
//!   256 words, word i holding i + 1 (and 0xdeadbeef past the 1 KiB the
//!   descriptor's range allows). Each workgroup sums its words times the
//!   push constant 3 in shared memory - a tree, BAR.SYNC a level - and
//!   thread 0 stores the sum: 3 * (4096 g + 2080) for workgroup g. Every
//!   thread also adds its word atomically into a total, 32896 (the sum
//!   of 1..=256). Thread 0 of the grid writes the group count (4, from
//!   the dispatch), the source's array length (256, from its range), a
//!   word read past the range (0, not 0xdeadbeef - the bounds check),
//!   and stores past the destination's 64-byte range, which must leave
//!   0xdeadbeef where it would have landed.
//! - **palette**: a compute shader of four threads writes four colours
//!   and a selector into a storage buffer; a barrier; then a draw whose
//!   pixel shader reads that buffer picks a colour per 32x32 quadrant of
//!   a 64x64 target: entry (quadrant xor 1). The buffer's words and the
//!   four quadrants' pixels are read back.
//!
//! Before them, the steps: one kind of instruction more at a time, then
//! the barrier's failure taken apart (7 to 23), and four that are about
//! registers. **24 and 25**: a record of 80 words loaded whole from a
//! uniform buffer read by address and read through branches and loops -
//! compiled as the driver compiles now, the loads made again where they
//! are read, and compiled to hold them; every thread's answer worked
//! out here. **26 and 27**: one grid run with its threads' register
//! count declared higher and higher, and the card's own time for each
//! run - threads that wait on memory, and threads that wait on nothing
//! - to see what a register costs on this card.
//!
//! Exit codes: 0 every value right; 3 no card or no desktop; 5 a value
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
    fn GetTickCount() -> u32;
}

type Cb = *const c_void;

#[link(name = "vulkan-1", kind = "raw-dylib")]
unsafe extern "system" {
    fn vkCreateInstance(info: *const vk::InstanceCreateInfo<'_>, cb: Cb, out: *mut vk::Instance) -> vk::Result;
    fn vkEnumeratePhysicalDevices(i: vk::Instance, n: *mut u32, out: *mut vk::PhysicalDevice) -> vk::Result;
    fn vkCreateDevice(p: vk::PhysicalDevice, info: *const vk::DeviceCreateInfo<'_>, cb: Cb,
                      out: *mut vk::Device) -> vk::Result;
    fn vkGetDeviceQueue(d: vk::Device, family: u32, index: u32, out: *mut vk::Queue);
    fn vkCreateImageView(d: vk::Device, info: *const vk::ImageViewCreateInfo<'_>, cb: Cb,
                         out: *mut vk::ImageView) -> vk::Result;
    fn vkCreateShaderModule(d: vk::Device, info: *const vk::ShaderModuleCreateInfo<'_>, cb: Cb,
                            out: *mut vk::ShaderModule) -> vk::Result;
    fn vkCreateDescriptorSetLayout(d: vk::Device, info: *const vk::DescriptorSetLayoutCreateInfo<'_>, cb: Cb,
                                   out: *mut vk::DescriptorSetLayout) -> vk::Result;
    fn vkCreateDescriptorPool(d: vk::Device, info: *const vk::DescriptorPoolCreateInfo<'_>, cb: Cb,
                              out: *mut vk::DescriptorPool) -> vk::Result;
    fn vkAllocateDescriptorSets(d: vk::Device, info: *const vk::DescriptorSetAllocateInfo<'_>,
                                out: *mut vk::DescriptorSet) -> vk::Result;
    fn vkUpdateDescriptorSets(d: vk::Device, writes: u32, w: *const vk::WriteDescriptorSet<'_>,
                              copies: u32, c: *const vk::CopyDescriptorSet<'_>);
    fn vkCreatePipelineLayout(d: vk::Device, info: *const vk::PipelineLayoutCreateInfo<'_>, cb: Cb,
                              out: *mut vk::PipelineLayout) -> vk::Result;
    fn vkCreateGraphicsPipelines(d: vk::Device, cache: vk::PipelineCache, n: u32,
                                 infos: *const vk::GraphicsPipelineCreateInfo<'_>, cb: Cb,
                                 out: *mut vk::Pipeline) -> vk::Result;
    fn vkCreateComputePipelines(d: vk::Device, cache: vk::PipelineCache, n: u32,
                                infos: *const vk::ComputePipelineCreateInfo<'_>, cb: Cb,
                                out: *mut vk::Pipeline) -> vk::Result;
    fn vkCreateBuffer(d: vk::Device, info: *const vk::BufferCreateInfo<'_>, cb: Cb, out: *mut vk::Buffer) -> vk::Result;
    fn vkGetBufferMemoryRequirements(d: vk::Device, b: vk::Buffer, out: *mut vk::MemoryRequirements);
    fn vkAllocateMemory(d: vk::Device, info: *const vk::MemoryAllocateInfo<'_>, cb: Cb,
                        out: *mut vk::DeviceMemory) -> vk::Result;
    fn vkBindBufferMemory(d: vk::Device, b: vk::Buffer, m: vk::DeviceMemory, offset: u64) -> vk::Result;
    fn vkFreeMemory(d: vk::Device, m: vk::DeviceMemory, cb: Cb);
    fn vkDestroyBuffer(d: vk::Device, b: vk::Buffer, cb: Cb);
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
    fn vkCmdBindDescriptorSets(c: vk::CommandBuffer, point: vk::PipelineBindPoint, layout: vk::PipelineLayout,
                               first: u32, n: u32, sets: *const vk::DescriptorSet, dynamic: u32, offsets: *const u32);
    fn vkCmdPushConstants(c: vk::CommandBuffer, layout: vk::PipelineLayout, stages: vk::ShaderStageFlags,
                          offset: u32, size: u32, values: *const c_void);
    fn vkCmdDispatch(c: vk::CommandBuffer, x: u32, y: u32, z: u32);
    fn vkCmdPipelineBarrier(c: vk::CommandBuffer, src: vk::PipelineStageFlags, dst: vk::PipelineStageFlags,
                            dep: vk::DependencyFlags, m: u32, mb: *const vk::MemoryBarrier<'_>,
                            b: u32, bb: *const vk::BufferMemoryBarrier<'_>, i: u32,
                            ib: *const vk::ImageMemoryBarrier<'_>);
    fn vkCmdSetViewport(c: vk::CommandBuffer, first: u32, n: u32, v: *const vk::Viewport);
    fn vkCmdSetScissor(c: vk::CommandBuffer, first: u32, n: u32, r: *const vk::Rect2D);
    fn vkCmdDraw(c: vk::CommandBuffer, vertices: u32, instances: u32, first: u32, first_instance: u32);
    fn vkQueueSubmit(q: vk::Queue, n: u32, s: *const vk::SubmitInfo<'_>, fence: vk::Fence) -> vk::Result;
    fn vkQueueWaitIdle(q: vk::Queue) -> vk::Result;
    fn vkGetPhysicalDeviceMemoryProperties(p: vk::PhysicalDevice, out: *mut vk::PhysicalDeviceMemoryProperties);
    fn vkCmdCopyBuffer(c: vk::CommandBuffer, src: vk::Buffer, dst: vk::Buffer, n: u32, r: *const vk::BufferCopy);
    fn vkCmdFillBuffer(c: vk::CommandBuffer, b: vk::Buffer, offset: u64, size: u64, value: u32);
    fn vkCreateImage(d: vk::Device, info: *const vk::ImageCreateInfo<'_>, cb: Cb, out: *mut vk::Image) -> vk::Result;
    fn vkGetImageMemoryRequirements(d: vk::Device, i: vk::Image, out: *mut vk::MemoryRequirements);
    fn vkBindImageMemory(d: vk::Device, i: vk::Image, m: vk::DeviceMemory, offset: u64) -> vk::Result;
    fn vkGetImageSubresourceLayout(d: vk::Device, i: vk::Image, s: *const vk::ImageSubresource,
                                   out: *mut vk::SubresourceLayout);
    fn vkDestroyDevice(d: vk::Device, cb: Cb);
    fn vkCreateFence(d: vk::Device, info: *const vk::FenceCreateInfo<'_>, cb: Cb, out: *mut vk::Fence) -> vk::Result;
    fn vkWaitForFences(d: vk::Device, n: u32, fences: *const vk::Fence, all: vk::Bool32, timeout: u64) -> vk::Result;
    fn vkCreateQueryPool(d: vk::Device, info: *const vk::QueryPoolCreateInfo<'_>, cb: Cb,
                         out: *mut vk::QueryPool) -> vk::Result;
    fn vkGetQueryPoolResults(d: vk::Device, p: vk::QueryPool, first: u32, n: u32, size: usize, data: *mut c_void,
                             stride: u64, flags: vk::QueryResultFlags) -> vk::Result;
    fn vkCmdResetQueryPool(c: vk::CommandBuffer, p: vk::QueryPool, first: u32, n: u32);
    fn vkCmdWriteTimestamp(c: vk::CommandBuffer, stage: vk::PipelineStageFlags, p: vk::QueryPool, q: u32);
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

static REDUCE: &[u8] = include_bytes!("../shaders/reduce.comp.spv");
static PALETTE: &[u8] = include_bytes!("../shaders/palette.comp.spv");
static VERT: &[u8] = include_bytes!("../shaders/quad.vert.spv");
static FRAG: &[u8] = include_bytes!("../shaders/palette.frag.spv");

const SIDE: u32 = 64;
const COLOUR: vk::Format = vk::Format::B8G8R8A8_UNORM;
const SENTINEL: u32 = 0xdead_beef;

/// The four probes: one pixel in each quadrant.
const PROBES: [(u32, u32, &[u8]); 4] = [(16, 16, b"top-left"), (48, 16, b"top-right"),
                                        (16, 48, b"bottom-left"), (48, 48, b"bottom-right")];

unsafe fn memory_for(device: vk::Device, req: &vk::MemoryRequirements, code: u32) -> vk::DeviceMemory {
    let mut m = vk::DeviceMemory::null();
    unsafe {
        check(vkAllocateMemory(device, &vk::MemoryAllocateInfo {
            allocation_size: req.size, memory_type_index: 0, ..Default::default() }, core::ptr::null(), &mut m),
              code, b"vkAllocateMemory");
    }
    m
}

/// A storage buffer of `bytes`, its memory, and where the program sees it.
unsafe fn storage(device: vk::Device, bytes: u64, code: u32) -> (vk::Buffer, *mut u32) {
    unsafe { buffer_of(device, bytes, vk::BufferUsageFlags::STORAGE_BUFFER, code) }
}

/// A buffer of `bytes` for `usage` in memory the program sees: it, and
/// where.
unsafe fn buffer_of(device: vk::Device, bytes: u64, usage: vk::BufferUsageFlags, code: u32) -> (vk::Buffer, *mut u32) {
    let null = core::ptr::null();
    unsafe {
        let mut b = vk::Buffer::null();
        check(vkCreateBuffer(device, &vk::BufferCreateInfo { size: bytes, usage, ..Default::default() }, null, &mut b),
              code, b"vkCreateBuffer");
        let mut req = vk::MemoryRequirements::default();
        vkGetBufferMemoryRequirements(device, b, &mut req);
        let m = memory_for(device, &req, code + 1);
        check(vkBindBufferMemory(device, b, m, 0), code + 2, b"vkBindBufferMemory");
        let mut p: *mut c_void = core::ptr::null_mut();
        check(vkMapMemory(device, m, 0, bytes, vk::MemoryMapFlags::empty(), &mut p), code + 3, b"vkMapMemory");
        (b, p as *mut u32)
    }
}

unsafe fn module(device: vk::Device, spirv: &[u8], code: u32) -> vk::ShaderModule {
    let w = words(spirv);
    let mut m = vk::ShaderModule::null();
    unsafe {
        check(vkCreateShaderModule(device, &vk::ShaderModuleCreateInfo {
            code_size: spirv.len(), p_code: w.as_ptr(), ..Default::default() }, core::ptr::null(), &mut m),
              code, b"vkCreateShaderModule");
    }
    m
}

unsafe fn compute_pipeline(device: vk::Device, layout: vk::PipelineLayout, spirv: &[u8], code: u32) -> vk::Pipeline {
    unsafe { compute_pipeline_spec(device, layout, spirv, code, None) }
}

/// `compute_pipeline` with a specialization map.
unsafe fn compute_pipeline_spec(device: vk::Device, layout: vk::PipelineLayout, spirv: &[u8], code: u32,
                                spec: Option<&vk::SpecializationInfo<'_>>) -> vk::Pipeline {
    let mut p = vk::Pipeline::null();
    unsafe {
        let m = module(device, spirv, code);
        let info = vk::ComputePipelineCreateInfo {
            stage: vk::PipelineShaderStageCreateInfo {
                stage: vk::ShaderStageFlags::COMPUTE, module: m, p_name: c"main".as_ptr(),
                p_specialization_info: spec.map_or(core::ptr::null(), |s| s as *const _), ..Default::default()
            },
            layout,
            ..Default::default()
        };
        check(vkCreateComputePipelines(device, vk::PipelineCache::null(), 1, &info, core::ptr::null(), &mut p),
              code + 1, b"vkCreateComputePipelines");
    }
    p
}

/// A layout of one set of storage buffers (`bindings` of them, seen by
/// `stages`), with `push` bytes of push constants: the set's layout and
/// the pipeline layout.
unsafe fn layout(device: vk::Device, bindings: u32, stages: vk::ShaderStageFlags, push: u32, code: u32)
                 -> (vk::DescriptorSetLayout, vk::PipelineLayout) {
    let null = core::ptr::null();
    let b: Vec<vk::DescriptorSetLayoutBinding<'_>> = (0..bindings).map(|k| vk::DescriptorSetLayoutBinding {
        binding: k, descriptor_type: vk::DescriptorType::STORAGE_BUFFER, descriptor_count: 1,
        stage_flags: stages, ..Default::default()
    }).collect();
    let mut set = vk::DescriptorSetLayout::null();
    let mut pl = vk::PipelineLayout::null();
    unsafe {
        check(vkCreateDescriptorSetLayout(device, &vk::DescriptorSetLayoutCreateInfo {
            binding_count: bindings, p_bindings: b.as_ptr(), ..Default::default() }, null, &mut set),
              code, b"vkCreateDescriptorSetLayout");
        let range = vk::PushConstantRange { stage_flags: stages, offset: 0, size: push };
        check(vkCreatePipelineLayout(device, &vk::PipelineLayoutCreateInfo {
            set_layout_count: 1, p_set_layouts: &set,
            push_constant_range_count: (push > 0) as u32, p_push_constant_ranges: &range,
            ..Default::default() }, null, &mut pl), code + 1, b"vkCreatePipelineLayout");
    }
    (set, pl)
}

/// Submit and wait at most two seconds: a grid that faults leaves its
/// channel dead, and a wait without an end would hold the boot (it did,
/// 2026-12-23). True when the work finished.
unsafe fn submit_bounded(device: vk::Device, queue: vk::Queue, cmd: vk::CommandBuffer) -> bool {
    unsafe { submit_within(device, queue, cmd, 2_000_000_000) }
}

/// Submit and wait at most `ns` nanoseconds. True when the work finished.
unsafe fn submit_within(device: vk::Device, queue: vk::Queue, cmd: vk::CommandBuffer, ns: u64) -> bool {
    unsafe {
        check(vkEndCommandBuffer(cmd), 60, b"vkEndCommandBuffer");
        let mut fence = vk::Fence::null();
        check(vkCreateFence(device, &vk::FenceCreateInfo::default(), core::ptr::null(), &mut fence),
              63, b"vkCreateFence");
        let r = vkQueueSubmit(queue, 1, &vk::SubmitInfo {
            command_buffer_count: 1, p_command_buffers: &cmd, ..Default::default() }, fence);
        if r != vk::Result::SUCCESS {
            say(b"  vkQueueSubmit refused\n");
            return false;
        }
        vkWaitForFences(device, 1, &fence, vk::TRUE, ns) == vk::Result::SUCCESS
    }
}

unsafe fn submit(device: vk::Device, queue: vk::Queue, cmd: vk::CommandBuffer) {
    unsafe {
        if !submit_bounded(device, queue, cmd) {
            say(b"  WRONG: the work did not finish in 2 s - the grid faulted or hung (see the firmware's lines above)\n");
            ExitProcess(5);
        }
    }
}

static STEP_STORE: &[u8] = include_bytes!("../shaders/steps/1store.comp.spv");
static STEP_LOAD: &[u8] = include_bytes!("../shaders/steps/2load.comp.spv");
static STEP_SHARED: &[u8] = include_bytes!("../shaders/steps/3shared.comp.spv");
static STEP_ATOMIC: &[u8] = include_bytes!("../shaders/steps/4atomic.comp.spv");
static STEP_GROUPS: &[u8] = include_bytes!("../shaders/steps/5groups.comp.spv");
static STEP_TREE: &[u8] = include_bytes!("../shaders/steps/6tree.comp.spv");
static STEP_LATE0: &[u8] = include_bytes!("../shaders/steps/7late0.comp.spv");
static STEP_LATE63: &[u8] = include_bytes!("../shaders/steps/8late63.comp.spv");
static STEP_LATE0_DXVK: &[u8] = include_bytes!("../shaders/steps/9late0dxvk.comp.spv");
static STEP_LATE0_READBACK: &[u8] = include_bytes!("../shaders/steps/10late0readback.comp.spv");
static STEP_LATE0_CTA: &[u8] = include_bytes!("../shaders/steps/11late0cta.comp.spv");
static STEP_LATE0_ALU: &[u8] = include_bytes!("../shaders/steps/13late0alu.comp.spv");
static STEP_LATE0_TWICE: &[u8] = include_bytes!("../shaders/steps/14late0twice.comp.spv");
static STEP_LATE0_WARP: &[u8] = include_bytes!("../shaders/steps/15late0warp.comp.spv");
static STEP_LATE0_128: &[u8] = include_bytes!("../shaders/steps/16late0x128.comp.spv");

static STEP_LATE0_REGADDR: &[u8] = include_bytes!("../shaders/steps/17late0regaddr.comp.spv");
static STEP_LATE0_XCHG: &[u8] = include_bytes!("../shaders/steps/18late0xchg.comp.spv");
static STEP_LATE0_ATOMREAD: &[u8] = include_bytes!("../shaders/steps/19late0atomread.comp.spv");

/// Steps 12 and 20's experiments: the driver's shader::BAR_BIT80_SPEC_ID
/// and shader::SHARED_PLAIN_SPEC_ID, specialization constants no shader
/// declares; the one in `EXPERIMENT` (0 for none) is set for the next
/// step's pipeline.
const BAR_BIT80_SPEC_ID: u32 = 0x4d55_0080;
const SHARED_PLAIN_SPEC_ID: u32 = 0x4d55_0388;
const NO_SHARED_CHECK_SPEC_ID: u32 = 0x4d55_0c0f;
static STEP_LATE0_GAP: &[u8] = include_bytes!("../shaders/steps/22late0gap.comp.spv");
static STEP_LATE0_NOMEMBAR: &[u8] = include_bytes!("../shaders/steps/23late0nomembar.comp.spv");
static EXPERIMENT: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

/// One small grid on a device of its own, so a fault in it takes down
/// only that step's channel and the next step starts clean: binding 0
/// the destination (sentinels, word 0 zeroed when `zero0`), binding 1
/// (when `bindings` is 2) a source of words 1, 2, 3..., `push` one push
/// constant (7) or none. Says each word wanted and got; true when all
/// came back as worked out.
unsafe fn step(physical: vk::PhysicalDevice, name: &[u8], spirv: &[u8], bindings: u32, push: bool,
               groups: u32, zero0: bool, want: &[(usize, u32)]) -> bool {
    let null = core::ptr::null();
    say(b"  step ");
    say(name);
    say(b"\n");
    unsafe {
        let priority = [1.0f32];
        let qinfo = vk::DeviceQueueCreateInfo {
            queue_family_index: 0, queue_count: 1, p_queue_priorities: priority.as_ptr(), ..Default::default()
        };
        let mut device = vk::Device::null();
        check(vkCreateDevice(physical, &vk::DeviceCreateInfo {
            queue_create_info_count: 1, p_queue_create_infos: &qinfo, ..Default::default() }, null, &mut device),
              70, b"vkCreateDevice (step)");
        let mut queue = vk::Queue::null();
        vkGetDeviceQueue(device, 0, 0, &mut queue);
        let mut pool = vk::CommandPool::null();
        check(vkCreateCommandPool(device, &vk::CommandPoolCreateInfo::default(), null, &mut pool),
              71, b"vkCreateCommandPool (step)");
        let mut cmd = vk::CommandBuffer::null();
        check(vkAllocateCommandBuffers(device, &vk::CommandBufferAllocateInfo {
            command_pool: pool, level: vk::CommandBufferLevel::PRIMARY, command_buffer_count: 1,
            ..Default::default() }, &mut cmd), 72, b"vkAllocateCommandBuffers (step)");
        let (dst, dst_w) = storage(device, 1024, 73);
        let (src, src_w) = storage(device, 1024, 77);
        for i in 0..256 {
            dst_w.add(i).write_volatile(SENTINEL);
            src_w.add(i).write_volatile(i as u32 + 1);
        }
        if zero0 {
            dst_w.write_volatile(0);
        }
        let (set_layout, pl) = layout(device, bindings, vk::ShaderStageFlags::COMPUTE, if push { 4 } else { 0 }, 81);
        let sizes = [vk::DescriptorPoolSize { ty: vk::DescriptorType::STORAGE_BUFFER, descriptor_count: 2 }];
        let mut dpool = vk::DescriptorPool::null();
        check(vkCreateDescriptorPool(device, &vk::DescriptorPoolCreateInfo {
            max_sets: 1, pool_size_count: 1, p_pool_sizes: sizes.as_ptr(), ..Default::default() }, null, &mut dpool),
              83, b"vkCreateDescriptorPool (step)");
        let mut set = vk::DescriptorSet::null();
        check(vkAllocateDescriptorSets(device, &vk::DescriptorSetAllocateInfo {
            descriptor_pool: dpool, descriptor_set_count: 1, p_set_layouts: &set_layout, ..Default::default() },
            &mut set), 84, b"vkAllocateDescriptorSets (step)");
        let infos = [
            vk::DescriptorBufferInfo { buffer: dst, offset: 0, range: 1024 },
            vk::DescriptorBufferInfo { buffer: src, offset: 0, range: 1024 },
        ];
        let writes: Vec<vk::WriteDescriptorSet<'_>> = (0..bindings).map(|k| vk::WriteDescriptorSet {
            dst_set: set, dst_binding: k, descriptor_count: 1, descriptor_type: vk::DescriptorType::STORAGE_BUFFER,
            p_buffer_info: &infos[k as usize], ..Default::default() }).collect();
        vkUpdateDescriptorSets(device, bindings, writes.as_ptr(), 0, core::ptr::null());
        let one = 1u32;
        let asked = EXPERIMENT.load(core::sync::atomic::Ordering::Relaxed);
        let entry = vk::SpecializationMapEntry { constant_id: asked, offset: 0, size: 4 };
        let experiment = vk::SpecializationInfo {
            map_entry_count: 1, p_map_entries: &entry, data_size: 4, p_data: &one as *const u32 as *const c_void,
            ..Default::default()
        };
        let pipeline = compute_pipeline_spec(device, pl, spirv, 85, (asked != 0).then_some(&experiment));
        check(vkBeginCommandBuffer(cmd, &vk::CommandBufferBeginInfo::default()), 87, b"vkBeginCommandBuffer (step)");
        vkCmdBindPipeline(cmd, vk::PipelineBindPoint::COMPUTE, pipeline);
        vkCmdBindDescriptorSets(cmd, vk::PipelineBindPoint::COMPUTE, pl, 0, 1, &set, 0, core::ptr::null());
        if push {
            let k = 7u32;
            vkCmdPushConstants(cmd, pl, vk::ShaderStageFlags::COMPUTE, 0, 4, &k as *const u32 as *const c_void);
        }
        vkCmdDispatch(cmd, groups, 1, 1);
        let done = submit_bounded(device, queue, cmd);
        let mut right = done;
        if !done {
            say(b"    the grid did not finish in 2 s: it faulted or hung - WRONG (the firmware's lines above say how)\n");
        } else {
            for &(i, w) in want {
                let got = dst_w.add(i).read_volatile();
                say(b"    word ");
                number(i as u64);
                say(b": want ");
                hex(w as u64);
                say(b" got ");
                hex(got as u64);
                say(if got == w { b"\n" } else { b" - WRONG\n" });
                right &= got == w;
            }
        }
        vkDestroyDevice(device, null);
        right
    }
}

// ---- steps 24 and 25: values made again where they are read ----------------

static STEP_RELIEF: &[u8] = include_bytes!("../shaders/steps/24relief.comp.spv");
/// The driver's shader::NO_RELIEF_SPEC_ID and shader::REGISTERS_SPEC_ID:
/// a pipeline compiled to hold its values, and one that declares the
/// register count the constant says.
const NO_RELIEF_SPEC_ID: u32 = 0x4d55_0a9a;
const REGISTERS_SPEC_ID: u32 = 0x4d55_0ec0;

/// Word `i` of step 24's records.
fn relief_word(i: u32) -> u32 {
    i.wrapping_mul(2654435761).wrapping_add(12345) ^ (i << 7)
}

/// What thread `t` of step 24 must store: the shader's arithmetic
/// (shaders/steps/24relief.comp), on the processor.
fn relief_answer(t: u32, a: u32, b: u32, c: u32) -> u32 {
    let (x, y, z, w) = (0, 1, 2, 3);
    let mut acc = c;
    for turn in 0..2 {
        let r = (t.wrapping_mul(a).wrapping_add(b).wrapping_add(turn * 3)) & 7;
        let v = |k: u32, comp: u32| relief_word(4 * (20 * r + k) + comp);
        if t & 1 != 0 {
            acc = acc.wrapping_add(v(0, x).wrapping_mul(3).wrapping_add(v(1, y)));
        } else {
            acc ^= v(2, z).wrapping_add(v(3, w));
        }
        for _ in 0..(t & 3) + 1 {
            acc = acc.wrapping_mul(31).wrapping_add(v(4, x));
            acc = acc.wrapping_add(if acc & 1 != 0 { v(5, y) } else { v(6, z) });
            acc ^= v(7, w);
        }
        acc = acc.wrapping_add(v(8, x)).wrapping_add(v(9, y).wrapping_mul(7)).wrapping_add(v(10, z)).wrapping_add(v(11, w));
        for _ in 0..((t >> 2) & 3) + 1 {
            if acc & 2 != 0 {
                acc = acc.wrapping_mul(5).wrapping_add(v(12, x));
            } else {
                acc ^= v(13, y);
            }
            acc = acc.wrapping_add(v(14, z) ^ v(15, w));
        }
        acc = acc.wrapping_add(v(16, x)).wrapping_add(v(17, y)).wrapping_add(v(18, z)).wrapping_add(v(19, w));
        for k in 0..20 {
            let rest = (0..4).filter(|c| *c != k % 4).fold(0, |m, c| m ^ v(k, c));
            acc = acc.wrapping_add(rest);
        }
    }
    acc
}

/// A device of its own for one step, its queue and a command buffer.
unsafe fn own_device(physical: vk::PhysicalDevice) -> (vk::Device, vk::Queue, vk::CommandBuffer) {
    let null = core::ptr::null();
    unsafe {
        let priority = [1.0f32];
        let qinfo = vk::DeviceQueueCreateInfo {
            queue_family_index: 0, queue_count: 1, p_queue_priorities: priority.as_ptr(), ..Default::default()
        };
        let mut device = vk::Device::null();
        check(vkCreateDevice(physical, &vk::DeviceCreateInfo {
            queue_create_info_count: 1, p_queue_create_infos: &qinfo, ..Default::default() }, null, &mut device),
              70, b"vkCreateDevice (step)");
        let mut queue = vk::Queue::null();
        vkGetDeviceQueue(device, 0, 0, &mut queue);
        let mut pool = vk::CommandPool::null();
        check(vkCreateCommandPool(device, &vk::CommandPoolCreateInfo::default(), null, &mut pool),
              71, b"vkCreateCommandPool (step)");
        let mut cmd = vk::CommandBuffer::null();
        check(vkAllocateCommandBuffers(device, &vk::CommandBufferAllocateInfo {
            command_pool: pool, level: vk::CommandBufferLevel::PRIMARY, command_buffer_count: 1,
            ..Default::default() }, &mut cmd), 72, b"vkAllocateCommandBuffers (step)");
        (device, queue, cmd)
    }
}

/// Steps 24 and 25: the relief shader on a device of its own - binding 0
/// the destination, bindings 1 to 3 three small uniform buffers (5, 3
/// and 1000: they take the compute stage's three constant buffer
/// slots), binding 4 the records, which the shader therefore reads by
/// address. With `hold` the pipeline is compiled to hold its values
/// (the compiler without relief): the same answers either way, each
/// worked out here. True when every thread's is right.
unsafe fn relief_step(physical: vk::PhysicalDevice, name: &[u8], hold: bool) -> bool {
    let null = core::ptr::null();
    say(b"  step ");
    say(name);
    say(b"\n");
    unsafe {
        let (device, queue, cmd) = own_device(physical);
        let (dst, dst_w) = storage(device, 1024, 73);
        for i in 0..256 {
            dst_w.add(i).write_volatile(SENTINEL);
        }
        let (a, b, c) = (5u32, 3u32, 1000u32);
        let uniform = vk::BufferUsageFlags::UNIFORM_BUFFER;
        let small: Vec<(vk::Buffer, *mut u32)> = (0..3).map(|_| buffer_of(device, 16, uniform, 77)).collect();
        for (k, v) in [a, b, c].iter().enumerate() {
            small[k].1.write_volatile(*v);
        }
        let (recs, recs_w) = buffer_of(device, 2560, uniform, 77);
        for i in 0..640 {
            recs_w.add(i).write_volatile(relief_word(i as u32));
        }
        let bindings: Vec<vk::DescriptorSetLayoutBinding<'_>> = (0..5).map(|k| vk::DescriptorSetLayoutBinding {
            binding: k,
            descriptor_type: if k == 0 { vk::DescriptorType::STORAGE_BUFFER } else { vk::DescriptorType::UNIFORM_BUFFER },
            descriptor_count: 1, stage_flags: vk::ShaderStageFlags::COMPUTE, ..Default::default()
        }).collect();
        let mut set_layout = vk::DescriptorSetLayout::null();
        check(vkCreateDescriptorSetLayout(device, &vk::DescriptorSetLayoutCreateInfo {
            binding_count: 5, p_bindings: bindings.as_ptr(), ..Default::default() }, null, &mut set_layout),
              81, b"vkCreateDescriptorSetLayout (step)");
        let mut pl = vk::PipelineLayout::null();
        check(vkCreatePipelineLayout(device, &vk::PipelineLayoutCreateInfo {
            set_layout_count: 1, p_set_layouts: &set_layout, ..Default::default() }, null, &mut pl),
              82, b"vkCreatePipelineLayout (step)");
        let sizes = [vk::DescriptorPoolSize { ty: vk::DescriptorType::STORAGE_BUFFER, descriptor_count: 1 },
                     vk::DescriptorPoolSize { ty: vk::DescriptorType::UNIFORM_BUFFER, descriptor_count: 4 }];
        let mut dpool = vk::DescriptorPool::null();
        check(vkCreateDescriptorPool(device, &vk::DescriptorPoolCreateInfo {
            max_sets: 1, pool_size_count: 2, p_pool_sizes: sizes.as_ptr(), ..Default::default() }, null, &mut dpool),
              83, b"vkCreateDescriptorPool (step)");
        let mut set = vk::DescriptorSet::null();
        check(vkAllocateDescriptorSets(device, &vk::DescriptorSetAllocateInfo {
            descriptor_pool: dpool, descriptor_set_count: 1, p_set_layouts: &set_layout, ..Default::default() },
            &mut set), 84, b"vkAllocateDescriptorSets (step)");
        let infos = [
            vk::DescriptorBufferInfo { buffer: dst, offset: 0, range: 1024 },
            vk::DescriptorBufferInfo { buffer: small[0].0, offset: 0, range: 16 },
            vk::DescriptorBufferInfo { buffer: small[1].0, offset: 0, range: 16 },
            vk::DescriptorBufferInfo { buffer: small[2].0, offset: 0, range: 16 },
            vk::DescriptorBufferInfo { buffer: recs, offset: 0, range: 2560 },
        ];
        let writes: Vec<vk::WriteDescriptorSet<'_>> = (0..5).map(|k| vk::WriteDescriptorSet {
            dst_set: set, dst_binding: k, descriptor_count: 1, descriptor_type: bindings[k as usize].descriptor_type,
            p_buffer_info: &infos[k as usize], ..Default::default() }).collect();
        vkUpdateDescriptorSets(device, 5, writes.as_ptr(), 0, core::ptr::null());
        let one = 1u32;
        let entry = vk::SpecializationMapEntry { constant_id: NO_RELIEF_SPEC_ID, offset: 0, size: 4 };
        let held = vk::SpecializationInfo {
            map_entry_count: 1, p_map_entries: &entry, data_size: 4, p_data: &one as *const u32 as *const c_void,
            ..Default::default()
        };
        let pipeline = compute_pipeline_spec(device, pl, STEP_RELIEF, 85, hold.then_some(&held));
        check(vkBeginCommandBuffer(cmd, &vk::CommandBufferBeginInfo::default()), 87, b"vkBeginCommandBuffer (step)");
        vkCmdBindPipeline(cmd, vk::PipelineBindPoint::COMPUTE, pipeline);
        vkCmdBindDescriptorSets(cmd, vk::PipelineBindPoint::COMPUTE, pl, 0, 1, &set, 0, core::ptr::null());
        vkCmdDispatch(cmd, 1, 1, 1);
        let done = submit_bounded(device, queue, cmd);
        let mut wrong = 0u32;
        if !done {
            say(b"    the grid did not finish in 2 s: it faulted or hung - WRONG (the firmware's lines above say how)\n");
        } else {
            for t in 0..64u32 {
                let (want, got) = (relief_answer(t, a, b, c), dst_w.add(t as usize).read_volatile());
                if got != want {
                    wrong += 1;
                    say(b"    thread ");
                    number(t as u64);
                    say(b": want ");
                    hex(want as u64);
                    say(b" got ");
                    hex(got as u64);
                    say(b" - WRONG\n");
                }
            }
            let past = dst_w.add(64).read_volatile();
            if past != SENTINEL {
                wrong += 1;
                say(b"    word 64, past the threads: want 0xdeadbeef got ");
                hex(past as u64);
                say(b" - WRONG\n");
            }
            if wrong == 0 {
                say(b"    64 threads, two records of 80 words each: every answer as worked out on the processor\n");
            }
        }
        vkDestroyDevice(device, null);
        done && wrong == 0
    }
}

// ---- steps 26 and 27: what a register costs --------------------------------

static STEP_WALK: &[u8] = include_bytes!("../shaders/steps/26walk.comp.spv");
static STEP_SPIN: &[u8] = include_bytes!("../shaders/steps/27spin.comp.spv");

/// The sweep's size: workgroups of 64 threads, the loads a thread makes,
/// and the register counts declared - 0 for the code's own.
const SWEEP_GROUPS: u32 = 2048;
const SWEEP_STEPS: u32 = 96;
const SWEEP_COUNTS: [u32; 15] = [0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160, 192, 224, 250];
/// Runs at each count: the first pays for whatever the card has not
/// seen yet.
const SWEEP_RUNS: usize = 3;

/// Word `w` of the walk's source.
fn walk_word(w: u32) -> u32 {
    w.wrapping_mul(0x9e37_79b9) ^ 0x5a5a_0000
}

/// What thread `id` of steps 26 and 27 stores (shaders/steps/26walk.comp
/// and 27spin.comp): the sum over `steps` words, each read from the
/// source (`walk`) or worked out from its place.
fn walked(id: u32, mask: u32, steps: u32, walk: bool) -> u32 {
    let mut at = id.wrapping_mul(2654435761).wrapping_add(12345);
    let mut acc = 0u32;
    for i in 0..steps {
        let w = at & mask;
        let v = if walk { walk_word(w) } else { w.wrapping_mul(747796405) ^ (w >> 9) };
        acc = acc.wrapping_add(v ^ i);
        at = at.wrapping_mul(1664525).wrapping_add(v).wrapping_add(1013904223);
    }
    acc
}

/// Steps 26 and 27: one grid - 2048 workgroups of 64 threads, 96 turns
/// of a loop each - run three times at each of fifteen declared
/// register counts, and the card's own time for each run (a timestamp
/// before the grid and one after it has finished). With `walk` a turn
/// loads a word from a source too big for the card's caches (in the
/// card's own memory when the driver has a type for that), at a place
/// the last word decides; without, it works the word out. Every run
/// must store what the first did, and a thread in every 997 is worked
/// out here. True when they do; the times are for reading.
unsafe fn sweep(physical: vk::PhysicalDevice, name: &[u8], spirv: &[u8], walk: bool) -> bool {
    let null = core::ptr::null();
    say(b"  step ");
    say(name);
    say(b"\n");
    unsafe {
        let (device, queue, cmd) = own_device(physical);
        let threads = SWEEP_GROUPS * 64;
        let (dst, dst_w) = storage(device, threads as u64 * 4, 73);
        // The source: 32 MiB if there is room for it, else less - in
        // memory the program sees, and copied into the card's own when
        // the driver offers that.
        let mut props = vk::PhysicalDeviceMemoryProperties::default();
        vkGetPhysicalDeviceMemoryProperties(physical, &mut props);
        let vram_type = (0..props.memory_type_count).find(|&i| {
            let f = props.memory_types[i as usize].property_flags;
            f.contains(vk::MemoryPropertyFlags::DEVICE_LOCAL) && !f.contains(vk::MemoryPropertyFlags::HOST_VISIBLE)
        });
        let usage = vk::BufferUsageFlags::STORAGE_BUFFER | vk::BufferUsageFlags::TRANSFER_SRC
            | vk::BufferUsageFlags::TRANSFER_DST;
        let mut source = None;
        for mib in [32u64, 8, 2] {
            let bytes = mib << 20;
            let mut b = vk::Buffer::null();
            if vkCreateBuffer(device, &vk::BufferCreateInfo { size: bytes, usage, ..Default::default() }, null, &mut b)
                != vk::Result::SUCCESS {
                continue;
            }
            let mut req = vk::MemoryRequirements::default();
            vkGetBufferMemoryRequirements(device, b, &mut req);
            let mut m = vk::DeviceMemory::null();
            let mut p: *mut c_void = core::ptr::null_mut();
            if vkAllocateMemory(device, &vk::MemoryAllocateInfo {
                    allocation_size: req.size, memory_type_index: 0, ..Default::default() }, null, &mut m)
                    == vk::Result::SUCCESS
                && vkBindBufferMemory(device, b, m, 0) == vk::Result::SUCCESS
                && vkMapMemory(device, m, 0, bytes, vk::MemoryMapFlags::empty(), &mut p) == vk::Result::SUCCESS {
                source = Some((b, p as *mut u32, bytes));
                break;
            }
        }
        let Some((host, host_w, bytes)) = source else {
            say(b"    no room for a source of even 2 MiB - not tried\n");
            vkDestroyDevice(device, null);
            return true;
        };
        let words = (bytes / 4) as u32;
        for w in 0..words {
            host_w.add(w as usize).write_volatile(walk_word(w));
        }
        let mut src = host;
        let mut where_it_is: &[u8] = b"memory the processor shares with the card";
        if let Some(t) = vram_type {
            let mut b = vk::Buffer::null();
            let mut m = vk::DeviceMemory::null();
            let mut req = vk::MemoryRequirements::default();
            if vkCreateBuffer(device, &vk::BufferCreateInfo { size: bytes, usage, ..Default::default() }, null, &mut b)
                == vk::Result::SUCCESS {
                vkGetBufferMemoryRequirements(device, b, &mut req);
                if vkAllocateMemory(device, &vk::MemoryAllocateInfo {
                        allocation_size: req.size, memory_type_index: t, ..Default::default() }, null, &mut m)
                        == vk::Result::SUCCESS
                    && vkBindBufferMemory(device, b, m, 0) == vk::Result::SUCCESS {
                    check(vkBeginCommandBuffer(cmd, &vk::CommandBufferBeginInfo::default()), 86,
                          b"vkBeginCommandBuffer (step)");
                    vkCmdCopyBuffer(cmd, host, b, 1, &vk::BufferCopy { src_offset: 0, dst_offset: 0, size: bytes });
                    // Twenty seconds: the command buffer is used again,
                    // and must not be while the copy is still going.
                    if submit_within(device, queue, cmd, 20_000_000_000) {
                        src = b;
                        where_it_is = b"the card's own memory";
                    } else {
                        say(b"    the copy into the card's memory did not finish in 20 s - WRONG; not tried\n");
                        vkDestroyDevice(device, null);
                        return false;
                    }
                }
            }
        }
        say(b"    ");
        number(threads as u64);
        say(b" threads, ");
        number(SWEEP_STEPS as u64);
        say(if walk { b" loads each from " as &[u8] } else { b" turns each, nothing loaded; bound beside it " });
        number(bytes >> 20);
        say(b" MiB in ");
        say(where_it_is);
        say(b"\n");

        let (set_layout, pl) = layout(device, 2, vk::ShaderStageFlags::COMPUTE, 8, 81);
        let sizes = [vk::DescriptorPoolSize { ty: vk::DescriptorType::STORAGE_BUFFER, descriptor_count: 2 }];
        let mut dpool = vk::DescriptorPool::null();
        check(vkCreateDescriptorPool(device, &vk::DescriptorPoolCreateInfo {
            max_sets: 1, pool_size_count: 1, p_pool_sizes: sizes.as_ptr(), ..Default::default() }, null, &mut dpool),
              83, b"vkCreateDescriptorPool (step)");
        let mut set = vk::DescriptorSet::null();
        check(vkAllocateDescriptorSets(device, &vk::DescriptorSetAllocateInfo {
            descriptor_pool: dpool, descriptor_set_count: 1, p_set_layouts: &set_layout, ..Default::default() },
            &mut set), 84, b"vkAllocateDescriptorSets (step)");
        let infos = [
            vk::DescriptorBufferInfo { buffer: dst, offset: 0, range: threads as u64 * 4 },
            vk::DescriptorBufferInfo { buffer: src, offset: 0, range: bytes },
        ];
        let writes: Vec<vk::WriteDescriptorSet<'_>> = (0..2).map(|k| vk::WriteDescriptorSet {
            dst_set: set, dst_binding: k, descriptor_count: 1, descriptor_type: vk::DescriptorType::STORAGE_BUFFER,
            p_buffer_info: &infos[k as usize], ..Default::default() }).collect();
        vkUpdateDescriptorSets(device, 2, writes.as_ptr(), 0, core::ptr::null());
        let mut stamps = vk::QueryPool::null();
        check(vkCreateQueryPool(device, &vk::QueryPoolCreateInfo {
            query_type: vk::QueryType::TIMESTAMP, query_count: 2, ..Default::default() }, null, &mut stamps),
              88, b"vkCreateQueryPool (step)");

        let push = [words - 1, SWEEP_STEPS];
        let mut first: Vec<u32> = Vec::new();
        let mut right = true;
        'counts: for &count in &SWEEP_COUNTS {
            let entry = vk::SpecializationMapEntry { constant_id: REGISTERS_SPEC_ID, offset: 0, size: 4 };
            let declared = vk::SpecializationInfo {
                map_entry_count: 1, p_map_entries: &entry, data_size: 4, p_data: &count as *const u32 as *const c_void,
                ..Default::default()
            };
            let pipeline = compute_pipeline_spec(device, pl, spirv, 85, (count != 0).then_some(&declared));
            say(b"    registers ");
            if count == 0 {
                say(b"as the code needs");
            } else {
                number(count as u64);
            }
            say(b":");
            for _ in 0..SWEEP_RUNS {
                for i in 0..threads as usize {
                    dst_w.add(i).write_volatile(SENTINEL);
                }
                check(vkBeginCommandBuffer(cmd, &vk::CommandBufferBeginInfo::default()), 87,
                      b"vkBeginCommandBuffer (step)");
                vkCmdResetQueryPool(cmd, stamps, 0, 2);
                vkCmdBindPipeline(cmd, vk::PipelineBindPoint::COMPUTE, pipeline);
                vkCmdBindDescriptorSets(cmd, vk::PipelineBindPoint::COMPUTE, pl, 0, 1, &set, 0, core::ptr::null());
                vkCmdPushConstants(cmd, pl, vk::ShaderStageFlags::COMPUTE, 0, 8, push.as_ptr() as *const c_void);
                vkCmdWriteTimestamp(cmd, vk::PipelineStageFlags::TOP_OF_PIPE, stamps, 0);
                vkCmdDispatch(cmd, SWEEP_GROUPS, 1, 1);
                // After the grid: the driver holds the timestamp until
                // the compute engine has finished.
                vkCmdWriteTimestamp(cmd, vk::PipelineStageFlags::COMPUTE_SHADER, stamps, 1);
                check(vkEndCommandBuffer(cmd), 60, b"vkEndCommandBuffer");
                let mut fence = vk::Fence::null();
                check(vkCreateFence(device, &vk::FenceCreateInfo::default(), null, &mut fence), 63, b"vkCreateFence");
                let began = GetTickCount();
                let sent = vkQueueSubmit(queue, 1, &vk::SubmitInfo {
                    command_buffer_count: 1, p_command_buffers: &cmd, ..Default::default() }, fence);
                if sent != vk::Result::SUCCESS
                    || vkWaitForFences(device, 1, &fence, vk::TRUE, 20_000_000_000) != vk::Result::SUCCESS {
                    say(b" the grid did not finish in 20 s - WRONG (it faulted or hung; the sweep stops here)\n");
                    right = false;
                    break 'counts;
                }
                let ms = GetTickCount().wrapping_sub(began);
                let mut t = [0u64; 2];
                let got = vkGetQueryPoolResults(device, stamps, 0, 2, 16, t.as_mut_ptr() as *mut c_void, 8,
                                                vk::QueryResultFlags::TYPE_64 | vk::QueryResultFlags::WAIT);
                say(b" ");
                if got == vk::Result::SUCCESS {
                    number(t[1].wrapping_sub(t[0]) / 1000);
                    say(b" us");
                } else {
                    say(b"(no timestamps)");
                }
                say(b" (");
                number(ms as u64);
                say(b" ms by the processor)");
                // The same words as the first run stored, and a thread
                // in every 997 as worked out here.
                let mut differ = 0u32;
                if first.is_empty() {
                    first = (0..threads as usize).map(|i| dst_w.add(i).read_volatile()).collect();
                    let mut id = 0;
                    while id < threads {
                        differ += (first[id as usize] != walked(id, words - 1, SWEEP_STEPS, walk)) as u32;
                        id += 997;
                    }
                    differ += (first[threads as usize - 1] != walked(threads - 1, words - 1, SWEEP_STEPS, walk)) as u32;
                } else {
                    for i in 0..threads as usize {
                        differ += (dst_w.add(i).read_volatile() != first[i]) as u32;
                    }
                }
                if differ != 0 {
                    say(b" - WRONG, ");
                    number(differ as u64);
                    say(b" words not as worked out");
                    right = false;
                }
                say(b";");
            }
            say(b"\n");
        }
        say(if right { b"    every run stored what was worked out on the processor\n" as &[u8] }
            else { b"    WRONG: a run stored something else - the lines above say which\n" });
        vkDestroyDevice(device, null);
        right
    }
}

/// One word's line: wanted, got, and the verdict.
fn word(what: &[u8], want: u32, got: u32) -> bool {
    say(b"  ");
    say(what);
    say(b": want ");
    hex(want as u64);
    say(b" got ");
    hex(got as u64);
    let right = want == got;
    say(if right { b"\n" } else { b" - WRONG\n" });
    right
}

#[unsafe(no_mangle)]
pub extern "win64" fn start() -> ! {
    say(b"vkcompute: compute shaders and storage buffers through Muninn's driver - read back\n");
    let null = core::ptr::null();
    unsafe {
        let app = vk::ApplicationInfo {
            p_application_name: c"vkcompute".as_ptr(),
            api_version: vk::make_api_version(0, 1, 3, 0),
            ..Default::default()
        };
        let mut instance = vk::Instance::null();
        check(vkCreateInstance(&vk::InstanceCreateInfo { p_application_info: &app, ..Default::default() },
                               null, &mut instance), 10, b"vkCreateInstance");
        let mut n = 1u32;
        let mut physical = vk::PhysicalDevice::null();
        check(vkEnumeratePhysicalDevices(instance, &mut n, &mut physical), 11, b"vkEnumeratePhysicalDevices");
        // ---- the steps: one kind of instruction more at a time --------
        // Each on its own device, so the first that faults names the
        // instructions at fault and the rest still run.
        {
            let mut probe = vk::Device::null();
            let pr = [1.0f32];
            let q = vk::DeviceQueueCreateInfo { queue_family_index: 0, queue_count: 1, p_queue_priorities: pr.as_ptr(), ..Default::default() };
            let r = vkCreateDevice(physical, &vk::DeviceCreateInfo {
                queue_create_info_count: 1, p_queue_create_infos: &q, ..Default::default() }, null, &mut probe);
            if r == vk::Result::ERROR_INITIALIZATION_FAILED {
                say(b"  no device - no card here, or no desktop on it.\n");
                ExitProcess(3);
            }
            check(r, 12, b"vkCreateDevice");
            vkDestroyDevice(probe, null);
        }
        let w64 = |f: &dyn Fn(u32) -> u32| -> Vec<(usize, u32)> { (0..64).map(|t| (t as usize, f(t))).collect() };
        let mut steps_right = 0u32;
        let s1 = w64(&|t| t + 100);
        steps_right += step(physical, b"1: thread ids and a store (S2R, LDC, IMAD.WIDE, STG)", STEP_STORE, 1, false, 1, false, &s1) as u32;
        let s2 = w64(&|t| (t + 1) * 2);
        steps_right += step(physical, b"2: a load as well (LDG)", STEP_LOAD, 2, false, 1, false, &s2) as u32;
        let s3 = w64(&|t| 63 - t);
        steps_right += step(physical, b"3: workgroup memory and a barrier (STS, BAR, LDS)", STEP_SHARED, 1, false, 1, false, &s3) as u32;
        steps_right += step(physical, b"4: a global atomic add (ATOMG), 1 + ... + 64", STEP_ATOMIC, 1, false, 1, true, &[(0, 2080)]) as u32;
        steps_right += step(physical, b"5: four workgroups, the group count, a push constant", STEP_GROUPS, 1, true, 4, false,
                            &[(0, 47), (1, 1047), (2, 2047), (3, 3047)]) as u32;
        steps_right += step(physical, b"6: the reduction's tree alone (shared memory, a barrier in a loop)", STEP_TREE, 1, false, 1, false,
                            &[(0, 2016)]) as u32;
        // Steps 7-9: one warp late to the barrier, by 4096 loads. The
        // sum of the source (1..=256) sixteen times over, in every word.
        let late = w64(&|_| 16 * 32896);
        steps_right += step(physical, b"7: a barrier that has to wait - thread 0 (warp 0) late, warp 1 reads", STEP_LATE0, 2, false, 1, false,
                            &late) as u32;
        steps_right += step(physical, b"8: the same with thread 63 (warp 1) late, warp 0 reads", STEP_LATE63, 2, false, 1, false,
                            &late) as u32;
        steps_right += step(physical, b"9: step 7 as DXVK writes it - memoryBarrierShared, then the barrier", STEP_LATE0_DXVK, 2, false, 1, false,
                            &late) as u32;
        steps_right += step(physical, b"10: step 7 with thread 0 reading its store back before the barrier", STEP_LATE0_READBACK, 2, false, 1, false,
                            &late) as u32;
        steps_right += step(physical, b"11: step 7 with groupMemoryBarrier (MEMBAR.CTA) before the barrier", STEP_LATE0_CTA, 2, false, 1, false,
                            &late) as u32;
        EXPERIMENT.store(BAR_BIT80_SPEC_ID, core::sync::atomic::Ordering::Relaxed);
        steps_right += step(physical, b"12: step 7 with bit 80 set on BAR, as NVIDIA's BAR.SYNC.DEFER_BLOCKING", STEP_LATE0, 2, false, 1, false,
                            &late) as u32;
        EXPERIMENT.store(0, core::sync::atomic::Ordering::Relaxed);
        steps_right += step(physical, b"13: step 7 with thread 0 late by arithmetic alone, no loads", STEP_LATE0_ALU, 2, false, 1, false,
                            &late) as u32;
        steps_right += step(physical, b"14: step 7 with two barriers before the read", STEP_LATE0_TWICE, 2, false, 1, false,
                            &late) as u32;
        steps_right += step(physical, b"15: the whole of warp 0 late, so it reaches the barrier undivided", STEP_LATE0_WARP, 2, false, 1, false,
                            &late) as u32;
        let late128: Vec<(usize, u32)> = (0..128).map(|t| (t, 16 * 32896)).collect();
        steps_right += step(physical, b"16: step 7 with 128 threads - which of the other three warps go through", STEP_LATE0_128, 2, false, 1,
                            false, &late128) as u32;
        steps_right += step(physical, b"17: step 7 with the shared word at an address in a register", STEP_LATE0_REGADDR, 2, false, 1, false,
                            &late) as u32;
        steps_right += step(physical, b"18: step 7 with thread 0 storing by atomic exchange (ATOMS)", STEP_LATE0_XCHG, 2, false, 1, false,
                            &late) as u32;
        steps_right += step(physical, b"19: step 7 with every thread reading by atomic add of 0 (ATOMS)", STEP_LATE0_ATOMREAD, 2, false, 1,
                            false, &late) as u32;
        EXPERIMENT.store(SHARED_PLAIN_SPEC_ID, core::sync::atomic::Ordering::Relaxed);
        steps_right += step(physical, b"20: step 7 with STS/LDS in NVIDIA's form (STS 0x388, bit 91 clear)", STEP_LATE0, 2, false, 1, false,
                            &late) as u32;
        EXPERIMENT.store(NO_SHARED_CHECK_SPEC_ID, core::sync::atomic::Ordering::Relaxed);
        steps_right += step(physical, b"21: step 17 without the shared memory check's code around the access", STEP_LATE0_REGADDR, 2, false, 1,
                            false, &late) as u32;
        EXPERIMENT.store(0, core::sync::atomic::Ordering::Relaxed);
        steps_right += step(physical, b"22: step 7 with arithmetic between the barrier and the read", STEP_LATE0_GAP, 2, false, 1, false,
                            &late) as u32;
        steps_right += step(physical, b"23: step 7 with a barrier and no MEMBAR after it, as ptxas writes bar.sync", STEP_LATE0_NOMEMBAR, 2,
                            false, 1, false, &late) as u32;
        say(b"  steps right: ");
        number(steps_right as u64);
        say(b" of 23\n");
        // Steps 24 to 27 are not the barrier's: the compiler's relief,
        // checked, and what it is for, timed.
        let mut later_right = true;
        later_right &= relief_step(physical, b"24: a record loaded whole and read later, its loads made again where they are read", false);
        later_right &= relief_step(physical, b"25: step 24 compiled to hold the record instead (no relief)", true);
        later_right &= sweep(physical, b"26: what a register costs - threads that wait on memory, at each declared count", STEP_WALK, true);
        later_right &= sweep(physical, b"27: the same with nothing to wait for", STEP_SPIN, false);

        let priority = [1.0f32];
        let qinfo = vk::DeviceQueueCreateInfo {
            queue_family_index: 0, queue_count: 1, p_queue_priorities: priority.as_ptr(), ..Default::default()
        };
        let mut v13 = vk::PhysicalDeviceVulkan13Features { dynamic_rendering: vk::TRUE, ..Default::default() };
        let features = vk::PhysicalDeviceFeatures { fragment_stores_and_atomics: vk::TRUE, ..Default::default() };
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

        // ---- the buffers --------------------------------------------
        let (src, src_w) = storage(device, 2048, 20);
        let (dst, dst_w) = storage(device, 2048, 24);
        let (pal, pal_w) = storage(device, 256, 28);
        for i in 0..512 {
            src_w.add(i).write_volatile(if i < 256 { i as u32 + 1 } else { SENTINEL });
            dst_w.add(i).write_volatile(if i < 16 { 0 } else { SENTINEL });
        }
        for i in 0..64 {
            pal_w.add(i).write_volatile(0);
        }

        // ---- layouts, sets, pipelines -------------------------------
        let (reduce_set_layout, reduce_layout) = layout(device, 2, vk::ShaderStageFlags::COMPUTE, 8, 32);
        let (pal_set_layout, pal_layout) =
            layout(device, 1, vk::ShaderStageFlags::COMPUTE | vk::ShaderStageFlags::FRAGMENT, 0, 34);
        let sizes = [vk::DescriptorPoolSize { ty: vk::DescriptorType::STORAGE_BUFFER, descriptor_count: 3 }];
        let mut dpool = vk::DescriptorPool::null();
        check(vkCreateDescriptorPool(device, &vk::DescriptorPoolCreateInfo {
            max_sets: 2, pool_size_count: 1, p_pool_sizes: sizes.as_ptr(), ..Default::default() }, null, &mut dpool),
              36, b"vkCreateDescriptorPool");
        let layouts = [reduce_set_layout, pal_set_layout];
        let mut sets = [vk::DescriptorSet::null(); 2];
        check(vkAllocateDescriptorSets(device, &vk::DescriptorSetAllocateInfo {
            descriptor_pool: dpool, descriptor_set_count: 2, p_set_layouts: layouts.as_ptr(), ..Default::default() },
            sets.as_mut_ptr()), 37, b"vkAllocateDescriptorSets");
        // src: the first 1 KiB of 2; dst: 64 bytes of 2 KiB; the palette
        // 80 bytes - four colours and the selector.
        let infos = [
            vk::DescriptorBufferInfo { buffer: src, offset: 0, range: 1024 },
            vk::DescriptorBufferInfo { buffer: dst, offset: 0, range: 64 },
            vk::DescriptorBufferInfo { buffer: pal, offset: 0, range: 80 },
        ];
        let writes = [
            vk::WriteDescriptorSet { dst_set: sets[0], dst_binding: 0, descriptor_count: 1,
                descriptor_type: vk::DescriptorType::STORAGE_BUFFER, p_buffer_info: &infos[0], ..Default::default() },
            vk::WriteDescriptorSet { dst_set: sets[0], dst_binding: 1, descriptor_count: 1,
                descriptor_type: vk::DescriptorType::STORAGE_BUFFER, p_buffer_info: &infos[1], ..Default::default() },
            vk::WriteDescriptorSet { dst_set: sets[1], dst_binding: 0, descriptor_count: 1,
                descriptor_type: vk::DescriptorType::STORAGE_BUFFER, p_buffer_info: &infos[2], ..Default::default() },
        ];
        vkUpdateDescriptorSets(device, 3, writes.as_ptr(), 0, core::ptr::null());
        let reduce = compute_pipeline(device, reduce_layout, REDUCE, 38);
        let palette = compute_pipeline(device, pal_layout, PALETTE, 40);

        // ---- reduce ---------------------------------------------------
        check(vkBeginCommandBuffer(cmd, &vk::CommandBufferBeginInfo::default()), 42, b"vkBeginCommandBuffer");
        vkCmdBindPipeline(cmd, vk::PipelineBindPoint::COMPUTE, reduce);
        vkCmdBindDescriptorSets(cmd, vk::PipelineBindPoint::COMPUTE, reduce_layout, 0, 1, &sets[0], 0, core::ptr::null());
        let push = [3u32, 256];
        vkCmdPushConstants(cmd, reduce_layout, vk::ShaderStageFlags::COMPUTE, 0, 8, push.as_ptr() as *const c_void);
        vkCmdDispatch(cmd, 4, 1, 1);
        submit(device, queue, cmd);
        let mut right = true;
        say(b"  reduce: 4 workgroups x 64 over words 1..=256, scale 3\n");
        right &= word(b"reduce total (atomic add of every word, 32896)", 32896, dst_w.read_volatile());
        right &= word(b"reduce groups (gl_NumWorkGroups.x)", 4, dst_w.add(1).read_volatile());
        right &= word(b"reduce length (src.data.length(), 1 KiB range)", 256, dst_w.add(2).read_volatile());
        right &= word(b"reduce outside (src.data[256], past the range: zero)", 0, dst_w.add(3).read_volatile());
        for g in 0..4u32 {
            let mut what = *b"reduce sums[g] (shared-memory tree, 3 * (4096 g + 2080))";
            what[12] = b'0' + g as u8;
            right &= word(&what, 3 * (4096 * g + 2080), dst_w.add(4 + g as usize).read_volatile());
        }
        right &= word(b"reduce dst word 4 + 256 (a store past the 64-byte range: untouched)", SENTINEL,
                      dst_w.add(4 + 256).read_volatile());
        right &= word(b"reduce dst word 16 (past the range, never written)", SENTINEL, dst_w.add(16).read_volatile());

        // ---- palette: compute writes, a pixel shader reads -------------
        let mut colour = vk::Image::null();
        check(vkCreateImage(device, &vk::ImageCreateInfo {
            image_type: vk::ImageType::TYPE_2D, format: COLOUR,
            extent: vk::Extent3D { width: SIDE, height: SIDE, depth: 1 },
            mip_levels: 1, array_layers: 1, samples: vk::SampleCountFlags::TYPE_1,
            tiling: vk::ImageTiling::LINEAR, usage: vk::ImageUsageFlags::COLOR_ATTACHMENT,
            ..Default::default() }, null, &mut colour), 44, b"vkCreateImage");
        let mut req = vk::MemoryRequirements::default();
        vkGetImageMemoryRequirements(device, colour, &mut req);
        let cmem = memory_for(device, &req, 45);
        check(vkBindImageMemory(device, colour, cmem, 0), 46, b"vkBindImageMemory");
        let mut view = vk::ImageView::null();
        check(vkCreateImageView(device, &vk::ImageViewCreateInfo {
            image: colour, view_type: vk::ImageViewType::TYPE_2D, format: COLOUR,
            subresource_range: vk::ImageSubresourceRange {
                aspect_mask: vk::ImageAspectFlags::COLOR, base_mip_level: 0, level_count: 1,
                base_array_layer: 0, layer_count: 1,
            }, ..Default::default() }, null, &mut view), 47, b"vkCreateImageView");
        let mut cl = vk::SubresourceLayout::default();
        vkGetImageSubresourceLayout(device, colour, &vk::ImageSubresource {
            aspect_mask: vk::ImageAspectFlags::COLOR, mip_level: 0, array_layer: 0 }, &mut cl);
        let mut cp: *mut c_void = core::ptr::null_mut();
        check(vkMapMemory(device, cmem, 0, req.size, vk::MemoryMapFlags::empty(), &mut cp), 48, b"vkMapMemory");
        let pixels = (cp as *const u8).add(cl.offset as usize);

        let stages = [
            vk::PipelineShaderStageCreateInfo {
                stage: vk::ShaderStageFlags::VERTEX, module: module(device, VERT, 49), p_name: c"main".as_ptr(),
                ..Default::default()
            },
            vk::PipelineShaderStageCreateInfo {
                stage: vk::ShaderStageFlags::FRAGMENT, module: module(device, FRAG, 49), p_name: c"main".as_ptr(),
                ..Default::default()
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
        let format = COLOUR;
        let mut rendering = vk::PipelineRenderingCreateInfo {
            color_attachment_count: 1, p_color_attachment_formats: &format, ..Default::default()
        };
        let info = vk::GraphicsPipelineCreateInfo {
            p_next: &mut rendering as *mut _ as *const c_void,
            stage_count: 2, p_stages: stages.as_ptr(),
            p_vertex_input_state: &vertex_input, p_input_assembly_state: &assembly,
            p_viewport_state: &viewport_state, p_rasterization_state: &raster,
            p_multisample_state: &multisample, p_color_blend_state: &blend,
            p_dynamic_state: &dynamic_state, layout: pal_layout,
            ..Default::default()
        };
        let mut draw = vk::Pipeline::null();
        check(vkCreateGraphicsPipelines(device, vk::PipelineCache::null(), 1, &info, null, &mut draw),
              50, b"vkCreateGraphicsPipelines");

        check(vkBeginCommandBuffer(cmd, &vk::CommandBufferBeginInfo::default()), 51, b"vkBeginCommandBuffer");
        vkCmdBindPipeline(cmd, vk::PipelineBindPoint::COMPUTE, palette);
        vkCmdBindDescriptorSets(cmd, vk::PipelineBindPoint::COMPUTE, pal_layout, 0, 1, &sets[1], 0, core::ptr::null());
        vkCmdDispatch(cmd, 1, 1, 1);
        let mb = vk::MemoryBarrier {
            src_access_mask: vk::AccessFlags::SHADER_WRITE, dst_access_mask: vk::AccessFlags::SHADER_READ,
            ..Default::default()
        };
        vkCmdPipelineBarrier(cmd, vk::PipelineStageFlags::COMPUTE_SHADER, vk::PipelineStageFlags::FRAGMENT_SHADER,
                             vk::DependencyFlags::empty(), 1, &mb, 0, core::ptr::null(), 0, core::ptr::null());
        let attachment = vk::RenderingAttachmentInfo {
            image_view: view, image_layout: vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
            load_op: vk::AttachmentLoadOp::CLEAR, store_op: vk::AttachmentStoreOp::STORE,
            clear_value: vk::ClearValue { color: vk::ClearColorValue { float32: [0.5, 0.5, 0.5, 1.0] } },
            ..Default::default()
        };
        let area = vk::Rect2D { offset: vk::Offset2D { x: 0, y: 0 }, extent: vk::Extent2D { width: SIDE, height: SIDE } };
        vkCmdBeginRendering(cmd, &vk::RenderingInfo {
            render_area: area, layer_count: 1, color_attachment_count: 1, p_color_attachments: &attachment,
            ..Default::default()
        });
        vkCmdSetViewport(cmd, 0, 1, &vk::Viewport {
            x: 0.0, y: 0.0, width: SIDE as f32, height: SIDE as f32, min_depth: 0.0, max_depth: 1.0 });
        vkCmdSetScissor(cmd, 0, 1, &area);
        vkCmdBindPipeline(cmd, vk::PipelineBindPoint::GRAPHICS, draw);
        vkCmdBindDescriptorSets(cmd, vk::PipelineBindPoint::GRAPHICS, pal_layout, 0, 1, &sets[1], 0, core::ptr::null());
        vkCmdDraw(cmd, 3, 1, 0, 0);
        vkCmdEndRendering(cmd);
        submit(device, queue, cmd);

        say(b"  palette: four threads write colours[i] = (i & 1, i >> 1, i / 4, 1) and pick = 1\n");
        let want_pal: [f32; 16] = [0.0, 0.0, 0.0, 1.0, 1.0, 0.0, 0.25, 1.0, 0.0, 1.0, 0.5, 1.0, 1.0, 1.0, 0.75, 1.0];
        for (k, w) in want_pal.iter().enumerate() {
            let mut what = *b"palette word 00";
            what[13] = b'0' + (k / 10) as u8;
            what[14] = b'0' + (k % 10) as u8;
            right &= word(&what, w.to_bits(), pal_w.add(k).read_volatile());
        }
        right &= word(b"palette pick", 1, pal_w.add(16).read_volatile());
        // Quadrant q shows colours[q ^ 1], as 8-bit unorm.
        let want_px: [[u8; 3]; 4] = [[255, 0, 64], [0, 0, 0], [255, 255, 191], [0, 255, 128]];
        say(b"  palette draw: each quadrant's pixel from a storage buffer the pixel shader read\n");
        for (k, (x, y, name)) in PROBES.iter().enumerate() {
            let at = pixels.add((*y as u64 * cl.row_pitch + *x as u64 * 4) as usize);
            // B, G, R, A in memory.
            let got = [at.add(2).read_volatile(), at.add(1).read_volatile(), at.read_volatile()];
            let near = (0..3).all(|c| (got[c] as i32 - want_px[k][c] as i32).abs() <= 2);
            right &= near;
            say(b"  palette ");
            say(name);
            say(b": want");
            for c in want_px[k] {
                say(b" ");
                number(c as u64);
            }
            say(b" got");
            for c in got {
                say(b" ");
                number(c as u64);
            }
            say(if near { b"\n" } else { b" - WRONG\n" });
        }
        // ---- the card's own memory ------------------------------------
        // When the driver offers a DEVICE_LOCAL type with no host view:
        // a pattern copied from host memory into it and back, through
        // 4 MiB and 64 KiB more - two 2 MiB pages and a 64 KiB one in the
        // kernel's tables - and its first 256 bytes filled by the copy
        // engine in between. What comes back is the pattern, the fill at
        // the front.
        let mut props = vk::PhysicalDeviceMemoryProperties::default();
        vkGetPhysicalDeviceMemoryProperties(physical, &mut props);
        let vram_type = (0..props.memory_type_count).find(|&i| {
            let f = props.memory_types[i as usize].property_flags;
            f.contains(vk::MemoryPropertyFlags::DEVICE_LOCAL) && !f.contains(vk::MemoryPropertyFlags::HOST_VISIBLE)
        });
        match vram_type {
            None => say(b"  vram: the driver offers no device-local memory of its own - not tried\n"),
            Some(t) => {
                const BYTES: u64 = (4 << 20) + (64 << 10);
                let usage = vk::BufferUsageFlags::TRANSFER_SRC | vk::BufferUsageFlags::TRANSFER_DST;
                let mk = |code: u32| -> vk::Buffer {
                    let mut b = vk::Buffer::null();
                    check(vkCreateBuffer(device, &vk::BufferCreateInfo { size: BYTES, usage, ..Default::default() },
                                         null, &mut b), code, b"vkCreateBuffer");
                    b
                };
                let (host_in, vram, host_out) = (mk(60), mk(61), mk(62));
                let mut req = vk::MemoryRequirements::default();
                vkGetBufferMemoryRequirements(device, vram, &mut req);
                let mut vmem = vk::DeviceMemory::null();
                check(vkAllocateMemory(device, &vk::MemoryAllocateInfo {
                    allocation_size: req.size, memory_type_index: t, ..Default::default() }, null, &mut vmem),
                      63, b"vkAllocateMemory (vram)");
                check(vkBindBufferMemory(device, vram, vmem, 0), 64, b"vkBindBufferMemory (vram)");
                let mut mapped: *mut c_void = core::ptr::null_mut();
                let refused = vkMapMemory(device, vmem, 0, BYTES, vk::MemoryMapFlags::empty(), &mut mapped)
                    != vk::Result::SUCCESS;
                let host = |b: vk::Buffer, code: u32| -> *mut u32 {
                    let mut r = vk::MemoryRequirements::default();
                    vkGetBufferMemoryRequirements(device, b, &mut r);
                    let m = memory_for(device, &r, code);
                    check(vkBindBufferMemory(device, b, m, 0), code + 1, b"vkBindBufferMemory");
                    let mut p: *mut c_void = core::ptr::null_mut();
                    check(vkMapMemory(device, m, 0, BYTES, vk::MemoryMapFlags::empty(), &mut p), code + 2,
                          b"vkMapMemory");
                    p as *mut u32
                };
                let (inw, outw) = (host(host_in, 65), host(host_out, 68));
                let n = (BYTES / 4) as usize;
                for i in 0..n {
                    inw.add(i).write_volatile((i as u32).wrapping_mul(0x9e37_79b9) ^ 0x5a5a_0000);
                    outw.add(i).write_volatile(SENTINEL);
                }
                let mut c2 = vk::CommandBuffer::null();
                check(vkAllocateCommandBuffers(device, &vk::CommandBufferAllocateInfo {
                    command_pool: pool, level: vk::CommandBufferLevel::PRIMARY, command_buffer_count: 1,
                    ..Default::default() }, &mut c2), 71, b"vkAllocateCommandBuffers");
                check(vkBeginCommandBuffer(c2, &vk::CommandBufferBeginInfo::default()), 72, b"vkBeginCommandBuffer");
                let whole = vk::BufferCopy { src_offset: 0, dst_offset: 0, size: BYTES };
                let tb = vk::MemoryBarrier { src_access_mask: vk::AccessFlags::TRANSFER_WRITE,
                    dst_access_mask: vk::AccessFlags::TRANSFER_READ | vk::AccessFlags::TRANSFER_WRITE, ..Default::default() };
                vkCmdCopyBuffer(c2, host_in, vram, 1, &whole);
                vkCmdPipelineBarrier(c2, vk::PipelineStageFlags::TRANSFER, vk::PipelineStageFlags::TRANSFER,
                                     vk::DependencyFlags::empty(), 1, &tb, 0, core::ptr::null(), 0, core::ptr::null());
                vkCmdFillBuffer(c2, vram, 0, 256, 0x1122_3344);
                vkCmdPipelineBarrier(c2, vk::PipelineStageFlags::TRANSFER, vk::PipelineStageFlags::TRANSFER,
                                     vk::DependencyFlags::empty(), 1, &tb, 0, core::ptr::null(), 0, core::ptr::null());
                vkCmdCopyBuffer(c2, vram, host_out, 1, &whole);
                submit(device, queue, c2);
                let mut wrong = 0u32;
                let mut first_wrong = u32::MAX;
                for i in 0..n {
                    let want = if i < 64 { 0x1122_3344 } else { (i as u32).wrapping_mul(0x9e37_79b9) ^ 0x5a5a_0000 };
                    if outw.add(i).read_volatile() != want {
                        if wrong == 0 { first_wrong = i as u32; }
                        wrong += 1;
                    }
                }
                say(b"  vram: type ");
                number(t as u64);
                say(b", 4 MiB + 64 KiB into the card's memory and back, the first 256 bytes filled there: ");
                if wrong == 0 {
                    say(b"every word right");
                } else {
                    number(wrong as u64);
                    say(b" word(s) wrong, the first at word ");
                    number(first_wrong as u64);
                    right = false;
                }
                say(if refused { b"; mapping it refused, as it must be\n" as &[u8] }
                    else { b"; mapping it was ALLOWED - WRONG\n" });
                right &= refused;
            }
        }
        // ---- the card's memory the program writes (type 2) -----------
        // When the driver also offers DEVICE_LOCAL and HOST_VISIBLE
        // memory beside its own (VRAM.md, BAR1): a pattern written by the
        // processor through the mapping - 2 MiB and 64 KiB more, both
        // page sizes - copied out by the card into host memory; then the
        // card fills its first 256 bytes and the processor reads them
        // back through the mapping. Both directions, every word.
        let seen_type = vram_type.and_then(|_| (0..props.memory_type_count).find(|&i| {
            let f = props.memory_types[i as usize].property_flags;
            f.contains(vk::MemoryPropertyFlags::DEVICE_LOCAL | vk::MemoryPropertyFlags::HOST_VISIBLE)
        }));
        match seen_type {
            None => say(b"  vram seen: the driver offers no device-local memory the processor maps - not tried\n"),
            Some(t) => {
                const BYTES: u64 = (2 << 20) + (64 << 10);
                let usage = vk::BufferUsageFlags::TRANSFER_SRC | vk::BufferUsageFlags::TRANSFER_DST;
                let mk = |code: u32| -> vk::Buffer {
                    let mut b = vk::Buffer::null();
                    check(vkCreateBuffer(device, &vk::BufferCreateInfo { size: BYTES, usage, ..Default::default() },
                                         null, &mut b), code, b"vkCreateBuffer");
                    b
                };
                let (seen, host_out) = (mk(80), mk(81));
                let mut req = vk::MemoryRequirements::default();
                vkGetBufferMemoryRequirements(device, seen, &mut req);
                let mut smem = vk::DeviceMemory::null();
                check(vkAllocateMemory(device, &vk::MemoryAllocateInfo {
                    allocation_size: req.size, memory_type_index: t, ..Default::default() }, null, &mut smem),
                      82, b"vkAllocateMemory (vram seen)");
                check(vkBindBufferMemory(device, seen, smem, 0), 83, b"vkBindBufferMemory (vram seen)");
                let mut sp: *mut c_void = core::ptr::null_mut();
                check(vkMapMemory(device, smem, 0, BYTES, vk::MemoryMapFlags::empty(), &mut sp), 84,
                      b"vkMapMemory (vram seen)");
                let sw = sp as *mut u32;
                let mut r = vk::MemoryRequirements::default();
                vkGetBufferMemoryRequirements(device, host_out, &mut r);
                let om = memory_for(device, &r, 85);
                check(vkBindBufferMemory(device, host_out, om, 0), 86, b"vkBindBufferMemory");
                let mut op: *mut c_void = core::ptr::null_mut();
                check(vkMapMemory(device, om, 0, BYTES, vk::MemoryMapFlags::empty(), &mut op), 87, b"vkMapMemory");
                let outw = op as *mut u32;
                let n = (BYTES / 4) as usize;
                let pattern = |i: usize| (i as u32).wrapping_mul(0x85eb_ca6b) ^ 0xc0de_0000;
                for i in 0..n {
                    sw.add(i).write_volatile(pattern(i));
                    outw.add(i).write_volatile(SENTINEL);
                }
                let mut c3 = vk::CommandBuffer::null();
                check(vkAllocateCommandBuffers(device, &vk::CommandBufferAllocateInfo {
                    command_pool: pool, level: vk::CommandBufferLevel::PRIMARY, command_buffer_count: 1,
                    ..Default::default() }, &mut c3), 88, b"vkAllocateCommandBuffers");
                check(vkBeginCommandBuffer(c3, &vk::CommandBufferBeginInfo::default()), 89, b"vkBeginCommandBuffer");
                let whole = vk::BufferCopy { src_offset: 0, dst_offset: 0, size: BYTES };
                let tb = vk::MemoryBarrier { src_access_mask: vk::AccessFlags::TRANSFER_READ,
                    dst_access_mask: vk::AccessFlags::TRANSFER_WRITE, ..Default::default() };
                vkCmdCopyBuffer(c3, seen, host_out, 1, &whole);
                vkCmdPipelineBarrier(c3, vk::PipelineStageFlags::TRANSFER, vk::PipelineStageFlags::TRANSFER,
                                     vk::DependencyFlags::empty(), 1, &tb, 0, core::ptr::null(), 0, core::ptr::null());
                vkCmdFillBuffer(c3, seen, 0, 256, 0x5566_7788);
                submit(device, queue, c3);
                let mut wrong = 0u32;
                let mut first_wrong = u32::MAX;
                for i in 0..n {
                    if outw.add(i).read_volatile() != pattern(i) {
                        if wrong == 0 { first_wrong = i as u32; }
                        wrong += 1;
                    }
                }
                let mut back_wrong = 0u32;
                for i in 0..64 {
                    if sw.add(i).read_volatile() != 0x5566_7788 { back_wrong += 1; }
                }
                for i in [64usize, 1000, n / 2, n - 1] {
                    if sw.add(i).read_volatile() != pattern(i) { back_wrong += 1; }
                }
                say(b"  vram seen: type ");
                number(t as u64);
                say(b", 2 MiB + 64 KiB written by the processor and copied out by the card: ");
                if wrong == 0 {
                    say(b"every word right");
                } else {
                    number(wrong as u64);
                    say(b" word(s) wrong, the first at word ");
                    number(first_wrong as u64);
                    right = false;
                }
                say(b"; the card's fill read back by the processor: ");
                if back_wrong == 0 {
                    say(b"right\n");
                } else {
                    number(back_wrong as u64);
                    say(b" word(s) WRONG\n");
                    right = false;
                }
                // Given back and taken again: the processor's view must
                // be gone from the program with the memory, and the range
                // reusable - a view left behind would map memory another
                // program is given, and block the next mapping here.
                vkDestroyBuffer(device, seen, null);
                vkFreeMemory(device, smem, null);
                let mut again = vk::DeviceMemory::null();
                let took = vkAllocateMemory(device, &vk::MemoryAllocateInfo {
                    allocation_size: req.size, memory_type_index: t, ..Default::default() }, null, &mut again)
                    == vk::Result::SUCCESS;
                let mut ap: *mut c_void = core::ptr::null_mut();
                let mapped = took && vkMapMemory(device, again, 0, BYTES, vk::MemoryMapFlags::empty(), &mut ap)
                    == vk::Result::SUCCESS;
                let fine = mapped && {
                    let w = ap as *mut u32;
                    w.write_volatile(0x0bad_cafe);
                    w.add(n - 1).write_volatile(0x600d_f00d);
                    w.read_volatile() == 0x0bad_cafe && w.add(n - 1).read_volatile() == 0x600d_f00d
                };
                say(if fine { b"  vram seen: freed, taken again, written and read: right\n" as &[u8] }
                    else { b"  vram seen: freed and taken again - WRONG (not taken, not mapped, or not read back)\n" });
                right &= fine;
            }
        }

        vkDestroyDevice(device, null);
        right &= later_right;
        if right {
            say(b"  every compute and storage buffer value as worked out by hand\n");
            ExitProcess(0)
        }
        say(b"  WRONG: a value came back other than worked out - see the lines above\n");
        ExitProcess(5)
    }
}
