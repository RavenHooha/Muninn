//! Events, query pools and indirect commands on Muninn's Vulkan driver,
//! proved on the card: every value worked out by hand and printed as
//! wanted and got, so one boot settles it.
//!
//! - **events**: set and reset by the host and by the card (sync 1 and
//!   2), a card set waited for by the card in the same command buffer,
//!   and - on a device of its own, last - a card wait for a set the host
//!   makes later: the work behind the wait must not run until then.
//! - **timestamps**: written before and after a draw, increasing, and a
//!   second submission 50 ms later in nanoseconds (timestampPeriod 1).
//! - **occlusion**: cells of 8x8 pixels drawn inside queries, precise and
//!   not - 64 samples a cell; results by the host with and without WAIT,
//!   AVAILABILITY, PARTIAL and 64-bit, and copied by the card the same
//!   ways - an unavailable query's value left alone unless PARTIAL.
//! - **statistics**: a pipeline statistics query around a draw and a
//!   dispatch: input assembly's vertices and primitives and compute
//!   invocations exactly, the rest reported.
//! - **indirect draws**: one draw, three from one buffer with a stride
//!   (each colouring its cell by its draw index), an indexed one, one of
//!   zero instances, and one whose arguments a compute shader wrote -
//!   each cell's pixel read back. Then the pairs, each in a pass of its
//!   own: what one draw leaves behind for the next.
//! - **indirect dispatches**: group counts from the host and from a
//!   compute shader, checked by counting threads and reading
//!   gl_NumWorkGroups.
//!
//! It runs on Windows too, on NVIDIA's own driver, which is how the
//! wanted values themselves are proved.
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
    fn WriteFile(handle: Handle, buffer: *const u8, to_write: u32,
                 written: *mut u32, overlapped: *mut c_void) -> i32;
    fn ExitProcess(code: u32) -> !;
    fn GetProcessHeap() -> Handle;
    fn HeapAlloc(heap: Handle, flags: u32, bytes: usize) -> *mut c_void;
    fn HeapFree(heap: Handle, flags: u32, at: *mut c_void) -> i32;
    fn Sleep(ms: u32);
    fn GetTickCount() -> u32;
}

type Cb = *const c_void;

