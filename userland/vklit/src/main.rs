//! DXVK's shaders with control flow, on Muninn.
//!
//! The SPIR-V is what DXVK 3.2.1 made of tools/dxvkdump/lit.hlsl - a
//! lit, textured, alpha-tested mesh with a fog loop - bound the way
//! DXVK binds a draw (VKHEAP's layout: a sampler heap picked by push
//! constant, constant buffers in set 1, the image alone in set 2). The
//! pixel shader has everything branch-shaped Muninn's compiler does:
//! an inlined call, an alpha test made a predicated KILL, a loop with
//! phis and a reconvergence barrier, exp2/log2 for the gamma pow.
//!
//! The texture's bottom-left quadrant has alpha 0, so the alpha test
//! cuts it away: two turning squares each missing a corner. The light
//! is full on, and three fog steps pull the colours toward grey-blue.
//!
//! Before drawing, a square fills an image off screen and two pixels
//! are read back: a red texel must come out lit, fogged three times and
//! gamma-raised - about (255, 107, 112) - and a pixel of the cut
//! quadrant must still hold the clear colour (128, 128, 128).
//!
//! Exit codes: 0 ran; 3 no card or no desktop; 4 the upload was wrong;
//! 5 the shader computed the wrong thing; 10 and up name the call that
//! failed.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::vec::Vec;
use ash::vk;
use core::ffi::c_void;

type Handle = *mut c_void;

// ---- the system ---------------------------------------------------------

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetStdHandle(which: u32) -> Handle;
    fn WriteConsoleA(handle: Handle, buffer: *const u8, to_write: u32,
                     written: *mut u32, reserved: *mut c_void) -> i32;
    fn GetTickCount() -> u32;
    fn ExitProcess(code: u32) -> !;
    fn GetProcessHeap() -> Handle;
    fn HeapAlloc(heap: Handle, flags: u32, bytes: usize) -> *mut c_void;
    fn HeapFree(heap: Handle, flags: u32, at: *mut c_void) -> i32;
}

#[repr(C)]
struct WndClassA {
    style: u32, proc_: usize, extra_class: i32, extra_window: i32,
    instance: Handle, icon: Handle, cursor: Handle, background: Handle,
    menu_name: *const u8, class_name: *const u8,
}

#[repr(C)]
struct Msg {
    window: Handle, message: u32, wparam: usize, lparam: isize,
    time: u32, x: i32, y: i32, private: u32,
}

#[link(name = "user32", kind = "raw-dylib")]
unsafe extern "system" {
    fn RegisterClassA(class: *const WndClassA) -> u16;
    fn CreateWindowExA(extended: u32, class_name: *const u8, window_name: *const u8,
                       style: u32, x: i32, y: i32, width: i32, height: i32,
                       parent: Handle, menu: Handle, instance: Handle,
                       param: *mut c_void) -> Handle;
    fn ShowWindow(window: Handle, how: i32) -> i32;
    fn PeekMessageA(msg: *mut Msg, window: Handle, first: u32, last: u32, remove: u32) -> i32;
    fn TranslateMessage(msg: *const Msg) -> i32;
    fn DispatchMessageA(msg: *const Msg) -> isize;
    fn DefWindowProcA(window: Handle, message: u32, wparam: usize, lparam: isize) -> isize;
    fn PostQuitMessage(code: i32);
}

// ---- Vulkan, from VULKAN-1.DLL -------------------------------------------

type Cb = *const c_void;