#[link(name = "vulkan-1", kind = "raw-dylib")]
unsafe extern "system" {
    fn vkCreateInstance(info: *const vk::InstanceCreateInfo<'_>, cb: Cb, out: *mut vk::Instance) -> vk::Result;
    fn vkEnumeratePhysicalDevices(i: vk::Instance, n: *mut u32, out: *mut vk::PhysicalDevice) -> vk::Result;
    fn vkGetPhysicalDeviceMemoryProperties(p: vk::PhysicalDevice, out: *mut vk::PhysicalDeviceMemoryProperties);
    fn vkGetDeviceProcAddr(d: vk::Device, name: *const core::ffi::c_char) -> vk::PFN_vkVoidFunction;
    fn vkGetPhysicalDeviceProperties(p: vk::PhysicalDevice, out: *mut vk::PhysicalDeviceProperties);
    fn vkGetPhysicalDeviceQueueFamilyProperties(p: vk::PhysicalDevice, n: *mut u32,
                                                out: *mut vk::QueueFamilyProperties);
    fn vkCreateDevice(p: vk::PhysicalDevice, info: *const vk::DeviceCreateInfo<'_>, cb: Cb,
                      out: *mut vk::Device) -> vk::Result;
    fn vkDestroyDevice(d: vk::Device, cb: Cb);
    fn vkGetDeviceQueue(d: vk::Device, family: u32, index: u32, out: *mut vk::Queue);
    fn vkCreateImage(d: vk::Device, info: *const vk::ImageCreateInfo<'_>, cb: Cb, out: *mut vk::Image) -> vk::Result;
    fn vkGetImageMemoryRequirements(d: vk::Device, i: vk::Image, out: *mut vk::MemoryRequirements);
    fn vkBindImageMemory(d: vk::Device, i: vk::Image, m: vk::DeviceMemory, offset: u64) -> vk::Result;
    fn vkGetImageSubresourceLayout(d: vk::Device, i: vk::Image, s: *const vk::ImageSubresource,
                                   out: *mut vk::SubresourceLayout);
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
    fn vkCmdBindIndexBuffer(c: vk::CommandBuffer, b: vk::Buffer, offset: u64, ty: vk::IndexType);
    fn vkCmdPushConstants(c: vk::CommandBuffer, layout: vk::PipelineLayout, stages: vk::ShaderStageFlags,
                          offset: u32, size: u32, values: *const c_void);
    fn vkCmdDispatch(c: vk::CommandBuffer, x: u32, y: u32, z: u32);
    fn vkCmdDispatchIndirect(c: vk::CommandBuffer, b: vk::Buffer, offset: u64);
    fn vkCmdPipelineBarrier(c: vk::CommandBuffer, src: vk::PipelineStageFlags, dst: vk::PipelineStageFlags,
                            dep: vk::DependencyFlags, m: u32, mb: *const vk::MemoryBarrier<'_>,
                            b: u32, bb: *const vk::BufferMemoryBarrier<'_>, i: u32,
                            ib: *const vk::ImageMemoryBarrier<'_>);
    fn vkCmdSetViewport(c: vk::CommandBuffer, first: u32, n: u32, v: *const vk::Viewport);
    fn vkCmdSetScissor(c: vk::CommandBuffer, first: u32, n: u32, r: *const vk::Rect2D);
    fn vkCmdDraw(c: vk::CommandBuffer, vertices: u32, instances: u32, first: u32, first_instance: u32);
    fn vkCmdDrawIndirect(c: vk::CommandBuffer, b: vk::Buffer, offset: u64, count: u32, stride: u32);
    fn vkCmdDrawIndexedIndirect(c: vk::CommandBuffer, b: vk::Buffer, offset: u64, count: u32, stride: u32);
    fn vkCmdFillBuffer(c: vk::CommandBuffer, b: vk::Buffer, offset: u64, size: u64, data: u32);
    fn vkQueueSubmit(q: vk::Queue, n: u32, s: *const vk::SubmitInfo<'_>, fence: vk::Fence) -> vk::Result;
    fn vkCreateFence(d: vk::Device, info: *const vk::FenceCreateInfo<'_>, cb: Cb, out: *mut vk::Fence) -> vk::Result;
    fn vkWaitForFences(d: vk::Device, n: u32, fences: *const vk::Fence, all: vk::Bool32, timeout: u64) -> vk::Result;
    fn vkGetFenceStatus(d: vk::Device, f: vk::Fence) -> vk::Result;
    fn vkCreateEvent(d: vk::Device, info: *const vk::EventCreateInfo<'_>, cb: Cb, out: *mut vk::Event) -> vk::Result;
    fn vkGetEventStatus(d: vk::Device, e: vk::Event) -> vk::Result;
    fn vkSetEvent(d: vk::Device, e: vk::Event) -> vk::Result;
    fn vkResetEvent(d: vk::Device, e: vk::Event) -> vk::Result;
    fn vkCmdSetEvent(c: vk::CommandBuffer, e: vk::Event, stages: vk::PipelineStageFlags);
    fn vkCmdSetEvent2(c: vk::CommandBuffer, e: vk::Event, dep: *const vk::DependencyInfo<'_>);
    fn vkCmdResetEvent2(c: vk::CommandBuffer, e: vk::Event, stages: vk::PipelineStageFlags2);
    fn vkCmdWaitEvents(c: vk::CommandBuffer, n: u32, events: *const vk::Event, src: vk::PipelineStageFlags,
                       dst: vk::PipelineStageFlags, m: u32, mb: *const vk::MemoryBarrier<'_>, b: u32,
                       bb: *const vk::BufferMemoryBarrier<'_>, i: u32, ib: *const vk::ImageMemoryBarrier<'_>);
    fn vkCmdWaitEvents2(c: vk::CommandBuffer, n: u32, events: *const vk::Event, deps: *const vk::DependencyInfo<'_>);
    fn vkCreateQueryPool(d: vk::Device, info: *const vk::QueryPoolCreateInfo<'_>, cb: Cb,
                         out: *mut vk::QueryPool) -> vk::Result;
    fn vkResetQueryPool(d: vk::Device, p: vk::QueryPool, first: u32, n: u32);
    fn vkGetQueryPoolResults(d: vk::Device, p: vk::QueryPool, first: u32, n: u32, size: usize, data: *mut c_void,
                             stride: u64, flags: vk::QueryResultFlags) -> vk::Result;
    fn vkCmdResetQueryPool(c: vk::CommandBuffer, p: vk::QueryPool, first: u32, n: u32);
    fn vkCmdBeginQuery(c: vk::CommandBuffer, p: vk::QueryPool, q: u32, flags: vk::QueryControlFlags);
    fn vkCmdEndQuery(c: vk::CommandBuffer, p: vk::QueryPool, q: u32);
    fn vkCmdWriteTimestamp(c: vk::CommandBuffer, stage: vk::PipelineStageFlags, p: vk::QueryPool, q: u32);
    fn vkCmdWriteTimestamp2(c: vk::CommandBuffer, stage: vk::PipelineStageFlags2, p: vk::QueryPool, q: u32);
    fn vkCmdCopyQueryPoolResults(c: vk::CommandBuffer, p: vk::QueryPool, first: u32, n: u32, dst: vk::Buffer,
                                 offset: u64, stride: u64, flags: vk::QueryResultFlags);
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
        let out = GetStdHandle(-11i32 as u32);
        // Redirected to a file or a pipe, it is not a console.
        if WriteConsoleA(out, text.as_ptr(), text.len() as u32, &mut written, core::ptr::null_mut()) == 0 {
            WriteFile(out, text.as_ptr(), text.len() as u32, &mut written, core::ptr::null_mut());
        }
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

/// One value's line: wanted, got, and the verdict.
fn want(what: &[u8], want: u64, got: u64) -> bool {
    say(b"  ");
    say(what);
    say(b": want ");
    hex(want);
    say(b" got ");
    hex(got);
    let right = want == got;
    say(if right { b"\n" } else { b" - WRONG\n" });
    right
}

/// A value in a range: low <= got <= high.
fn within(what: &[u8], low: u64, high: u64, got: u64) -> bool {
    say(b"  ");
    say(what);
    say(b": want ");
    number(low);
    say(b"..=");
    number(high);
    say(b" got ");
    number(got);
    let right = low <= got && got <= high;
    say(if right { b"\n" } else { b" - WRONG\n" });
    right
}

/// A value printed, not judged.
fn note(what: &[u8], got: u64) {
    say(b"  ");
    say(what);
    say(b": ");
    number(got);
    say(b" (reported, not judged)\n");
}

fn words(bytes: &[u8]) -> Vec<u32> {
    bytes.chunks(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
}

static CELL_VERT: &[u8] = include_bytes!("../shaders/cell.vert.spv");
static CELL_FRAG: &[u8] = include_bytes!("../shaders/cell.frag.spv");
static COUNT: &[u8] = include_bytes!("../shaders/count.comp.spv");
static ARGS: &[u8] = include_bytes!("../shaders/args.comp.spv");

const SIDE: u32 = 64;
const COLOUR: vk::Format = vk::Format::B8G8R8A8_UNORM;
const SENTINEL: u32 = 0xdead_beef;

// ---- the pieces -----------------------------------------------------------------

struct Gpu {
    device: vk::Device,
    queue: vk::Queue,
    pool: vk::CommandPool,
    memory: vk::PhysicalDeviceMemoryProperties,
}

impl Gpu {
    unsafe fn new(physical: vk::PhysicalDevice, code: u32) -> Gpu {
        let null = core::ptr::null();
        unsafe {
            let priority = [1.0f32];
            let qinfo = vk::DeviceQueueCreateInfo {
                queue_family_index: 0, queue_count: 1, p_queue_priorities: priority.as_ptr(), ..Default::default()
            };
            let mut v11 = vk::PhysicalDeviceVulkan11Features { shader_draw_parameters: vk::TRUE, ..Default::default() };
            let mut v12 = vk::PhysicalDeviceVulkan12Features {
                host_query_reset: vk::TRUE, ..Default::default()
            };
            let mut v13 = vk::PhysicalDeviceVulkan13Features {
                dynamic_rendering: vk::TRUE, synchronization2: vk::TRUE, ..Default::default()
            };
            v12.p_next = &mut v13 as *mut _ as *mut c_void;
            v11.p_next = &mut v12 as *mut _ as *mut c_void;
            let features = vk::PhysicalDeviceFeatures {
                multi_draw_indirect: vk::TRUE, draw_indirect_first_instance: vk::TRUE,
                occlusion_query_precise: vk::TRUE, ..Default::default()
            };
            let dinfo = vk::DeviceCreateInfo {
                p_next: &mut v11 as *mut _ as *const c_void,
                queue_create_info_count: 1, p_queue_create_infos: &qinfo, p_enabled_features: &features,
                ..Default::default()
            };
            let mut device = vk::Device::null();
            let r = vkCreateDevice(physical, &dinfo, null, &mut device);
            if r == vk::Result::ERROR_INITIALIZATION_FAILED {
                say(b"  no device - no card here, or no desktop on it.\n");
                ExitProcess(3);
            }
            check(r, code, b"vkCreateDevice");
            let mut queue = vk::Queue::null();
            vkGetDeviceQueue(device, 0, 0, &mut queue);
            let mut pool = vk::CommandPool::null();
            check(vkCreateCommandPool(device, &vk::CommandPoolCreateInfo::default(), null, &mut pool),
                  code + 1, b"vkCreateCommandPool");
            let mut memory = vk::PhysicalDeviceMemoryProperties::default();
            vkGetPhysicalDeviceMemoryProperties(physical, &mut memory);
            Gpu { device, queue, pool, memory }
        }
    }

    /// A command buffer, begun.
    unsafe fn begin(&self) -> vk::CommandBuffer {
        let mut cmd = vk::CommandBuffer::null();
        unsafe {
            check(vkAllocateCommandBuffers(self.device, &vk::CommandBufferAllocateInfo {
                command_pool: self.pool, level: vk::CommandBufferLevel::PRIMARY, command_buffer_count: 1,
                ..Default::default() }, &mut cmd), 14, b"vkAllocateCommandBuffers");
            check(vkBeginCommandBuffer(cmd, &vk::CommandBufferBeginInfo::default()), 15, b"vkBeginCommandBuffer");
        }
        cmd
    }

    /// Ended and submitted with a fence of its own: the fence.
    unsafe fn submit(&self, cmd: vk::CommandBuffer) -> vk::Fence {
        let mut fence = vk::Fence::null();
        unsafe {
            check(vkEndCommandBuffer(cmd), 16, b"vkEndCommandBuffer");
            check(vkCreateFence(self.device, &vk::FenceCreateInfo::default(), core::ptr::null(), &mut fence),
                  17, b"vkCreateFence");
            check(vkQueueSubmit(self.queue, 1, &vk::SubmitInfo {
                command_buffer_count: 1, p_command_buffers: &cmd, ..Default::default() }, fence), 18, b"vkQueueSubmit");
        }
        fence
    }

    /// Submitted and waited for, two seconds at most - a hang must not
    /// hold the boot. True when it finished.
    unsafe fn run(&self, cmd: vk::CommandBuffer) -> bool {
        unsafe {
            let fence = self.submit(cmd);
            let done = vkWaitForFences(self.device, 1, &fence, vk::TRUE, 2_000_000_000) == vk::Result::SUCCESS;
            if !done {
                say(b"  WRONG: the work did not finish in 2 s\n");
            }
            done
        }
    }

    unsafe fn memory(&self, req: &vk::MemoryRequirements, code: u32) -> vk::DeviceMemory {
        let mut m = vk::DeviceMemory::null();
        // The first type the program can see that the resource takes.
        let seen = vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT;
        let ty = (0..self.memory.memory_type_count).find(|&i| {
            req.memory_type_bits & (1 << i) != 0
                && self.memory.memory_types[i as usize].property_flags.contains(seen)
        });
        let Some(ty) = ty else {
            say(b"  WRONG: no memory the program can see for this\n");
            unsafe { ExitProcess(code) }
        };
        unsafe {
            check(vkAllocateMemory(self.device, &vk::MemoryAllocateInfo {
                allocation_size: req.size, memory_type_index: ty, ..Default::default() }, core::ptr::null(), &mut m),
                  code, b"vkAllocateMemory");
        }
        m
    }

    /// A buffer of `bytes` and where the program sees it.
    unsafe fn buffer(&self, bytes: u64, usage: vk::BufferUsageFlags, code: u32) -> (vk::Buffer, *mut u32) {
        unsafe {
            let mut b = vk::Buffer::null();
            check(vkCreateBuffer(self.device, &vk::BufferCreateInfo { size: bytes, usage, ..Default::default() },
                                 core::ptr::null(), &mut b), code, b"vkCreateBuffer");
            let mut req = vk::MemoryRequirements::default();
            vkGetBufferMemoryRequirements(self.device, b, &mut req);
            let m = self.memory(&req, code + 1);
            check(vkBindBufferMemory(self.device, b, m, 0), code + 2, b"vkBindBufferMemory");
            let mut p: *mut c_void = core::ptr::null_mut();
            check(vkMapMemory(self.device, m, 0, bytes, vk::MemoryMapFlags::empty(), &mut p), code + 3, b"vkMapMemory");
            (b, p as *mut u32)
        }
    }

    unsafe fn module(&self, spirv: &[u8], code: u32) -> vk::ShaderModule {
        let w = words(spirv);
        let mut m = vk::ShaderModule::null();
        unsafe {
            check(vkCreateShaderModule(self.device, &vk::ShaderModuleCreateInfo {
                code_size: spirv.len(), p_code: w.as_ptr(), ..Default::default() }, core::ptr::null(), &mut m),
                  code, b"vkCreateShaderModule");
        }
        m
    }

    unsafe fn event(&self) -> vk::Event {
        let mut e = vk::Event::null();
        unsafe {
            check(vkCreateEvent(self.device, &vk::EventCreateInfo::default(), core::ptr::null(), &mut e),
                  19, b"vkCreateEvent");
        }
        e
    }

    unsafe fn status(&self, e: vk::Event) -> u64 {
        unsafe { vkGetEventStatus(self.device, e).as_raw() as u64 }
    }
}

/// A compute pipeline over one storage buffer with `push` bytes of push
/// constants: the pipeline, its layout, and a set naming `buf`.
unsafe fn compute(g: &Gpu, spirv: &[u8], push: u32, buf: vk::Buffer, range: u64, code: u32)
                  -> (vk::Pipeline, vk::PipelineLayout, vk::DescriptorSet) {
    let null = core::ptr::null();
    unsafe {
        let b = vk::DescriptorSetLayoutBinding {
            binding: 0, descriptor_type: vk::DescriptorType::STORAGE_BUFFER, descriptor_count: 1,
            stage_flags: vk::ShaderStageFlags::COMPUTE, ..Default::default()
        };
        let mut set_layout = vk::DescriptorSetLayout::null();
        check(vkCreateDescriptorSetLayout(g.device, &vk::DescriptorSetLayoutCreateInfo {
            binding_count: 1, p_bindings: &b, ..Default::default() }, null, &mut set_layout), code,
              b"vkCreateDescriptorSetLayout");
        let range_pc = vk::PushConstantRange { stage_flags: vk::ShaderStageFlags::COMPUTE, offset: 0, size: push };
        let mut layout = vk::PipelineLayout::null();
        check(vkCreatePipelineLayout(g.device, &vk::PipelineLayoutCreateInfo {
            set_layout_count: 1, p_set_layouts: &set_layout,
            push_constant_range_count: (push > 0) as u32, p_push_constant_ranges: &range_pc,
            ..Default::default() }, null, &mut layout), code + 1, b"vkCreatePipelineLayout");
        let sizes = [vk::DescriptorPoolSize { ty: vk::DescriptorType::STORAGE_BUFFER, descriptor_count: 1 }];
        let mut dpool = vk::DescriptorPool::null();
        check(vkCreateDescriptorPool(g.device, &vk::DescriptorPoolCreateInfo {
            max_sets: 1, pool_size_count: 1, p_pool_sizes: sizes.as_ptr(), ..Default::default() }, null, &mut dpool),
              code + 2, b"vkCreateDescriptorPool");
        let mut set = vk::DescriptorSet::null();
        check(vkAllocateDescriptorSets(g.device, &vk::DescriptorSetAllocateInfo {
            descriptor_pool: dpool, descriptor_set_count: 1, p_set_layouts: &set_layout, ..Default::default() },
            &mut set), code + 3, b"vkAllocateDescriptorSets");
        let info = vk::DescriptorBufferInfo { buffer: buf, offset: 0, range };
        vkUpdateDescriptorSets(g.device, 1, &vk::WriteDescriptorSet {
            dst_set: set, dst_binding: 0, descriptor_count: 1, descriptor_type: vk::DescriptorType::STORAGE_BUFFER,
            p_buffer_info: &info, ..Default::default() }, 0, core::ptr::null());
        let stage = vk::PipelineShaderStageCreateInfo {
            stage: vk::ShaderStageFlags::COMPUTE, module: g.module(spirv, code + 4), p_name: c"main".as_ptr(),
            ..Default::default()
        };
        let mut p = vk::Pipeline::null();
        check(vkCreateComputePipelines(g.device, vk::PipelineCache::null(), 1, &vk::ComputePipelineCreateInfo {
            stage, layout, ..Default::default() }, null, &mut p), code + 5, b"vkCreateComputePipelines");
        (p, layout, set)
    }
}

/// The 64x64 target and the cell pipeline: the image, its view, the
/// pixels as the program sees them, their row pitch, and the pipeline.
struct Target {
    view: vk::ImageView,
    pixels: *const u8,
    pitch: u64,
    pipeline: vk::Pipeline,
}

unsafe fn target(g: &Gpu) -> Target {
    let null = core::ptr::null();
    unsafe {
        let mut image = vk::Image::null();
        check(vkCreateImage(g.device, &vk::ImageCreateInfo {
            image_type: vk::ImageType::TYPE_2D, format: COLOUR,
            extent: vk::Extent3D { width: SIDE, height: SIDE, depth: 1 },
            mip_levels: 1, array_layers: 1, samples: vk::SampleCountFlags::TYPE_1,
            tiling: vk::ImageTiling::LINEAR, usage: vk::ImageUsageFlags::COLOR_ATTACHMENT,
            ..Default::default() }, null, &mut image), 30, b"vkCreateImage");
        let mut req = vk::MemoryRequirements::default();
        vkGetImageMemoryRequirements(g.device, image, &mut req);
        let mem = g.memory(&req, 31);
        check(vkBindImageMemory(g.device, image, mem, 0), 32, b"vkBindImageMemory");
        let mut view = vk::ImageView::null();
        check(vkCreateImageView(g.device, &vk::ImageViewCreateInfo {
            image, view_type: vk::ImageViewType::TYPE_2D, format: COLOUR,
            subresource_range: vk::ImageSubresourceRange {
                aspect_mask: vk::ImageAspectFlags::COLOR, base_mip_level: 0, level_count: 1,
                base_array_layer: 0, layer_count: 1,
            }, ..Default::default() }, null, &mut view), 33, b"vkCreateImageView");
        let mut layout = vk::SubresourceLayout::default();
        vkGetImageSubresourceLayout(g.device, image, &vk::ImageSubresource {
            aspect_mask: vk::ImageAspectFlags::COLOR, mip_level: 0, array_layer: 0 }, &mut layout);
        let mut p: *mut c_void = core::ptr::null_mut();
        check(vkMapMemory(g.device, mem, 0, req.size, vk::MemoryMapFlags::empty(), &mut p), 34, b"vkMapMemory");

        let mut pl = vk::PipelineLayout::null();
        check(vkCreatePipelineLayout(g.device, &vk::PipelineLayoutCreateInfo::default(), null, &mut pl),
              35, b"vkCreatePipelineLayout");
        let stages = [
            vk::PipelineShaderStageCreateInfo {
                stage: vk::ShaderStageFlags::VERTEX, module: g.module(CELL_VERT, 36), p_name: c"main".as_ptr(),
                ..Default::default()
            },
            vk::PipelineShaderStageCreateInfo {
                stage: vk::ShaderStageFlags::FRAGMENT, module: g.module(CELL_FRAG, 36), p_name: c"main".as_ptr(),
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
            p_dynamic_state: &dynamic_state, layout: pl,
            ..Default::default()
        };
        let mut pipeline = vk::Pipeline::null();
        check(vkCreateGraphicsPipelines(g.device, vk::PipelineCache::null(), 1, &info, null, &mut pipeline),
              37, b"vkCreateGraphicsPipelines");
        Target { view, pixels: (p as *const u8).add(layout.offset as usize), pitch: layout.row_pitch, pipeline }
    }
}

/// Rendering into the target, cleared to black, with the cell pipeline.
unsafe fn begin_pass(cmd: vk::CommandBuffer, t: &Target) {
    let attachment = vk::RenderingAttachmentInfo {
        image_view: t.view, image_layout: vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
        load_op: vk::AttachmentLoadOp::CLEAR, store_op: vk::AttachmentStoreOp::STORE,
        clear_value: vk::ClearValue { color: vk::ClearColorValue { float32: [0.0, 0.0, 0.0, 1.0] } },
        ..Default::default()
    };
    let area = vk::Rect2D { offset: vk::Offset2D { x: 0, y: 0 }, extent: vk::Extent2D { width: SIDE, height: SIDE } };
    unsafe {
        vkCmdBeginRendering(cmd, &vk::RenderingInfo {
            render_area: area, layer_count: 1, color_attachment_count: 1, p_color_attachments: &attachment,
            ..Default::default()
        });
        vkCmdSetViewport(cmd, 0, 1, &vk::Viewport {
            x: 0.0, y: 0.0, width: SIDE as f32, height: SIDE as f32, min_depth: 0.0, max_depth: 1.0 });
        vkCmdSetScissor(cmd, 0, 1, &area);
        vkCmdBindPipeline(cmd, vk::PipelineBindPoint::GRAPHICS, t.pipeline);
    }
}

/// A cell's centre pixel: (red, green).
unsafe fn cell(t: &Target, column: u32, row: u32) -> (u8, u8) {
    let (x, y) = (column * 8 + 4, row * 8 + 4);
    unsafe {
        let at = t.pixels.add((y as u64 * t.pitch + x as u64 * 4) as usize);
        (at.add(2).read_volatile(), at.add(1).read_volatile())
    }
}

/// A cell wanted covered by draw `index` (red (index + 1) * 64, green
/// 255), or empty (None: black).
unsafe fn want_cell(what: &[u8], t: &Target, column: u32, row: u32, index: Option<u32>) -> bool {
    let (r, g) = unsafe { cell(t, column, row) };
    say(b"  ");
    say(what);
    say(b" cell (");
    number(column as u64);
    say(b", ");
    number(row as u64);
    say(b"): want ");
    let right = match index {
        Some(i) => {
            let wr = ((i + 1) * 64).min(255) as i32;
            say(b"red ");
            number(wr as u64);
            say(b" green 255");
            (r as i32 - wr).abs() <= 2 && g >= 253
        }
        None => {
            say(b"black");
            r <= 2 && g <= 2
        }
    };
    say(b" got red ");
    number(r as u64);
    say(b" green ");
    number(g as u64);
    say(if right { b"\n" } else { b" - WRONG\n" });
    right
}

fn all_commands() -> vk::DependencyInfo<'static> {
    vk::DependencyInfo::default()
}

// ---- the cases --------------------------------------------------------------------

unsafe fn events(g: &Gpu, t: &Target) -> bool {
    let mut right = true;
    unsafe {
        say(b"events, from the host\n");
        let e = g.event();
        right &= want(b"new event's status (VK_EVENT_RESET 4)", 4, g.status(e));
        check(vkSetEvent(g.device, e), 40, b"vkSetEvent");
        right &= want(b"after vkSetEvent (VK_EVENT_SET 3)", 3, g.status(e));
        check(vkResetEvent(g.device, e), 41, b"vkResetEvent");
        right &= want(b"after vkResetEvent", 4, g.status(e));

        say(b"events, set and reset by the card\n");
        // Sync 2's set from ALL_COMMANDS, behind a draw - DXVK's EVENT query.
        let e2 = g.event();
        let cmd = g.begin();
        begin_pass(cmd, t);
        vkCmdDraw(cmd, 6, 1, 0, 0);
        vkCmdEndRendering(cmd);
        let mb = vk::MemoryBarrier2 { src_stage_mask: vk::PipelineStageFlags2::ALL_COMMANDS, ..Default::default() };
        let dep = vk::DependencyInfo { memory_barrier_count: 1, p_memory_barriers: &mb, ..all_commands() };
        vkCmdSetEvent2(cmd, e2, &dep);
        right &= want(b"before the submission: still reset", 4, g.status(e2));
        right &= g.run(cmd);
        right &= want(b"vkCmdSetEvent2 (ALL_COMMANDS) after a draw", 3, g.status(e2));
        // Sync 1's set at the pixel shader, and one at the top of the pipe.
        let e3 = g.event();
        let e4 = g.event();
        let cmd = g.begin();
        begin_pass(cmd, t);
        vkCmdDraw(cmd, 6, 2, 0, 0);
        vkCmdEndRendering(cmd);
        vkCmdSetEvent(cmd, e3, vk::PipelineStageFlags::FRAGMENT_SHADER);
        vkCmdSetEvent(cmd, e4, vk::PipelineStageFlags::TOP_OF_PIPE);
        right &= g.run(cmd);
        right &= want(b"vkCmdSetEvent (FRAGMENT_SHADER)", 3, g.status(e3));
        right &= want(b"vkCmdSetEvent (TOP_OF_PIPE)", 3, g.status(e4));
        // Reset by the card.
        check(vkSetEvent(g.device, e), 42, b"vkSetEvent");
        let cmd = g.begin();
        vkCmdResetEvent2(cmd, e, vk::PipelineStageFlags2::ALL_COMMANDS);
        right &= g.run(cmd);
        right &= want(b"vkCmdResetEvent2 of a host-set event", 4, g.status(e));

        say(b"events, set and waited for by the card in one command buffer\n");
        // The draw, a set, a wait for it, then a fill the wait holds back:
        // it must finish (not hang) and the fill land.
        let (buf, w) = g.buffer(256, vk::BufferUsageFlags::TRANSFER_DST, 43);
        for i in 0..64 {
            w.add(i).write_volatile(SENTINEL);
        }
        let e5 = g.event();
        let e6 = g.event();
        let cmd = g.begin();
        begin_pass(cmd, t);
        vkCmdDraw(cmd, 6, 1, 0, 0);
        vkCmdEndRendering(cmd);
        vkCmdSetEvent2(cmd, e5, &dep);
        vkCmdWaitEvents2(cmd, 1, &e5, &dep);
        vkCmdFillBuffer(cmd, buf, 0, 16, 0x1234_5678);
        vkCmdSetEvent(cmd, e6, vk::PipelineStageFlags::ALL_COMMANDS);
        vkCmdWaitEvents(cmd, 1, &e6, vk::PipelineStageFlags::ALL_COMMANDS, vk::PipelineStageFlags::TRANSFER,
                        0, core::ptr::null(), 0, core::ptr::null(), 0, core::ptr::null());
        vkCmdFillBuffer(cmd, buf, 16, 16, 0x9abc_def0);
        right &= g.run(cmd);
        right &= want(b"fill after vkCmdWaitEvents2 on a card set", 0x1234_5678, w.read_volatile() as u64);
        right &= want(b"fill after vkCmdWaitEvents on a card set", 0x9abc_def0, w.add(4).read_volatile() as u64);
        right &= want(b"word past both fills", SENTINEL as u64, w.add(8).read_volatile() as u64);
    }
    right
}

unsafe fn timestamps(g: &Gpu, t: &Target) -> bool {
    let mut right = true;
    unsafe {
        say(b"timestamps\n");
        let mut pool = vk::QueryPool::null();
        check(vkCreateQueryPool(g.device, &vk::QueryPoolCreateInfo {
            query_type: vk::QueryType::TIMESTAMP, query_count: 4, ..Default::default() }, core::ptr::null(), &mut pool),
              50, b"vkCreateQueryPool (timestamps)");
        let cmd = g.begin();
        vkCmdResetQueryPool(cmd, pool, 0, 4);
        vkCmdWriteTimestamp2(cmd, vk::PipelineStageFlags2::TOP_OF_PIPE, pool, 0);
        begin_pass(cmd, t);
        vkCmdDraw(cmd, 6, 8, 0, 0);
        vkCmdEndRendering(cmd);
        vkCmdWriteTimestamp(cmd, vk::PipelineStageFlags::BOTTOM_OF_PIPE, pool, 1);
        right &= g.run(cmd);
        let mut r = [0u64; 4];
        let got = vkGetQueryPoolResults(g.device, pool, 0, 2, 32, r.as_mut_ptr() as *mut c_void, 16,
                                        vk::QueryResultFlags::TYPE_64 | vk::QueryResultFlags::WITH_AVAILABILITY);
        right &= want(b"vkGetQueryPoolResults (64-bit, availability)", 0, got.as_raw() as u64);
        right &= want(b"timestamp 0 available", 1, r[1]);
        right &= want(b"timestamp 1 available", 1, r[3]);
        right &= within(b"timestamp 0 (ns, not zero)", 1, u64::MAX, r[0]);
        right &= within(b"timestamp 1 - timestamp 0 (ns, a draw: under 0.1 s)", 0, 100_000_000, r[2].wrapping_sub(r[0]));
        let before = GetTickCount();
        Sleep(50);
        let cmd = g.begin();
        vkCmdWriteTimestamp2(cmd, vk::PipelineStageFlags2::ALL_COMMANDS, pool, 2);
        right &= g.run(cmd);
        let ms = GetTickCount().wrapping_sub(before) as u64;
        let mut t2 = 0u64;
        let got = vkGetQueryPoolResults(g.device, pool, 2, 1, 8, &mut t2 as *mut u64 as *mut c_void, 8,
                                        vk::QueryResultFlags::TYPE_64 | vk::QueryResultFlags::WAIT);
        right &= want(b"vkGetQueryPoolResults (WAIT)", 0, got.as_raw() as u64);
        say(b"  the processor saw ");
        number(ms);
        say(b" ms between the submissions\n");
        // At least the sleep (less the tick's 16 ms grain), at most the
        // processor's interval and a margin.
        right &= within(b"timestamp 2 - timestamp 1 (ns)", 30_000_000, (ms + 50) * 1_000_000, t2.wrapping_sub(r[2]));
        // Query 3 was reset and never written: NOT_READY, nothing
        // written but the availability.
        let mut r3 = [SENTINEL; 2];
        let got = vkGetQueryPoolResults(g.device, pool, 3, 1, 8, r3.as_mut_ptr() as *mut c_void, 8,
                                        vk::QueryResultFlags::WITH_AVAILABILITY);
        right &= want(b"an unwritten timestamp: VK_NOT_READY (1)", 1, got.as_raw() as u64);
        right &= want(b"  its result word (32-bit, untouched)", SENTINEL as u64, r3[0] as u64);
        right &= want(b"  its availability", 0, r3[1] as u64);
    }
    right
}

unsafe fn occlusion(g: &Gpu, t: &Target) -> bool {
    use vk::QueryResultFlags as F;
    let mut right = true;
    unsafe {
        say(b"occlusion: 64 samples a cell\n");
        let mut pool = vk::QueryPool::null();
        check(vkCreateQueryPool(g.device, &vk::QueryPoolCreateInfo {
            query_type: vk::QueryType::OCCLUSION, query_count: 4, ..Default::default() }, core::ptr::null(), &mut pool),
              51, b"vkCreateQueryPool (occlusion)");
        vkResetQueryPool(g.device, pool, 0, 4);
        let cmd = g.begin();
        begin_pass(cmd, t);
        vkCmdBeginQuery(cmd, pool, 0, vk::QueryControlFlags::PRECISE);
        vkCmdDraw(cmd, 6, 3, 0, 0);
        vkCmdEndQuery(cmd, pool, 0);
        vkCmdBeginQuery(cmd, pool, 1, vk::QueryControlFlags::empty());
        vkCmdEndQuery(cmd, pool, 1);
        vkCmdBeginQuery(cmd, pool, 2, vk::QueryControlFlags::empty());
        vkCmdDraw(cmd, 6, 1, 8, 0);
        vkCmdDraw(cmd, 6, 2, 16, 4);
        vkCmdEndQuery(cmd, pool, 2);
        vkCmdEndRendering(cmd);
        right &= g.run(cmd);
        let mut r = [0u64; 3];
        let got = vkGetQueryPoolResults(g.device, pool, 0, 3, 24, r.as_mut_ptr() as *mut c_void, 8, F::TYPE_64 | F::WAIT);
        right &= want(b"vkGetQueryPoolResults (64-bit, WAIT)", 0, got.as_raw() as u64);
        right &= want(b"query 0: three cells, precise (192)", 192, r[0]);
        right &= want(b"query 1: no draw (0)", 0, r[1]);
        right &= want(b"query 2: two draws of 1 and 2 cells (192)", 192, r[2]);
        let mut r32 = [SENTINEL; 2];
        let got = vkGetQueryPoolResults(g.device, pool, 0, 1, 8, r32.as_mut_ptr() as *mut c_void, 8,
                                        F::WITH_AVAILABILITY);
        right &= want(b"vkGetQueryPoolResults (32-bit, availability)", 0, got.as_raw() as u64);
        right &= want(b"  query 0 (32-bit)", 192, r32[0] as u64);
        right &= want(b"  query 0 available", 1, r32[1] as u64);
        let mut u = [SENTINEL as u64; 2];
        let got = vkGetQueryPoolResults(g.device, pool, 3, 1, 16, u.as_mut_ptr() as *mut c_void, 16,
                                        F::TYPE_64 | F::WITH_AVAILABILITY);
        right &= want(b"query 3, never begun: VK_NOT_READY (1)", 1, got.as_raw() as u64);
        right &= want(b"  its result (untouched)", SENTINEL as u64, u[0]);
        right &= want(b"  its availability", 0, u[1]);
        let got = vkGetQueryPoolResults(g.device, pool, 3, 1, 16, u.as_mut_ptr() as *mut c_void, 16,
                                        F::TYPE_64 | F::WITH_AVAILABILITY | F::PARTIAL);
        right &= want(b"query 3 with PARTIAL: VK_NOT_READY", 1, got.as_raw() as u64);
        right &= want(b"  its partial result (zero)", 0, u[0]);

        say(b"occlusion results copied by the card\n");
        let (buf, w) = g.buffer(512, vk::BufferUsageFlags::TRANSFER_DST, 52);
        for i in 0..128 {
            w.add(i).write_volatile(SENTINEL);
        }
        let cmd = g.begin();
        // Words 0-5: queries 0-2 in 64 bits, WAIT.
        vkCmdCopyQueryPoolResults(cmd, pool, 0, 3, buf, 0, 8, F::TYPE_64 | F::WAIT);
        // Words 8-9: query 0 in 32 bits with its availability.
        vkCmdCopyQueryPoolResults(cmd, pool, 0, 1, buf, 32, 8, F::WITH_AVAILABILITY);
        // Words 12-15: query 2 in 64 bits with its availability.
        vkCmdCopyQueryPoolResults(cmd, pool, 2, 1, buf, 48, 16, F::TYPE_64 | F::WITH_AVAILABILITY);
        // Words 16-19: query 3, unavailable, neither WAIT nor PARTIAL:
        // its value left alone, its availability (64-bit) zero.
        vkCmdCopyQueryPoolResults(cmd, pool, 3, 1, buf, 64, 16, F::TYPE_64 | F::WITH_AVAILABILITY);
        // Words 20-23: the same with PARTIAL: zero, and zero.
        vkCmdCopyQueryPoolResults(cmd, pool, 3, 1, buf, 80, 16, F::TYPE_64 | F::WITH_AVAILABILITY | F::PARTIAL);
        // Words 24-27: queries 0 and 1 in 32 bits, stride 8, neither
        // flag: each available, so copied - the render enable passing.
        vkCmdCopyQueryPoolResults(cmd, pool, 0, 2, buf, 96, 8, F::WITH_AVAILABILITY);
        right &= g.run(cmd);
        let r = |i: usize| w.add(i).read_volatile() as u64;
        right &= want(b"copy, 64-bit WAIT: query 0 low", 192, r(0));
        right &= want(b"copy, 64-bit WAIT: query 0 high", 0, r(1));
        right &= want(b"copy, 64-bit WAIT: query 1", 0, r(2));
        right &= want(b"copy, 64-bit WAIT: query 2", 192, r(4));
        right &= want(b"copy, past the three (untouched)", SENTINEL as u64, r(6));
        right &= want(b"copy, 32-bit: query 0", 192, r(8));
        right &= want(b"copy, 32-bit: query 0 available", 1, r(9));
        right &= want(b"copy, 64-bit: query 2", 192, r(12));
        right &= want(b"copy, 64-bit: query 2 available (low)", 1, r(14));
        right &= want(b"copy, 64-bit: query 2 available (high)", 0, r(15));
        right &= want(b"copy, unavailable query 3: value low (untouched)", SENTINEL as u64, r(16));
        right &= want(b"copy, unavailable query 3: value high (untouched)", SENTINEL as u64, r(17));
        right &= want(b"copy, unavailable query 3: availability low", 0, r(18));
        right &= want(b"copy, unavailable query 3: availability high", 0, r(19));
        right &= want(b"copy, PARTIAL query 3: value low", 0, r(20));
        right &= want(b"copy, PARTIAL query 3: availability", 0, r(22));
        right &= want(b"copy, conditional: query 0", 192, r(24));
        right &= want(b"copy, conditional: query 0 available", 1, r(25));
        right &= want(b"copy, conditional: query 1", 0, r(26));
        right &= want(b"copy, conditional: query 1 available", 1, r(27));

        say(b"occlusion queries reset by the card\n");
        let cmd = g.begin();
        vkCmdResetQueryPool(cmd, pool, 0, 2);
        right &= g.run(cmd);
        let mut v = [SENTINEL as u64; 2];
        let got = vkGetQueryPoolResults(g.device, pool, 0, 1, 16, v.as_mut_ptr() as *mut c_void, 16,
                                        F::TYPE_64 | F::WITH_AVAILABILITY | F::PARTIAL);
        right &= want(b"after vkCmdResetQueryPool: VK_NOT_READY", 1, got.as_raw() as u64);
        right &= want(b"  value (zero)", 0, v[0]);
        right &= want(b"  availability", 0, v[1]);
    }
    right
}

unsafe fn statistics(g: &Gpu, t: &Target) -> bool {
    let mut right = true;
    unsafe {
        say(b"pipeline statistics (counted though not advertised)\n");
        let (buf, w) = g.buffer(256, vk::BufferUsageFlags::STORAGE_BUFFER, 53);
        for i in 0..64 {
            w.add(i).write_volatile(0);
        }
        let (count, count_layout, count_set) = compute(g, COUNT, 0, buf, 16, 60);
        let mut pool = vk::QueryPool::null();
        let all = vk::QueryPipelineStatisticFlags::from_raw((1 << 11) - 1);
        check(vkCreateQueryPool(g.device, &vk::QueryPoolCreateInfo {
            query_type: vk::QueryType::PIPELINE_STATISTICS, query_count: 1, pipeline_statistics: all,
            ..Default::default() }, core::ptr::null(), &mut pool), 54, b"vkCreateQueryPool (statistics)");
        vkResetQueryPool(g.device, pool, 0, 1);
        let cmd = g.begin();
        vkCmdBeginQuery(cmd, pool, 0, vk::QueryControlFlags::empty());
        begin_pass(cmd, t);
        vkCmdDraw(cmd, 6, 2, 0, 0);
        vkCmdEndRendering(cmd);
        vkCmdBindPipeline(cmd, vk::PipelineBindPoint::COMPUTE, count);
        vkCmdBindDescriptorSets(cmd, vk::PipelineBindPoint::COMPUTE, count_layout, 0, 1, &count_set, 0, core::ptr::null());
        vkCmdDispatch(cmd, 3, 1, 1);
        vkCmdEndQuery(cmd, pool, 0);
        right &= g.run(cmd);
        let mut r = [0u64; 11];
        let got = vkGetQueryPoolResults(g.device, pool, 0, 1, 88, r.as_mut_ptr() as *mut c_void, 88,
                                        vk::QueryResultFlags::TYPE_64 | vk::QueryResultFlags::WAIT);
        right &= want(b"vkGetQueryPoolResults (statistics, WAIT)", 0, got.as_raw() as u64);
        right &= want(b"input assembly vertices (6 x 2)", 12, r[0]);
        right &= want(b"input assembly primitives (2 x 2)", 4, r[1]);
        right &= within(b"vertex shader invocations", 1, 12, r[2]);
        note(b"geometry shader invocations", r[3]);
        note(b"geometry shader primitives", r[4]);
        note(b"clipping invocations", r[5]);
        note(b"clipping primitives", r[6]);
        right &= within(b"fragment shader invocations (two cells: 128, and helpers)", 128, 256, r[7]);
        note(b"tessellation control patches", r[8]);
        note(b"tessellation evaluation invocations", r[9]);
        right &= want(b"compute shader invocations (3 groups of 4, the driver's count)", 12, r[10]);
        right &= want(b"and the threads themselves counted 12", 12, w.read_volatile() as u64);
    }
    right
}

unsafe fn indirect_draws(g: &Gpu, t: &Target) -> bool {
    let mut right = true;
    unsafe {
        say(b"indirect draws: a cell each, coloured by draw index\n");
        let (args, a) = g.buffer(1024, vk::BufferUsageFlags::INDIRECT_BUFFER | vk::BufferUsageFlags::STORAGE_BUFFER, 70);
        for i in 0..256 {
            a.add(i).write_volatile(0);
        }
        // Byte 0: {6 vertices, 2 instances, first vertex 8 (column 1),
        // first instance 1}: cells (1, 1) and (1, 2), draw index 0.
        for (k, v) in [6u32, 2, 8, 1].iter().enumerate() {
            a.add(k).write_volatile(*v);
        }
        // Byte 64, stride 32: three draws, columns 2, 3, 4, rows 0, 1, 2
        // (the first instance), draw indices 0, 1, 2.
        for d in 0..3u32 {
            for (k, v) in [6u32, 1, 16 + 8 * d, d].iter().enumerate() {
                a.add(16 + 8 * d as usize + k).write_volatile(*v);
            }
        }
        // Byte 192: indexed {6 indices, 1 instance, first index 3, vertex
        // offset 40 (column 5), first instance 3}: cell (5, 3).
        for (k, v) in [6u32, 1, 3, 40, 3].iter().enumerate() {
            a.add(48 + k).write_volatile(*v);
        }
        // Byte 256: zero instances at column 6, row 4: nothing.
        for (k, v) in [6u32, 0, 48, 4].iter().enumerate() {
            a.add(64 + k).write_volatile(*v);
        }
        // Byte 512: written by a compute shader below - {6, 1, 56, 6}:
        // cell (7, 6).
        let (index, ix) = g.buffer(64, vk::BufferUsageFlags::INDEX_BUFFER, 74);
        let indices: [u16; 10] = [9, 9, 9, 0, 1, 2, 3, 4, 5, 0];
        for (k, i) in indices.iter().enumerate() {
            (ix as *mut u16).add(k).write_volatile(*i);
        }
        let (writer, writer_layout, writer_set) = compute(g, ARGS, 36, args, 1024, 80);
        let cmd = g.begin();
        vkCmdBindPipeline(cmd, vk::PipelineBindPoint::COMPUTE, writer);
        vkCmdBindDescriptorSets(cmd, vk::PipelineBindPoint::COMPUTE, writer_layout, 0, 1, &writer_set, 0,
                                core::ptr::null());
        let push: [u32; 9] = [6, 1, 56, 6, 0, 0, 0, 0, 128];
        vkCmdPushConstants(cmd, writer_layout, vk::ShaderStageFlags::COMPUTE, 0, 36, push.as_ptr() as *const c_void);
        vkCmdDispatch(cmd, 1, 1, 1);
        let mb = vk::MemoryBarrier {
            src_access_mask: vk::AccessFlags::SHADER_WRITE, dst_access_mask: vk::AccessFlags::INDIRECT_COMMAND_READ,
            ..Default::default()
        };
        vkCmdPipelineBarrier(cmd, vk::PipelineStageFlags::COMPUTE_SHADER, vk::PipelineStageFlags::DRAW_INDIRECT,
                             vk::DependencyFlags::empty(), 1, &mb, 0, core::ptr::null(), 0, core::ptr::null());
        begin_pass(cmd, t);
        vkCmdDrawIndirect(cmd, args, 0, 1, 0);
        vkCmdDrawIndirect(cmd, args, 64, 3, 32);
        vkCmdBindIndexBuffer(cmd, index, 0, vk::IndexType::UINT16);
        vkCmdDrawIndexedIndirect(cmd, args, 192, 1, 20);
        vkCmdDrawIndirect(cmd, args, 256, 1, 16);
        vkCmdDrawIndirect(cmd, args, 512, 1, 16);
        // A direct draw with a first vertex and a first instance -
        // column 6 (first vertex 48), row 5 - which no other case here
        // has: on the card (2026-12-24) every non-indexed indirect draw,
        // each with a first vertex past 0, drew nothing where it should,
        // while the indexed one (a vertex offset, no first vertex) did.
        vkCmdDraw(cmd, 6, 1, 48, 5);
        vkCmdEndRendering(cmd);
        right &= g.run(cmd);
        // The last indirect draw's methods: the one with the card's
        // arguments, right or wrong.
        let words = fragment_words(g);
        show_fragment(words);
        for (k, v) in [6u64, 1, 56, 6].iter().enumerate() {
            say(b"  argument ");
            number(k as u64);
            right &= want(b"as the compute shader wrote it", *v, a.add(128 + k).read_volatile() as u64);
        }
        right &= want_cell(b"one draw, first instance 1:", t, 1, 1, Some(0));
        right &= want_cell(b"one draw, second instance:", t, 1, 2, Some(0));
        right &= want_cell(b"one draw, no third instance:", t, 1, 3, None);
        right &= want_cell(b"one draw, not below its first instance:", t, 1, 0, None);
        right &= want_cell(b"multi-draw 0:", t, 2, 0, Some(0));
        right &= want_cell(b"multi-draw 1:", t, 3, 1, Some(1));
        right &= want_cell(b"multi-draw 2:", t, 4, 2, Some(2));
        right &= want_cell(b"multi-draw 2, not at row 0:", t, 4, 0, None);
        right &= want_cell(b"indexed, first index 3, vertex offset 40:", t, 5, 3, Some(0));
        right &= want_cell(b"zero instances:", t, 6, 4, None);
        right &= want_cell(b"arguments written by the card:", t, 7, 6, Some(0));
        right &= want_cell(b"a direct draw, first vertex 48, first instance 5:", t, 6, 5, Some(0));
        right &= want_cell(b"nothing drew here:", t, 0, 7, None);
        // Column 0 is where each of the draws above would land if the
        // card's vertex ID did not count the first vertex: reported, not
        // judged, so a wrong answer above says where it went.
        for row in 0..7u32 {
            let (r, g) = cell(t, 0, row);
            say(b"    column 0, row ");
            number(row as u64);
            say(b" (where a draw lands if its first vertex is not counted): red ");
            number(r as u64);
            say(b" green ");
            number(g as u64);
            say(b"\n");
        }

        // Where the last two would land with each other's first instance:
        // the draw before a direct one read its parameters (nvpush's
        // draw_params says why), so (7, 5) lit is that again.
        right &= want_cell(b"the card's, not with the next draw's first instance:", t, 7, 5, None);

        // The pairs: a draw of {6, 1, 56, 6} - cell (7, 6) - each time in
        // a pass and a submission of its own, after different things. The
        // draw above whose arguments the card wrote never drew on Muninn
        // from 2026-12-24 to 2026-12-28, and it differs from the ones
        // that did in four ways at once; these take them one at a time.
        say(b"indirect draws, one thing before each: cell (7, 6) every time\n");
        for (k, v) in [6u32, 1, 56, 6].iter().enumerate() {
            a.add(160 + k).write_volatile(*v);
        }
        // Byte 288: no vertices, one instance.
        for (k, v) in [0u32, 1, 48, 4].iter().enumerate() {
            a.add(72 + k).write_volatile(*v);
        }
        #[derive(Clone, Copy, PartialEq)]
        enum Before { Nothing, Zero, ZeroTwice, NoVertices, Indexed, IndexedZero, Plain }
        #[derive(Clone, Copy, PartialEq)]
        enum How { Direct, Host, Card }
        let cases: [(&[u8], Before, How); 16] = [
            (b"direct, alone:", Before::Nothing, How::Direct),
            (b"direct, after zero instances:", Before::Zero, How::Direct),
            (b"direct, after an indexed one:", Before::Indexed, How::Direct),
            (b"host's arguments, alone:", Before::Nothing, How::Host),
            (b"host's arguments, after a plain one:", Before::Plain, How::Host),
            (b"host's arguments, after zero instances:", Before::Zero, How::Host),
            (b"host's arguments, after an indexed one:", Before::Indexed, How::Host),
            (b"card's arguments, alone:", Before::Nothing, How::Card),
            (b"card's arguments, after a plain one:", Before::Plain, How::Card),
            (b"card's arguments, after zero instances:", Before::Zero, How::Card),
            (b"card's arguments, after an indexed one:", Before::Indexed, How::Card),
            // The order of the pass above, whole.
            (b"direct, after an indexed one and zero instances:", Before::IndexedZero, How::Direct),
            (b"host's arguments, after an indexed one and zero instances:", Before::IndexedZero, How::Host),
            (b"card's arguments, after an indexed one and zero instances:", Before::IndexedZero, How::Card),
            // If a draw of nothing takes the next one with it, two of
            // them take each other; and whether no vertices does it too.
            (b"host's arguments, after zero instances twice:", Before::ZeroTwice, How::Host),
            (b"host's arguments, after no vertices:", Before::NoVertices, How::Host),
        ];
        for (n, &(what, before, how)) in cases.iter().enumerate() {
            let at = 168 + 4 * n as u32;
            let cmd = g.begin();
            if how == How::Card {
                // The shader writes eight words: the last four are the
                // next case's, written again by its own dispatch.
                vkCmdBindPipeline(cmd, vk::PipelineBindPoint::COMPUTE, writer);
                vkCmdBindDescriptorSets(cmd, vk::PipelineBindPoint::COMPUTE, writer_layout, 0, 1, &writer_set, 0,
                                        core::ptr::null());
                let push: [u32; 9] = [6, 1, 56, 6, 0, 0, 0, 0, at];
                vkCmdPushConstants(cmd, writer_layout, vk::ShaderStageFlags::COMPUTE, 0, 36,
                                   push.as_ptr() as *const c_void);
                vkCmdDispatch(cmd, 1, 1, 1);
                vkCmdPipelineBarrier(cmd, vk::PipelineStageFlags::COMPUTE_SHADER, vk::PipelineStageFlags::DRAW_INDIRECT,
                                     vk::DependencyFlags::empty(), 1, &mb, 0, core::ptr::null(), 0, core::ptr::null());
            }
            begin_pass(cmd, t);
            if matches!(before, Before::Indexed | Before::IndexedZero) {
                vkCmdBindIndexBuffer(cmd, index, 0, vk::IndexType::UINT16);
                vkCmdDrawIndexedIndirect(cmd, args, 192, 1, 20);
            }
            match before {
                Before::Nothing | Before::Indexed => {}
                Before::Zero | Before::IndexedZero => vkCmdDrawIndirect(cmd, args, 256, 1, 16),
                Before::ZeroTwice => {
                    vkCmdDrawIndirect(cmd, args, 256, 1, 16);
                    vkCmdDrawIndirect(cmd, args, 256, 1, 16);
                }
                Before::NoVertices => vkCmdDrawIndirect(cmd, args, 288, 1, 16),
                Before::Plain => vkCmdDrawIndirect(cmd, args, 0, 1, 16),
            }
            match how {
                How::Direct => vkCmdDraw(cmd, 6, 1, 56, 6),
                How::Host => vkCmdDrawIndirect(cmd, args, 640, 1, 16),
                How::Card => vkCmdDrawIndirect(cmd, args, at as u64 * 4, 1, 16),
            }
            vkCmdEndRendering(cmd);
            right &= g.run(cmd);
            let drew = want_cell(what, t, 7, 6, Some(0));
            right &= drew;
            right &= match before {
                Before::Plain => want_cell(b"  and the plain one before it:", t, 1, 1, Some(0)),
                Before::Indexed | Before::IndexedZero => want_cell(b"  and the indexed one before it:", t, 5, 3, Some(0)),
                _ => true,
            };
            if !drew && how != How::Direct {
                show_fragment(words);
            }
        }

        // Each draw reads its own first instance, though the next one
        // follows with nothing between them: rows 1, 2, 3 for columns 1,
        // 2, 3. Where one reads the next one's, its cell is a row or more
        // lower - so where the lit cells are says it, and they are all
        // listed.
        say(b"direct draws, one behind another\n");
        let cmd = g.begin();
        begin_pass(cmd, t);
        for k in 1..4u32 {
            vkCmdDraw(cmd, 6, 1, 8 * k, k);
        }
        vkCmdEndRendering(cmd);
        right &= g.run(cmd);
        for k in 1..4u32 {
            right &= want_cell(b"its own first vertex and instance:", t, k, k, Some(0));
        }
        say(b"  lit cells (column, row):");
        for row in 0..8u32 {
            for column in 0..8u32 {
                if cell(t, column, row) != (0, 0) {
                    say(b" (");
                    number(column as u64);
                    say(b", ");
                    number(row as u64);
                    say(b")");
                }
            }
        }
        say(b"\n");
    }
    right
}

/// Muninn's driver's own: the last indirect draw's methods as they stand
/// in the memory the card fetched them from. None on another driver.
type FragmentWords = unsafe extern "system" fn(*mut u32, u32) -> u32;

unsafe fn fragment_words(g: &Gpu) -> Option<FragmentWords> {
    unsafe {
        vkGetDeviceProcAddr(g.device, c"vkGetIndirectFragmentMUNINN".as_ptr())
            .map(|f| core::mem::transmute::<unsafe extern "system" fn(), FragmentWords>(f))
    }
}

unsafe fn show_fragment(words: Option<FragmentWords>) {
    let Some(f) = words else { return };
    let mut w = [0u32; 32];
    let n = unsafe { f(w.as_mut_ptr(), w.len() as u32) };
    say(b"    what the card fetched for it:");
    for x in w.iter().take(n as usize) {
        say(b" ");
        hex(*x as u64);
    }
    say(b"\n");
}

unsafe fn indirect_dispatches(g: &Gpu) -> bool {
    let mut right = true;
    unsafe {
        say(b"indirect dispatches\n");
        let (buf, w) = g.buffer(256, vk::BufferUsageFlags::STORAGE_BUFFER, 90);
        let (args, a) = g.buffer(256, vk::BufferUsageFlags::INDIRECT_BUFFER | vk::BufferUsageFlags::STORAGE_BUFFER, 94);
        for i in 0..64 {
            w.add(i).write_volatile(0);
            a.add(i).write_volatile(0);
        }
        for (k, v) in [3u32, 2, 1].iter().enumerate() {
            a.add(k).write_volatile(*v);
        }
        let (count, count_layout, count_set) = compute(g, COUNT, 0, buf, 16, 100);
        let (writer, writer_layout, writer_set) = compute(g, ARGS, 36, args, 256, 110);
        let cmd = g.begin();
        vkCmdBindPipeline(cmd, vk::PipelineBindPoint::COMPUTE, count);
        vkCmdBindDescriptorSets(cmd, vk::PipelineBindPoint::COMPUTE, count_layout, 0, 1, &count_set, 0, core::ptr::null());
        vkCmdDispatchIndirect(cmd, args, 0);
        right &= g.run(cmd);
        right &= want(b"host's groups (3, 2, 1): threads counted (6 x 4)", 24, w.read_volatile() as u64);
        right &= want(b"  gl_NumWorkGroups.x", 3, w.add(1).read_volatile() as u64);
        right &= want(b"  gl_NumWorkGroups.y", 2, w.add(2).read_volatile() as u64);
        right &= want(b"  gl_NumWorkGroups.z", 1, w.add(3).read_volatile() as u64);
        for i in 0..4 {
            w.add(i).write_volatile(0);
        }
        // The card writes {2, 2, 2} at word 16 (byte 64), then dispatches
        // from there behind a barrier.
        let cmd = g.begin();
        vkCmdBindPipeline(cmd, vk::PipelineBindPoint::COMPUTE, writer);
        vkCmdBindDescriptorSets(cmd, vk::PipelineBindPoint::COMPUTE, writer_layout, 0, 1, &writer_set, 0,
                                core::ptr::null());
        let push: [u32; 9] = [2, 3, 4, 0, 0, 0, 0, 0, 16];
        vkCmdPushConstants(cmd, writer_layout, vk::ShaderStageFlags::COMPUTE, 0, 36, push.as_ptr() as *const c_void);
        vkCmdDispatch(cmd, 1, 1, 1);
        let mb = vk::MemoryBarrier {
            src_access_mask: vk::AccessFlags::SHADER_WRITE, dst_access_mask: vk::AccessFlags::INDIRECT_COMMAND_READ,
            ..Default::default()
        };
        vkCmdPipelineBarrier(cmd, vk::PipelineStageFlags::COMPUTE_SHADER, vk::PipelineStageFlags::DRAW_INDIRECT,
                             vk::DependencyFlags::empty(), 1, &mb, 0, core::ptr::null(), 0, core::ptr::null());
        vkCmdBindPipeline(cmd, vk::PipelineBindPoint::COMPUTE, count);
        vkCmdBindDescriptorSets(cmd, vk::PipelineBindPoint::COMPUTE, count_layout, 0, 1, &count_set, 0, core::ptr::null());
        vkCmdDispatchIndirect(cmd, args, 64);
        right &= g.run(cmd);
        right &= want(b"card's groups (2, 3, 4): threads counted (24 x 4)", 96, w.read_volatile() as u64);
        right &= want(b"  gl_NumWorkGroups.x", 2, w.add(1).read_volatile() as u64);
        right &= want(b"  gl_NumWorkGroups.y", 3, w.add(2).read_volatile() as u64);
        right &= want(b"  gl_NumWorkGroups.z", 4, w.add(3).read_volatile() as u64);
    }
    right
}

/// A wait on the card for a set the host makes later, on a device of its
/// own: if the wait never ends, only this channel is stuck.
unsafe fn host_set_releases_card_wait(physical: vk::PhysicalDevice) -> bool {
    let mut right = true;
    unsafe {
        say(b"events: the card waits for the host\n");
        let g = Gpu::new(physical, 120);
        let (buf, w) = g.buffer(256, vk::BufferUsageFlags::TRANSFER_DST, 122);
        for i in 0..64 {
            w.add(i).write_volatile(SENTINEL);
        }
        let e = g.event();
        let cmd = g.begin();
        vkCmdWaitEvents(cmd, 1, &e, vk::PipelineStageFlags::HOST, vk::PipelineStageFlags::TRANSFER,
                        0, core::ptr::null(), 0, core::ptr::null(), 0, core::ptr::null());
        vkCmdFillBuffer(cmd, buf, 0, 16, 0x0bad_cafe);
        let fence = g.submit(cmd);
        Sleep(100);
        right &= want(b"100 ms later, unset: the fill behind the wait has not run", SENTINEL as u64,
                      w.read_volatile() as u64);
        right &= want(b"  and the submission's fence is not signalled (VK_NOT_READY 1)", 1,
                      vkGetFenceStatus(g.device, fence).as_raw() as u64);
        check(vkSetEvent(g.device, e), 123, b"vkSetEvent");
        let done = vkWaitForFences(g.device, 1, &fence, vk::TRUE, 2_000_000_000) == vk::Result::SUCCESS;
        right &= want(b"after vkSetEvent: the submission finished", 1, done as u64);
        right &= want(b"  and the fill landed", 0x0bad_cafe, w.read_volatile() as u64);
        vkDestroyDevice(g.device, core::ptr::null());
    }
    right
}

#[unsafe(no_mangle)]
pub extern "win64" fn start() -> ! {
    say(b"vksync: events, query pools and indirect commands through Muninn's driver - read back\n");
    let null = core::ptr::null();
    unsafe {
        let app = vk::ApplicationInfo {
            p_application_name: c"vksync".as_ptr(),
            api_version: vk::make_api_version(0, 1, 3, 0),
            ..Default::default()
        };
        let mut instance = vk::Instance::null();
        check(vkCreateInstance(&vk::InstanceCreateInfo { p_application_info: &app, ..Default::default() },
                               null, &mut instance), 10, b"vkCreateInstance");
        let mut all = [vk::PhysicalDevice::null(); 8];
        let mut n = all.len() as u32;
        check(vkEnumeratePhysicalDevices(instance, &mut n, all.as_mut_ptr()), 11, b"vkEnumeratePhysicalDevices");
        // NVIDIA's card where there are two (Windows on this laptop).
        let mut physical = all[0];
        let mut props = vk::PhysicalDeviceProperties::default();
        for &p in all.iter().take(n as usize) {
            vkGetPhysicalDeviceProperties(p, &mut props);
            if props.vendor_id == 0x10de {
                physical = p;
                break;
            }
        }
        vkGetPhysicalDeviceProperties(physical, &mut props);
        let mut families = [vk::QueueFamilyProperties::default(); 1];
        let mut nf = 1u32;
        vkGetPhysicalDeviceQueueFamilyProperties(physical, &mut nf, families.as_mut_ptr());
        let mut right = true;
        right &= want(b"timestampValidBits", 64, families[0].timestamp_valid_bits as u64);
        right &= want(b"timestampPeriod (ns, as f32 bits)", 1.0f32.to_bits() as u64, props.limits.timestamp_period.to_bits() as u64);
        right &= want(b"maxDrawIndirectCount", u32::MAX as u64, props.limits.max_draw_indirect_count as u64);

        let g = Gpu::new(physical, 12);
        let t = target(&g);
        right &= events(&g, &t);
        right &= timestamps(&g, &t);
        right &= occlusion(&g, &t);
        right &= statistics(&g, &t);
        right &= indirect_draws(&g, &t);
        right &= indirect_dispatches(&g);
        vkDestroyDevice(g.device, null);
        right &= host_set_releases_card_wait(physical);
        if right {
            say(b"  every event, query and indirect value as worked out by hand\n");
            ExitProcess(0)
        }
        say(b"  WRONG: a value came back other than worked out - see the lines above\n");
        ExitProcess(5)
    }
}