#[link(name = "vulkan-1", kind = "raw-dylib")]
unsafe extern "system" {
    fn vkCreateInstance(info: *const vk::InstanceCreateInfo<'_>, cb: Cb, out: *mut vk::Instance) -> vk::Result;
    fn vkEnumeratePhysicalDevices(i: vk::Instance, n: *mut u32, out: *mut vk::PhysicalDevice) -> vk::Result;
    fn vkGetPhysicalDeviceProperties(p: vk::PhysicalDevice, out: *mut vk::PhysicalDeviceProperties);
    fn vkCreateWin32SurfaceKHR(i: vk::Instance, info: *const vk::Win32SurfaceCreateInfoKHR<'_>, cb: Cb,
                               out: *mut vk::SurfaceKHR) -> vk::Result;
    fn vkGetPhysicalDeviceSurfaceCapabilitiesKHR(p: vk::PhysicalDevice, s: vk::SurfaceKHR,
                                                 out: *mut vk::SurfaceCapabilitiesKHR) -> vk::Result;
    fn vkCreateDevice(p: vk::PhysicalDevice, info: *const vk::DeviceCreateInfo<'_>, cb: Cb,
                      out: *mut vk::Device) -> vk::Result;
    fn vkGetDeviceQueue(d: vk::Device, family: u32, index: u32, out: *mut vk::Queue);
    fn vkCreateSwapchainKHR(d: vk::Device, info: *const vk::SwapchainCreateInfoKHR<'_>, cb: Cb,
                            out: *mut vk::SwapchainKHR) -> vk::Result;
    fn vkGetSwapchainImagesKHR(d: vk::Device, s: vk::SwapchainKHR, n: *mut u32, out: *mut vk::Image) -> vk::Result;
    fn vkCreateImageView(d: vk::Device, info: *const vk::ImageViewCreateInfo<'_>, cb: Cb,
                         out: *mut vk::ImageView) -> vk::Result;
    fn vkCreateShaderModule(d: vk::Device, info: *const vk::ShaderModuleCreateInfo<'_>, cb: Cb,
                            out: *mut vk::ShaderModule) -> vk::Result;
    fn vkCreatePipelineLayout(d: vk::Device, info: *const vk::PipelineLayoutCreateInfo<'_>, cb: Cb,
                              out: *mut vk::PipelineLayout) -> vk::Result;
    fn vkCreateGraphicsPipelines(d: vk::Device, cache: vk::PipelineCache, n: u32,
                                 infos: *const vk::GraphicsPipelineCreateInfo<'_>, cb: Cb,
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
    fn vkCmdSetViewport(c: vk::CommandBuffer, first: u32, n: u32, v: *const vk::Viewport);
    fn vkCmdSetScissor(c: vk::CommandBuffer, first: u32, n: u32, r: *const vk::Rect2D);
    fn vkCmdBindVertexBuffers(c: vk::CommandBuffer, first: u32, n: u32, b: *const vk::Buffer, o: *const u64);
    fn vkCmdDraw(c: vk::CommandBuffer, vertices: u32, instances: u32, first: u32, first_instance: u32);
    fn vkCreateFence(d: vk::Device, info: *const vk::FenceCreateInfo<'_>, cb: Cb, out: *mut vk::Fence) -> vk::Result;
    fn vkWaitForFences(d: vk::Device, n: u32, f: *const vk::Fence, all: vk::Bool32, timeout: u64) -> vk::Result;
    fn vkResetFences(d: vk::Device, n: u32, f: *const vk::Fence) -> vk::Result;
    fn vkCreateSemaphore(d: vk::Device, info: *const vk::SemaphoreCreateInfo<'_>, cb: Cb,
                         out: *mut vk::Semaphore) -> vk::Result;
    fn vkAcquireNextImageKHR(d: vk::Device, s: vk::SwapchainKHR, timeout: u64, sem: vk::Semaphore,
                             fence: vk::Fence, out: *mut u32) -> vk::Result;
    fn vkQueueSubmit(q: vk::Queue, n: u32, s: *const vk::SubmitInfo<'_>, fence: vk::Fence) -> vk::Result;
    fn vkQueuePresentKHR(q: vk::Queue, info: *const vk::PresentInfoKHR<'_>) -> vk::Result;
    fn vkDeviceWaitIdle(d: vk::Device) -> vk::Result;
    fn vkCreateImage(d: vk::Device, info: *const vk::ImageCreateInfo<'_>, cb: Cb, out: *mut vk::Image) -> vk::Result;
    fn vkGetImageMemoryRequirements(d: vk::Device, i: vk::Image, out: *mut vk::MemoryRequirements);
    fn vkBindImageMemory(d: vk::Device, i: vk::Image, m: vk::DeviceMemory, offset: u64) -> vk::Result;
    fn vkGetImageSubresourceLayout(d: vk::Device, i: vk::Image, s: *const vk::ImageSubresource,
                                   out: *mut vk::SubresourceLayout);
    fn vkCreateSampler(d: vk::Device, info: *const vk::SamplerCreateInfo<'_>, cb: Cb, out: *mut vk::Sampler) -> vk::Result;
    fn vkCreateDescriptorSetLayout(d: vk::Device, info: *const vk::DescriptorSetLayoutCreateInfo<'_>, cb: Cb,
                                   out: *mut vk::DescriptorSetLayout) -> vk::Result;
    fn vkCreateDescriptorPool(d: vk::Device, info: *const vk::DescriptorPoolCreateInfo<'_>, cb: Cb,
                              out: *mut vk::DescriptorPool) -> vk::Result;
    fn vkAllocateDescriptorSets(d: vk::Device, info: *const vk::DescriptorSetAllocateInfo<'_>,
                                out: *mut vk::DescriptorSet) -> vk::Result;
    fn vkUpdateDescriptorSets(d: vk::Device, nw: u32, w: *const vk::WriteDescriptorSet<'_>,
                              nc: u32, c: *const vk::CopyDescriptorSet<'_>);
    fn vkCmdPushConstants(c: vk::CommandBuffer, layout: vk::PipelineLayout, stages: vk::ShaderStageFlags,
                          offset: u32, size: u32, values: *const c_void);
    fn vkCmdBindDescriptorSets(c: vk::CommandBuffer, point: vk::PipelineBindPoint, layout: vk::PipelineLayout,
                               first: u32, n: u32, sets: *const vk::DescriptorSet, nd: u32, d: *const u32);
    fn vkCmdCopyBufferToImage(c: vk::CommandBuffer, b: vk::Buffer, i: vk::Image, layout: vk::ImageLayout,
                              n: u32, r: *const vk::BufferImageCopy);
    fn vkCmdPipelineBarrier(c: vk::CommandBuffer, src: vk::PipelineStageFlags, dst: vk::PipelineStageFlags,
                            dep: vk::DependencyFlags, nm: u32, m: *const vk::MemoryBarrier<'_>,
                            nb: u32, b: *const vk::BufferMemoryBarrier<'_>,
                            ni: u32, i: *const vk::ImageMemoryBarrier<'_>);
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

fn sin(x: f32) -> f32 {
    const PI: f32 = core::f32::consts::PI;
    let turns = (x / (2.0 * PI)) as i64 as f32;
    let mut x = x - turns * 2.0 * PI;
    if x > PI {
        x -= 2.0 * PI;
    } else if x < -PI {
        x += 2.0 * PI;
    }
    let x2 = x * x;
    x * (1.0 - x2 / 6.0 * (1.0 - x2 / 20.0 * (1.0 - x2 / 42.0 * (1.0 - x2 / 72.0))))
}

fn cos(x: f32) -> f32 {
    sin(x + core::f32::consts::FRAC_PI_2)
}

const WM_DESTROY: u32 = 0x0002;
const WM_CHAR: u32 = 0x0102;
const WM_QUIT: u32 = 0x0012;

extern "win64" fn window_proc(window: Handle, message: u32, wparam: usize, lparam: isize) -> isize {
    unsafe {
        match message {
            WM_CHAR if wparam == b'q' as usize => { PostQuitMessage(0); 0 }
            WM_DESTROY => { PostQuitMessage(0); 0 }
            _ => DefWindowProcA(window, message, wparam, lparam),
        }
    }
}

fn pump() -> bool {
    loop {
        let mut msg = Msg { window: core::ptr::null_mut(), message: 0, wparam: 0, lparam: 0,
                            time: 0, x: 0, y: 0, private: 0 };
        if unsafe { PeekMessageA(&mut msg, core::ptr::null_mut(), 0, 0, 1) } == 0 {
            return true;
        }
        if msg.message == WM_QUIT {
            return false;
        }
        // A key becomes the character `q` only when it is translated, as on Windows.
        unsafe { TranslateMessage(&msg) };
        unsafe { DispatchMessageA(&msg) };
    }
}

/// SPIR-V is words; a file included as bytes is not aligned for them.
fn words(bytes: &[u8]) -> Vec<u32> {
    bytes.chunks(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
}

// DXVK 3.2.1's SPIR-V for tools/dxvkdump/lit.hlsl.
static VERT: &[u8] = include_bytes!("../../../tools/dxvkdump/capture-2026-12-22/lit.vs.spv");
static FRAG: &[u8] = include_bytes!("../../../tools/dxvkdump/capture-2026-12-22/lit.fs.spv");

const SIDE: u32 = 16;

/// Texel (x, y) of the test texture, as R, G, B, A bytes.
fn texel(x: u32, y: u32) -> [u8; 4] {
    let half = SIDE / 2;
    let (r, g, b) = match (x < half, y < half) {
        (true, true) => (255, 0, 0),
        (false, true) => (0, 255, 0),
        (true, false) => (0, 0, 255),
        (false, false) => (255, 255, 0),
    };
    let dim = ((x / 2) + (y / 2)) % 2 == 1;
    let k = |c: u8| if dim { c / 2 } else { c };
    // The bottom-left quadrant transparent: the alpha test cuts it.
    let a = if x < half && y >= half { 0 } else { 255 };
    [k(r), k(g), k(b), a]
}

unsafe fn buffer_with_memory(device: vk::Device, bytes: u64, usage: vk::BufferUsageFlags)
    -> (vk::Buffer, vk::DeviceMemory, *mut u8)
{
    let null = core::ptr::null();
    unsafe {
        let mut b = vk::Buffer::null();
        check(vkCreateBuffer(device, &vk::BufferCreateInfo { size: bytes, usage, ..Default::default() },
                             null, &mut b), 21, b"vkCreateBuffer");
        let mut req = vk::MemoryRequirements::default();
        vkGetBufferMemoryRequirements(device, b, &mut req);
        let mut memory = vk::DeviceMemory::null();
        check(vkAllocateMemory(device, &vk::MemoryAllocateInfo {
            allocation_size: req.size, memory_type_index: 0, ..Default::default() }, null, &mut memory),
              22, b"vkAllocateMemory");
        check(vkBindBufferMemory(device, b, memory, 0), 23, b"vkBindBufferMemory");
        let mut mapped: *mut c_void = core::ptr::null_mut();
        check(vkMapMemory(device, memory, 0, bytes, vk::MemoryMapFlags::empty(), &mut mapped), 24,
              b"vkMapMemory");
        (b, memory, mapped as *mut u8)
    }
}

fn image_barrier(image: vk::Image, from: vk::ImageLayout, to: vk::ImageLayout) -> vk::ImageMemoryBarrier<'static> {
    vk::ImageMemoryBarrier {
        old_layout: from, new_layout: to, image,
        src_queue_family_index: vk::QUEUE_FAMILY_IGNORED, dst_queue_family_index: vk::QUEUE_FAMILY_IGNORED,
        subresource_range: vk::ImageSubresourceRange {
            aspect_mask: vk::ImageAspectFlags::COLOR, base_mip_level: 0, level_count: 1,
            base_array_layer: 0, layer_count: 1,
        },
        ..Default::default()
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn start() -> ! {
    say(b"vklit: DXVK's lit shaders - a call, a discard, a loop - through Muninn's driver\n");
    let null = core::ptr::null();
    unsafe {
        let class = WndClassA {
            style: 0, proc_: window_proc as *const () as usize, extra_class: 0, extra_window: 0,
            instance: core::ptr::null_mut(), icon: core::ptr::null_mut(),
            cursor: core::ptr::null_mut(), background: core::ptr::null_mut(),
            menu_name: core::ptr::null(), class_name: b"MuninnVkLit\0".as_ptr(),
        };
        RegisterClassA(&class);
        let window = CreateWindowExA(0, b"MuninnVkLit\0".as_ptr(), b"DXVK, lit\0".as_ptr(), 0,
                                     220, 180, 640, 480, core::ptr::null_mut(),
                                     core::ptr::null_mut(), core::ptr::null_mut(),
                                     core::ptr::null_mut());
        ShowWindow(window, 5);
        pump();

        // Instance, card, surface.
        let app = vk::ApplicationInfo {
            p_application_name: c"vklit".as_ptr(),
            api_version: vk::make_api_version(0, 1, 3, 0),
            ..Default::default()
        };
        let extensions = [c"VK_KHR_surface".as_ptr(), c"VK_KHR_win32_surface".as_ptr()];
        let info = vk::InstanceCreateInfo {
            p_application_info: &app,
            enabled_extension_count: 2,
            pp_enabled_extension_names: extensions.as_ptr(),
            ..Default::default()
        };
        let mut instance = vk::Instance::null();
        check(vkCreateInstance(&info, null, &mut instance), 10, b"vkCreateInstance");
        let mut n = 1u32;
        let mut physical = vk::PhysicalDevice::null();
        check(vkEnumeratePhysicalDevices(instance, &mut n, &mut physical), 11,
              b"vkEnumeratePhysicalDevices");
        let mut props = vk::PhysicalDeviceProperties::default();
        vkGetPhysicalDeviceProperties(physical, &mut props);
        let sinfo = vk::Win32SurfaceCreateInfoKHR { hwnd: window as isize, ..Default::default() };
        let mut surface = vk::SurfaceKHR::null();
        check(vkCreateWin32SurfaceKHR(instance, &sinfo, null, &mut surface), 12,
              b"vkCreateWin32SurfaceKHR");
        let mut caps = vk::SurfaceCapabilitiesKHR::default();
        check(vkGetPhysicalDeviceSurfaceCapabilitiesKHR(physical, surface, &mut caps), 13,
              b"vkGetPhysicalDeviceSurfaceCapabilitiesKHR");
        let extent = caps.current_extent;

        // Device and queue.
        let priority = [1.0f32];
        let qinfo = vk::DeviceQueueCreateInfo {
            queue_family_index: 0, queue_count: 1, p_queue_priorities: priority.as_ptr(),
            ..Default::default()
        };
        let mut v13 = vk::PhysicalDeviceVulkan13Features { dynamic_rendering: vk::TRUE, ..Default::default() };
        let dext = [c"VK_KHR_swapchain".as_ptr()];
        let dinfo = vk::DeviceCreateInfo {
            p_next: &mut v13 as *mut _ as *const c_void,
            queue_create_info_count: 1, p_queue_create_infos: &qinfo,
            enabled_extension_count: 1, pp_enabled_extension_names: dext.as_ptr(),
            ..Default::default()
        };
        let mut device = vk::Device::null();
        let r = vkCreateDevice(physical, &dinfo, null, &mut device);
        if r == vk::Result::ERROR_INITIALIZATION_FAILED {
            say(b"  no device - no card here, or no desktop on it.\n");
            ExitProcess(3);
        }
        check(r, 14, b"vkCreateDevice");
        let mut queue = vk::Queue::null();
        vkGetDeviceQueue(device, 0, 0, &mut queue);

        // The swapchain, and a view of each image.
        let scinfo = vk::SwapchainCreateInfoKHR {
            surface, min_image_count: 2, image_format: vk::Format::B8G8R8A8_UNORM,
            image_color_space: vk::ColorSpaceKHR::SRGB_NONLINEAR, image_extent: extent,
            image_array_layers: 1, image_usage: vk::ImageUsageFlags::COLOR_ATTACHMENT,
            image_sharing_mode: vk::SharingMode::EXCLUSIVE,
            pre_transform: vk::SurfaceTransformFlagsKHR::IDENTITY,
            composite_alpha: vk::CompositeAlphaFlagsKHR::OPAQUE,
            present_mode: vk::PresentModeKHR::FIFO, clipped: vk::TRUE,
            ..Default::default()
        };
        let mut swapchain = vk::SwapchainKHR::null();
        let r = vkCreateSwapchainKHR(device, &scinfo, null, &mut swapchain);
        if r == vk::Result::ERROR_SURFACE_LOST_KHR {
            say(b"  no swapchain - the window is not on a desktop here.\n");
            ExitProcess(3);
        }
        check(r, 15, b"vkCreateSwapchainKHR");
        let mut count = 0u32;
        check(vkGetSwapchainImagesKHR(device, swapchain, &mut count, core::ptr::null_mut()), 16,
              b"vkGetSwapchainImagesKHR");
        let mut images = alloc::vec![vk::Image::null(); count as usize];
        check(vkGetSwapchainImagesKHR(device, swapchain, &mut count, images.as_mut_ptr()), 16,
              b"vkGetSwapchainImagesKHR");
        let range = vk::ImageSubresourceRange {
            aspect_mask: vk::ImageAspectFlags::COLOR, base_mip_level: 0, level_count: 1,
            base_array_layer: 0, layer_count: 1,
        };
        let mut views = Vec::new();
        for image in &images {
            let vinfo = vk::ImageViewCreateInfo {
                image: *image, view_type: vk::ImageViewType::TYPE_2D,
                format: vk::Format::B8G8R8A8_UNORM, subresource_range: range,
                ..Default::default()
            };
            let mut view = vk::ImageView::null();
            check(vkCreateImageView(device, &vinfo, null, &mut view), 17, b"vkCreateImageView");
            views.push(view);
        }

        // A command buffer for the upload and then for every frame.
        let mut pool = vk::CommandPool::null();
        check(vkCreateCommandPool(device, &vk::CommandPoolCreateInfo::default(), null, &mut pool),
              25, b"vkCreateCommandPool");
        let mut cmd = vk::CommandBuffer::null();
        check(vkAllocateCommandBuffers(device, &vk::CommandBufferAllocateInfo {
            command_pool: pool, level: vk::CommandBufferLevel::PRIMARY, command_buffer_count: 1,
            ..Default::default() }, &mut cmd), 26, b"vkAllocateCommandBuffers");

        // ---- the texture: an image, filled by a copy from a buffer ----
        let bytes = (SIDE * SIDE * 4) as u64;
        let (staging, _smem, spixels) = buffer_with_memory(device, bytes, vk::BufferUsageFlags::TRANSFER_SRC);
        for y in 0..SIDE {
            for x in 0..SIDE {
                let t = texel(x, y);
                for c in 0..4 {
                    *spixels.add(((y * SIDE + x) * 4 + c) as usize) = t[c as usize];
                }
            }
        }
        let mut texture = vk::Image::null();
        check(vkCreateImage(device, &vk::ImageCreateInfo {
            image_type: vk::ImageType::TYPE_2D, format: vk::Format::R8G8B8A8_UNORM,
            extent: vk::Extent3D { width: SIDE, height: SIDE, depth: 1 },
            mip_levels: 1, array_layers: 1, samples: vk::SampleCountFlags::TYPE_1,
            tiling: vk::ImageTiling::LINEAR,
            usage: vk::ImageUsageFlags::TRANSFER_DST | vk::ImageUsageFlags::SAMPLED,
            sharing_mode: vk::SharingMode::EXCLUSIVE, initial_layout: vk::ImageLayout::UNDEFINED,
            ..Default::default() }, null, &mut texture), 40, b"vkCreateImage");
        let mut req = vk::MemoryRequirements::default();
        vkGetImageMemoryRequirements(device, texture, &mut req);
        let mut tmem = vk::DeviceMemory::null();
        check(vkAllocateMemory(device, &vk::MemoryAllocateInfo {
            allocation_size: req.size, memory_type_index: 0, ..Default::default() }, null, &mut tmem),
              41, b"vkAllocateMemory (texture)");
        check(vkBindImageMemory(device, texture, tmem, 0), 42, b"vkBindImageMemory");

        check(vkBeginCommandBuffer(cmd, &vk::CommandBufferBeginInfo::default()), 43, b"vkBeginCommandBuffer");
        let to_copy = image_barrier(texture, vk::ImageLayout::UNDEFINED, vk::ImageLayout::TRANSFER_DST_OPTIMAL);
        vkCmdPipelineBarrier(cmd, vk::PipelineStageFlags::TOP_OF_PIPE, vk::PipelineStageFlags::TRANSFER,
                             vk::DependencyFlags::empty(), 0, core::ptr::null(), 0, core::ptr::null(), 1, &to_copy);
        let region = vk::BufferImageCopy {
            buffer_offset: 0, buffer_row_length: 0, buffer_image_height: 0,
            image_subresource: vk::ImageSubresourceLayers {
                aspect_mask: vk::ImageAspectFlags::COLOR, mip_level: 0, base_array_layer: 0, layer_count: 1,
            },
            image_offset: vk::Offset3D { x: 0, y: 0, z: 0 },
            image_extent: vk::Extent3D { width: SIDE, height: SIDE, depth: 1 },
        };
        vkCmdCopyBufferToImage(cmd, staging, texture, vk::ImageLayout::TRANSFER_DST_OPTIMAL, 1, &region);
        let to_read = image_barrier(texture, vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                                    vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL);
        vkCmdPipelineBarrier(cmd, vk::PipelineStageFlags::TRANSFER, vk::PipelineStageFlags::FRAGMENT_SHADER,
                             vk::DependencyFlags::empty(), 0, core::ptr::null(), 0, core::ptr::null(), 1, &to_read);
        check(vkEndCommandBuffer(cmd), 44, b"vkEndCommandBuffer");
        check(vkQueueSubmit(queue, 1, &vk::SubmitInfo {
            command_buffer_count: 1, p_command_buffers: &cmd, ..Default::default() }, vk::Fence::null()),
              45, b"vkQueueSubmit (upload)");
        check(vkQueueWaitIdle(queue), 46, b"vkQueueWaitIdle");

        // Every texel where it belongs?
        let mut layout = vk::SubresourceLayout::default();
        vkGetImageSubresourceLayout(device, texture, &vk::ImageSubresource {
            aspect_mask: vk::ImageAspectFlags::COLOR, mip_level: 0, array_layer: 0 }, &mut layout);
        let mut tp: *mut c_void = core::ptr::null_mut();
        check(vkMapMemory(device, tmem, 0, req.size, vk::MemoryMapFlags::empty(), &mut tp), 47,
              b"vkMapMemory (texture)");
        let mut right = 0u64;
        for y in 0..SIDE {
            for x in 0..SIDE {
                let at = (tp as *const u8).add((layout.offset + y as u64 * layout.row_pitch) as usize + x as usize * 4);
                let t = texel(x, y);
                if (0..4).all(|c| at.add(c).read_volatile() == t[c]) {
                    right += 1;
                }
            }
        }
        say(b"  the upload: ");
        number(right);
        say(b" of ");
        number((SIDE * SIDE) as u64);
        say(b" texels where they belong, row pitch ");
        number(layout.row_pitch);
        say(b"\n");
        if right != (SIDE * SIDE) as u64 {
            say(b"  WRONG: the copy engine did not write the texture\n");
            ExitProcess(4);
        }

        // ---- a view, two samplers, two sets --------------------------
        let mut tview = vk::ImageView::null();
        check(vkCreateImageView(device, &vk::ImageViewCreateInfo {
            image: texture, view_type: vk::ImageViewType::TYPE_2D, format: vk::Format::R8G8B8A8_UNORM,
            subresource_range: range, ..Default::default() }, null, &mut tview), 48, b"vkCreateImageView (texture)");
        let mut samplers = [vk::Sampler::null(); 2];
        // Sampler 0: nearest, a black border outside the texture.
        // Sampler 1: linear, the texture repeated.
        for (k, (filter, address)) in [
            (vk::Filter::NEAREST, vk::SamplerAddressMode::CLAMP_TO_BORDER),
            (vk::Filter::LINEAR, vk::SamplerAddressMode::REPEAT),
        ].iter().enumerate() {
            check(vkCreateSampler(device, &vk::SamplerCreateInfo {
                mag_filter: *filter, min_filter: *filter, mipmap_mode: vk::SamplerMipmapMode::NEAREST,
                address_mode_u: *address, address_mode_v: *address, address_mode_w: *address,
                border_color: vk::BorderColor::FLOAT_OPAQUE_BLACK,
                max_lod: 0.25, ..Default::default() }, null, &mut samplers[k]), 49, b"vkCreateSampler");
        }
        // The uniform buffer: each square's matrix every 256 bytes, the
        // tint after them.
        const SQUARE: u64 = 256;
        const TINT: u64 = 2 * SQUARE;
        let (ubuf, _umem, ubytes) = buffer_with_memory(device, 3 * SQUARE, vk::BufferUsageFlags::UNIFORM_BUFFER);
        let uniforms = ubytes as *mut f32;

        // DXVK's three sets.
        let frag = vk::ShaderStageFlags::FRAGMENT;
        let one = |binding: u32, kind: vk::DescriptorType, count: u32, stage: vk::ShaderStageFlags| {
            vk::DescriptorSetLayoutBinding {
                binding, descriptor_type: kind, descriptor_count: count, stage_flags: stage, ..Default::default()
            }
        };
        let heap_bindings = [one(0, vk::DescriptorType::SAMPLER, 2, frag)];
        let buffer_bindings = [
            one(0, vk::DescriptorType::UNIFORM_BUFFER_DYNAMIC, 1, vk::ShaderStageFlags::VERTEX),
            one(1, vk::DescriptorType::UNIFORM_BUFFER, 1, frag),
        ];
        let image_bindings = [one(0, vk::DescriptorType::SAMPLED_IMAGE, 1, frag)];
        let mut set_layouts = [vk::DescriptorSetLayout::null(); 3];
        for (k, b) in [&heap_bindings[..], &buffer_bindings[..], &image_bindings[..]].iter().enumerate() {
            check(vkCreateDescriptorSetLayout(device, &vk::DescriptorSetLayoutCreateInfo {
                binding_count: b.len() as u32, p_bindings: b.as_ptr(), ..Default::default() }, null,
                &mut set_layouts[k]), 50, b"vkCreateDescriptorSetLayout");
        }
        let sizes = [
            vk::DescriptorPoolSize { ty: vk::DescriptorType::SAMPLER, descriptor_count: 2 },
            vk::DescriptorPoolSize { ty: vk::DescriptorType::UNIFORM_BUFFER_DYNAMIC, descriptor_count: 1 },
            vk::DescriptorPoolSize { ty: vk::DescriptorType::UNIFORM_BUFFER, descriptor_count: 1 },
            vk::DescriptorPoolSize { ty: vk::DescriptorType::SAMPLED_IMAGE, descriptor_count: 1 },
        ];
        let mut dpool = vk::DescriptorPool::null();
        check(vkCreateDescriptorPool(device, &vk::DescriptorPoolCreateInfo {
            max_sets: 3, pool_size_count: 4, p_pool_sizes: sizes.as_ptr(), ..Default::default() }, null, &mut dpool),
              51, b"vkCreateDescriptorPool");
        let mut sets = [vk::DescriptorSet::null(); 3];
        check(vkAllocateDescriptorSets(device, &vk::DescriptorSetAllocateInfo {
            descriptor_pool: dpool, descriptor_set_count: 3, p_set_layouts: set_layouts.as_ptr(),
            ..Default::default() }, sets.as_mut_ptr()), 52, b"vkAllocateDescriptorSets");
        let heap = [
            vk::DescriptorImageInfo { sampler: samplers[0], ..Default::default() },
            vk::DescriptorImageInfo { sampler: samplers[1], ..Default::default() },
        ];
        let image_info = vk::DescriptorImageInfo {
            image_view: tview, image_layout: vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL, ..Default::default()
        };
        let matrix_info = vk::DescriptorBufferInfo { buffer: ubuf, offset: 0, range: 128 };
        let tint_info = vk::DescriptorBufferInfo { buffer: ubuf, offset: TINT, range: 32 };
        let writes = [
            vk::WriteDescriptorSet {
                dst_set: sets[0], dst_binding: 0, descriptor_count: 2,
                descriptor_type: vk::DescriptorType::SAMPLER, p_image_info: heap.as_ptr(), ..Default::default()
            },
            vk::WriteDescriptorSet {
                dst_set: sets[1], dst_binding: 0, descriptor_count: 1,
                descriptor_type: vk::DescriptorType::UNIFORM_BUFFER_DYNAMIC, p_buffer_info: &matrix_info,
                ..Default::default()
            },
            vk::WriteDescriptorSet {
                dst_set: sets[1], dst_binding: 1, descriptor_count: 1,
                descriptor_type: vk::DescriptorType::UNIFORM_BUFFER, p_buffer_info: &tint_info,
                ..Default::default()
            },
            vk::WriteDescriptorSet {
                dst_set: sets[2], dst_binding: 0, descriptor_count: 1,
                descriptor_type: vk::DescriptorType::SAMPLED_IMAGE, p_image_info: &image_info,
                ..Default::default()
            },
        ];
        vkUpdateDescriptorSets(device, 4, writes.as_ptr(), 0, core::ptr::null());

        // ---- the pipeline ---------------------------------------------
        let (vcode, fcode) = (words(VERT), words(FRAG));
        let mut vmod = vk::ShaderModule::null();
        let mut fmod = vk::ShaderModule::null();
        check(vkCreateShaderModule(device, &vk::ShaderModuleCreateInfo {
            code_size: VERT.len(), p_code: vcode.as_ptr(), ..Default::default() }, null, &mut vmod),
              18, b"vkCreateShaderModule (vertex)");
        check(vkCreateShaderModule(device, &vk::ShaderModuleCreateInfo {
            code_size: FRAG.len(), p_code: fcode.as_ptr(), ..Default::default() }, null, &mut fmod),
              18, b"vkCreateShaderModule (fragment)");
        let mut layout = vk::PipelineLayout::null();
        let push_range = vk::PushConstantRange { stage_flags: frag, offset: 0, size: 64 };
        check(vkCreatePipelineLayout(device, &vk::PipelineLayoutCreateInfo {
            set_layout_count: 3, p_set_layouts: set_layouts.as_ptr(),
            push_constant_range_count: 1, p_push_constant_ranges: &push_range, ..Default::default() },
            null, &mut layout), 19, b"vkCreatePipelineLayout");
        let stages = [
            vk::PipelineShaderStageCreateInfo {
                stage: vk::ShaderStageFlags::VERTEX, module: vmod, p_name: c"main".as_ptr(),
                ..Default::default()
            },
            vk::PipelineShaderStageCreateInfo {
                stage: vk::ShaderStageFlags::FRAGMENT, module: fmod, p_name: c"main".as_ptr(),
                ..Default::default()
            },
        ];
        let binding = vk::VertexInputBindingDescription {
            binding: 0, stride: 32, input_rate: vk::VertexInputRate::VERTEX,
        };
        // DXVK's input locations follow the HLSL's: POSITION, NORMAL, TEXCOORD.
        let attributes = [
            vk::VertexInputAttributeDescription { location: 0, binding: 0, format: vk::Format::R32G32B32_SFLOAT, offset: 0 },
            vk::VertexInputAttributeDescription { location: 1, binding: 0, format: vk::Format::R32G32B32_SFLOAT, offset: 12 },
            vk::VertexInputAttributeDescription { location: 2, binding: 0, format: vk::Format::R32G32_SFLOAT, offset: 24 },
        ];
        let vertex_input = vk::PipelineVertexInputStateCreateInfo {
            vertex_binding_description_count: 1, p_vertex_binding_descriptions: &binding,
            vertex_attribute_description_count: 3, p_vertex_attribute_descriptions: attributes.as_ptr(),
            ..Default::default()
        };
        let assembly = vk::PipelineInputAssemblyStateCreateInfo {
            topology: vk::PrimitiveTopology::TRIANGLE_LIST, ..Default::default()
        };
        let viewport_state = vk::PipelineViewportStateCreateInfo {
            viewport_count: 1, scissor_count: 1, ..Default::default()
        };
        let raster = vk::PipelineRasterizationStateCreateInfo {
            polygon_mode: vk::PolygonMode::FILL, cull_mode: vk::CullModeFlags::NONE,
            line_width: 1.0, ..Default::default()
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
        let format = vk::Format::B8G8R8A8_UNORM;
        let mut rendering = vk::PipelineRenderingCreateInfo {
            color_attachment_count: 1, p_color_attachment_formats: &format, ..Default::default()
        };
        let pinfo = vk::GraphicsPipelineCreateInfo {
            p_next: &mut rendering as *mut _ as *const c_void,
            stage_count: 2, p_stages: stages.as_ptr(),
            p_vertex_input_state: &vertex_input, p_input_assembly_state: &assembly,
            p_viewport_state: &viewport_state, p_rasterization_state: &raster,
            p_multisample_state: &multisample, p_color_blend_state: &blend,
            p_dynamic_state: &dynamic_state, layout,
            ..Default::default()
        };
        let mut pipeline = vk::Pipeline::null();
        check(vkCreateGraphicsPipelines(device, vk::PipelineCache::null(), 1, &pinfo, null,
                                        &mut pipeline), 20, b"vkCreateGraphicsPipelines");

        // ---- one square, centred on the origin: position, normal, uv ---
        let (vb, _vmem, vbytes) = buffer_with_memory(device, 6 * 32, vk::BufferUsageFlags::VERTEX_BUFFER);
        let verts = vbytes as *mut f32;
        let mut k = 0;
        // Coordinates from -0.5 to 1.5: half a texture outside every edge.
        for (x, y, u, v) in [(-0.5f32, -0.5f32, 0.0f32, 0.0f32), (0.5, -0.5, 1.0, 0.0), (-0.5, 0.5, 0.0, 1.0),
                             (0.5, -0.5, 1.0, 0.0), (0.5, 0.5, 1.0, 1.0), (-0.5, 0.5, 0.0, 1.0)] {
            for value in [x, y, 0.0, 0.0, 0.0, -1.0, u, v] {
                *verts.add(k) = value;
                k += 1;
            }
        }
        let aspect = extent.height as f32 / extent.width as f32;

        // ---- the proof: the square off screen, two pixels read back ----
        // PerFrame: light straight on (direction +z, the normal -z),
        // ambient 0.2, white light, three fog steps. A red texel: 1.2
        // red lit, then x*0.9 + fog*0.1 three times, then ^(1/2.2):
        // (1.01, 0.149, 0.163) -> (255, 107, 112).
        let frame = [0.0f32, 0.0, 1.0, 0.2, 1.0, 1.0, 1.0, f32::from_bits(3)];
        for (i, v) in frame.iter().enumerate() {
            uniforms.add(TINT as usize / 4 + i).write_volatile(*v);
        }
        // The world matrix (identity) after each square's mvp.
        for square in 0..2 {
            for i in 0..16 {
                let v = if i % 5 == 0 { 1.0 } else { 0.0 };
                uniforms.add(square * SQUARE as usize / 4 + 16 + i).write_volatile(v);
            }
        }
        let fill = [2.0f32, 0.0, 0.0, 0.0, 0.0, 2.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0];
        for square in 0..2 {
            for (i, v) in fill.iter().enumerate() {
                uniforms.add(square * SQUARE as usize / 4 + i).write_volatile(*v);
            }
        }
        let mut corner = [[0u8; 4]; 2];
        for k in 0..1usize {
            let mut target = vk::Image::null();
            check(vkCreateImage(device, &vk::ImageCreateInfo {
                image_type: vk::ImageType::TYPE_2D, format: vk::Format::B8G8R8A8_UNORM,
                extent: vk::Extent3D { width: 64, height: 64, depth: 1 },
                mip_levels: 1, array_layers: 1, samples: vk::SampleCountFlags::TYPE_1,
                tiling: vk::ImageTiling::LINEAR, usage: vk::ImageUsageFlags::COLOR_ATTACHMENT,
                ..Default::default() }, null, &mut target), 60, b"vkCreateImage (proof)");
            let mut treq = vk::MemoryRequirements::default();
            vkGetImageMemoryRequirements(device, target, &mut treq);
            let mut tmem2 = vk::DeviceMemory::null();
            check(vkAllocateMemory(device, &vk::MemoryAllocateInfo {
                allocation_size: treq.size, memory_type_index: 0, ..Default::default() }, null, &mut tmem2),
                  61, b"vkAllocateMemory (proof)");
            check(vkBindImageMemory(device, target, tmem2, 0), 62, b"vkBindImageMemory (proof)");
            let mut tv = vk::ImageView::null();
            check(vkCreateImageView(device, &vk::ImageViewCreateInfo {
                image: target, view_type: vk::ImageViewType::TYPE_2D, format: vk::Format::B8G8R8A8_UNORM,
                subresource_range: range, ..Default::default() }, null, &mut tv), 63, b"vkCreateImageView (proof)");

            check(vkBeginCommandBuffer(cmd, &vk::CommandBufferBeginInfo::default()), 64, b"vkBeginCommandBuffer");
            let attachment = vk::RenderingAttachmentInfo {
                image_view: tv, image_layout: vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
                load_op: vk::AttachmentLoadOp::CLEAR, store_op: vk::AttachmentStoreOp::STORE,
                clear_value: vk::ClearValue { color: vk::ClearColorValue { float32: [0.5, 0.5, 0.5, 1.0] } },
                ..Default::default()
            };
            let area = vk::Rect2D { offset: vk::Offset2D { x: 0, y: 0 }, extent: vk::Extent2D { width: 64, height: 64 } };
            vkCmdBeginRendering(cmd, &vk::RenderingInfo {
                render_area: area, layer_count: 1, color_attachment_count: 1, p_color_attachments: &attachment,
                ..Default::default() });
            vkCmdBindPipeline(cmd, vk::PipelineBindPoint::GRAPHICS, pipeline);
            vkCmdSetViewport(cmd, 0, 1, &vk::Viewport {
                x: 0.0, y: 0.0, width: 64.0, height: 64.0, min_depth: 0.0, max_depth: 1.0 });
            vkCmdSetScissor(cmd, 0, 1, &area);
            let zero = 0u64;
            vkCmdBindVertexBuffers(cmd, 0, 1, &vb, &zero);
            vkCmdBindDescriptorSets(cmd, vk::PipelineBindPoint::GRAPHICS, layout, 2, 1, &sets[2], 0, core::ptr::null());
            vkCmdBindDescriptorSets(cmd, vk::PipelineBindPoint::GRAPHICS, layout, 0, 1, &sets[0], 0, core::ptr::null());
            let offset = k as u32 * SQUARE as u32;
            vkCmdBindDescriptorSets(cmd, vk::PipelineBindPoint::GRAPHICS, layout, 1, 1, &sets[1], 1, &offset);
            let index = k as u32;
            vkCmdPushConstants(cmd, layout, frag, 32, 4, &index as *const u32 as *const c_void);
            vkCmdDraw(cmd, 6, 1, 0, 0);
            vkCmdEndRendering(cmd);
            check(vkEndCommandBuffer(cmd), 65, b"vkEndCommandBuffer");
            check(vkQueueSubmit(queue, 1, &vk::SubmitInfo {
                command_buffer_count: 1, p_command_buffers: &cmd, ..Default::default() }, vk::Fence::null()),
                  66, b"vkQueueSubmit (proof)");
            check(vkQueueWaitIdle(queue), 67, b"vkQueueWaitIdle (proof)");

            let mut tl = vk::SubresourceLayout::default();
            vkGetImageSubresourceLayout(device, target, &vk::ImageSubresource {
                aspect_mask: vk::ImageAspectFlags::COLOR, mip_level: 0, array_layer: 0 }, &mut tl);
            let mut px: *mut c_void = core::ptr::null_mut();
            check(vkMapMemory(device, tmem2, 0, treq.size, vk::MemoryMapFlags::empty(), &mut px), 68,
                  b"vkMapMemory (proof)");
            // (8, 8): the red quadrant's full-bright texel (2, 2);
            // (8, 56): the transparent quadrant. B, G, R, A in memory.
            for (j, (x, y)) in [(8u64, 8u64), (8, 56)].iter().enumerate() {
                let at = (px as *const u8).add((tl.offset + y * tl.row_pitch + 4 * x) as usize);
                corner[j] = [at.add(2).read_volatile(), at.add(1).read_volatile(), at.read_volatile(), at.add(3).read_volatile()];
            }
        }
        let show = |name: &[u8], c: [u8; 4]| {
            say(name);
            for v in &c[..3] {
                say(b" ");
                number(*v as u64);
            }
        };
        show(b"  a red texel lit and fogged: rgb", corner[0]);
        show(b"; the cut quadrant:", corner[1]);
        say(b"\n");
        let near = |v: u8, want: i32| (v as i32 - want).abs() <= 8;
        let lit = near(corner[0][0], 255) && near(corner[0][1], 107) && near(corner[0][2], 112);
        let cut = corner[1][..3].iter().all(|v| near(*v, 128));
        if !(lit && cut) {
            say(b"  WRONG: expected about 255 107 112 (lit, three fog steps, gamma) and 128 128 128 (killed)\n");
            ExitProcess(5);
        }
        say(b"  the shader: lit, fogged by its loop, gamma by exp2/log2, the alpha test killing - as computed by hand\n");

        let mut fence = vk::Fence::null();
        check(vkCreateFence(device, &vk::FenceCreateInfo {
            flags: vk::FenceCreateFlags::SIGNALED, ..Default::default() }, null, &mut fence),
              27, b"vkCreateFence");
        let mut ready = vk::Semaphore::null();
        check(vkCreateSemaphore(device, &vk::SemaphoreCreateInfo::default(), null, &mut ready),
              28, b"vkCreateSemaphore");

        say(b"  drawing for ten seconds: two squares, lit and fogged, each missing its transparent corner\n");
        let began = GetTickCount();
        let mut frames = 0u64;
        loop {
            let ms = GetTickCount().wrapping_sub(began);
            if ms > 10_000 || !pump() {
                break;
            }
            check(vkWaitForFences(device, 1, &fence, vk::TRUE, u64::MAX), 30, b"vkWaitForFences");
            check(vkResetFences(device, 1, &fence), 31, b"vkResetFences");
            let mut index = 0u32;
            check(vkAcquireNextImageKHR(device, swapchain, u64::MAX, ready, vk::Fence::null(),
                                        &mut index), 32, b"vkAcquireNextImageKHR");

            // Each square's matrix (column-major: turn, scale, the
            // window's aspect, then across to its side) and its tint.
            // A turn every four seconds, one each way.
            let turn = ms as f32 * (2.0 * core::f32::consts::PI / 4000.0);

            for (square, (angle, across)) in [(turn, -0.45f32), (-turn, 0.45)].iter().enumerate() {
                let (c, s, size) = (cos(*angle), sin(*angle), 0.8f32);
                let m = [
                    c * size * aspect, s * size, 0.0, 0.0,
                    -s * size * aspect, c * size, 0.0, 0.0,
                    0.0, 0.0, 1.0, 0.0,
                    *across, 0.0, 0.0, 1.0,
                ];
                let at = uniforms.add(square * SQUARE as usize / 4);
                for (i, v) in m.iter().enumerate() {
                    at.add(i).write_volatile(*v);
                }
            }
            check(vkBeginCommandBuffer(cmd, &vk::CommandBufferBeginInfo::default()), 33,
                  b"vkBeginCommandBuffer");
            let attachment = vk::RenderingAttachmentInfo {
                image_view: views[index as usize],
                image_layout: vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
                load_op: vk::AttachmentLoadOp::CLEAR,
                store_op: vk::AttachmentStoreOp::STORE,
                clear_value: vk::ClearValue {
                    color: vk::ClearColorValue { float32: [0.12, 0.12, 0.13, 1.0] },
                },
                ..Default::default()
            };
            let rinfo = vk::RenderingInfo {
                render_area: vk::Rect2D { offset: vk::Offset2D { x: 0, y: 0 }, extent },
                layer_count: 1, color_attachment_count: 1, p_color_attachments: &attachment,
                ..Default::default()
            };
            vkCmdBeginRendering(cmd, &rinfo);
            vkCmdBindPipeline(cmd, vk::PipelineBindPoint::GRAPHICS, pipeline);
            let viewport = vk::Viewport {
                x: 0.0, y: 0.0, width: extent.width as f32, height: extent.height as f32,
                min_depth: 0.0, max_depth: 1.0,
            };
            vkCmdSetViewport(cmd, 0, 1, &viewport);
            vkCmdSetScissor(cmd, 0, 1, &rinfo.render_area);
            let offset = 0u64;
            vkCmdBindVertexBuffers(cmd, 0, 1, &vb, &offset);
            vkCmdBindDescriptorSets(cmd, vk::PipelineBindPoint::GRAPHICS, layout, 2, 1, &sets[2], 0,
                                    core::ptr::null());
            vkCmdBindDescriptorSets(cmd, vk::PipelineBindPoint::GRAPHICS, layout, 0, 1, &sets[0], 0,
                                    core::ptr::null());
            for square in 0..2u32 {
                // The square's matrix by dynamic offset; its sampler by
                // the push constant DXVK reads at byte 32 (16 bits).
                let offset = square * SQUARE as u32;
                vkCmdBindDescriptorSets(cmd, vk::PipelineBindPoint::GRAPHICS, layout, 1, 1, &sets[1], 1, &offset);
                let index = square;
                vkCmdPushConstants(cmd, layout, frag, 32, 4, &index as *const u32 as *const c_void);
                vkCmdDraw(cmd, 6, 1, 0, 0);
            }
            vkCmdEndRendering(cmd);
            check(vkEndCommandBuffer(cmd), 34, b"vkEndCommandBuffer");

            let stage = vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT;
            let submit = vk::SubmitInfo {
                wait_semaphore_count: 1, p_wait_semaphores: &ready, p_wait_dst_stage_mask: &stage,
                command_buffer_count: 1, p_command_buffers: &cmd,
                ..Default::default()
            };
            check(vkQueueSubmit(queue, 1, &submit, fence), 35, b"vkQueueSubmit");
            let present = vk::PresentInfoKHR {
                swapchain_count: 1, p_swapchains: &swapchain, p_image_indices: &index,
                ..Default::default()
            };
            check(vkQueuePresentKHR(queue, &present), 36, b"vkQueuePresentKHR");
            frames += 1;
        }
        let ms = GetTickCount().wrapping_sub(began).max(1) as u64;
        let _ = vkDeviceWaitIdle(device);
        say(b"  ");
        number(frames);
        say(b" frames in ");
        number(ms);
        say(b" ms - ");
        number(frames * 1000 / ms);
        say(b" a second, DXVK's lit shaders\n");
        vkDestroyDevice(device, null);
        ExitProcess(0)
    }
}
