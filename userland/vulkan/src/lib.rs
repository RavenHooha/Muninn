//! Muninn's Vulkan driver: VULKAN-1.DLL.
//!
//! The name every Vulkan program loads - and DXVK, which turns Direct3D
//! into Vulkan, through it. No loader sits between: with one card, the
//! driver is the library, which is a little faster and a lot simpler.
//! `vkGetInstanceProcAddr` hands out everything for the programs that
//! ask that way, DXVK among them.
//!
//! Everything below the API is the kernel's GPU system call (54): a
//! device is a channel with the 3D engine, memory is memory both sides
//! see, a queue submit is a pushbuffer and a fence, and a swapchain is a
//! window's images with acquire and present. The command words come
//! from `nvpush`, the same encodings the desktop draws with.
//!
//! Shaders are compiled by Muninn's own compiler (`userland/shader`)
//! when a module is created; see `pipeline`.
//!
//! The structure layouts are `ash`'s, generated from Khronos' registry:
//! the API's shape, transcribed by a machine, so a field in the wrong
//! place is not a thing that can happen here by typing.

#![no_std]
#![allow(non_snake_case)]
#![allow(clippy::missing_safety_doc)]

extern crate alloc;

mod cmd;
mod descriptor;
mod device;
mod image;
mod instance;
mod mem;
mod pipeline;
mod wsi;

use ash::vk;
use core::ffi::{c_char, c_void};

// ---- what the driver stands on ------------------------------------------

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    pub(crate) fn muninn_gpu(what: u64, a: u64, b: u64) -> u64;
    fn muninn_log(text: *const u8, len: u64);
    fn GetProcessHeap() -> *mut c_void;
    fn HeapAlloc(heap: *mut c_void, flags: u32, bytes: usize) -> *mut c_void;
    fn HeapFree(heap: *mut c_void, flags: u32, at: *mut c_void) -> i32;
    fn ExitProcess(code: u32) -> !;
}

pub(crate) unsafe fn exit(code: u32) -> ! {
    unsafe { ExitProcess(code) }
}

pub(crate) const REFUSED: u64 = u64::MAX;
pub(crate) mod op {
    pub const OPEN: u64 = 0;
    pub const MEMORY: u64 = 1;
    pub const FREE: u64 = 2;
    pub const SUBMIT: u64 = 3;
    pub const WAIT: u64 = 4;
    pub const CLOSE: u64 = 5;
    pub const INFO: u64 = 6;
    pub const MAP_WINDOW: u64 = 7;
    pub const ACQUIRE: u64 = 8;
    pub const PRESENT: u64 = 9;
}

struct Heap;

unsafe impl core::alloc::GlobalAlloc for Heap {
    unsafe fn alloc(&self, layout: core::alloc::Layout) -> *mut u8 {
        // The process heap hands out 16-byte alignment; nothing here
        // asks for more.
        unsafe { HeapAlloc(GetProcessHeap(), 0, layout.size().max(1)) as *mut u8 }
    }
    unsafe fn dealloc(&self, at: *mut u8, _: core::alloc::Layout) {
        unsafe { HeapFree(GetProcessHeap(), 0, at as *mut c_void) };
    }
}

#[global_allocator]
static HEAP: Heap = Heap;

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    say(b"vulkan: the driver panicked");
    unsafe { ExitProcess(102) }
}

/// A line in the system log - never the program's output, which is its
/// own.
pub(crate) fn say(text: &[u8]) {
    unsafe { muninn_log(text.as_ptr(), text.len() as u64) };
}

pub(crate) fn say_fmt(args: core::fmt::Arguments) {
    let line = alloc::format!("{}", args);
    say(line.as_bytes());
}

#[macro_export]
macro_rules! log {
    ($($t:tt)*) => { $crate::say_fmt(format_args!($($t)*)) };
}

#[unsafe(no_mangle)]
pub extern "system" fn DllMain(_: *mut c_void, _: u32, _: *mut c_void) -> i32 {
    1
}

// ---- handles ------------------------------------------------------------

/// A Vulkan handle for a boxed object, and back. Dispatchable and not,
/// both are a pointer here: no loader needs a table at offset zero.
pub(crate) fn handle<T: vk::Handle, O>(object: O) -> T {
    T::from_raw(alloc::boxed::Box::into_raw(alloc::boxed::Box::new(object)) as u64)
}

pub(crate) unsafe fn object<'a, T: vk::Handle, O>(h: T) -> Option<&'a mut O> {
    unsafe { (h.as_raw() as *mut O).as_mut() }
}

pub(crate) unsafe fn release<T: vk::Handle, O>(h: T) {
    let at = h.as_raw() as *mut O;
    if !at.is_null() {
        drop(unsafe { alloc::boxed::Box::from_raw(at) });
    }
}

/// The two-call enumeration every Vulkan list is: a null array asks how
/// many, a short one gets what fits and INCOMPLETE.
pub(crate) unsafe fn enumerate<T: Copy>(items: &[T], count: *mut u32, out: *mut T) -> vk::Result {
    unsafe {
        if count.is_null() {
            return vk::Result::ERROR_INITIALIZATION_FAILED;
        }
        if out.is_null() {
            *count = items.len() as u32;
            return vk::Result::SUCCESS;
        }
        let n = (*count as usize).min(items.len());
        for (i, item) in items.iter().take(n).enumerate() {
            out.add(i).write(*item);
        }
        *count = n as u32;
        if n < items.len() { vk::Result::INCOMPLETE } else { vk::Result::SUCCESS }
    }
}

pub(crate) fn name<const N: usize>(text: &[u8]) -> [c_char; N] {
    let mut out = [0 as c_char; N];
    for (i, b) in text.iter().take(N - 1).enumerate() {
        out[i] = *b as c_char;
    }
    out
}

// ---- the table vkGetInstanceProcAddr answers from -----------------------

macro_rules! table {
    ($($f:ident => $m:ident),* $(,)?) => {
        fn lookup(wanted: &[u8]) -> vk::PFN_vkVoidFunction {
            $(
                if wanted == stringify!($f).as_bytes() {
                    return Some(unsafe { core::mem::transmute::<*const (), unsafe extern "system" fn()>($m::$f as *const ()) });
                }
            )*
            None
        }
    };
}

table! {
    vkCreateInstance => instance, vkDestroyInstance => instance,
    vkEnumerateInstanceVersion => instance,
    vkEnumerateInstanceExtensionProperties => instance,
    vkEnumerateInstanceLayerProperties => instance,
    vkEnumeratePhysicalDevices => instance,
    vkGetPhysicalDeviceProperties => instance, vkGetPhysicalDeviceProperties2 => instance,
    vkGetPhysicalDeviceFeatures => instance, vkGetPhysicalDeviceFeatures2 => instance,
    vkGetPhysicalDeviceQueueFamilyProperties => instance,
    vkGetPhysicalDeviceQueueFamilyProperties2 => instance,
    vkGetPhysicalDeviceMemoryProperties => instance,
    vkGetPhysicalDeviceMemoryProperties2 => instance,
    vkGetPhysicalDeviceFormatProperties => instance,
    vkEnumerateDeviceExtensionProperties => instance,
    vkEnumerateDeviceLayerProperties => instance,
    vkCreateWin32SurfaceKHR => wsi, vkDestroySurfaceKHR => wsi,
    vkGetPhysicalDeviceSurfaceSupportKHR => wsi,
    vkGetPhysicalDeviceSurfaceCapabilitiesKHR => wsi,
    vkGetPhysicalDeviceSurfaceFormatsKHR => wsi,
    vkGetPhysicalDeviceSurfacePresentModesKHR => wsi,
    vkGetPhysicalDeviceWin32PresentationSupportKHR => wsi,
    vkCreateSwapchainKHR => wsi, vkDestroySwapchainKHR => wsi,
    vkGetSwapchainImagesKHR => wsi, vkAcquireNextImageKHR => wsi,
    vkQueuePresentKHR => wsi,
    vkCreateDevice => device, vkDestroyDevice => device,
    vkGetDeviceQueue => device, vkDeviceWaitIdle => device, vkQueueWaitIdle => device,
    vkAllocateMemory => device, vkFreeMemory => device,
    vkMapMemory => device, vkUnmapMemory => device,
    vkFlushMappedMemoryRanges => device, vkInvalidateMappedMemoryRanges => device,
    vkCreateBuffer => device, vkDestroyBuffer => device,
    vkGetBufferMemoryRequirements => device, vkBindBufferMemory => device,
    vkCreateFence => device, vkDestroyFence => device, vkWaitForFences => device,
    vkResetFences => device, vkGetFenceStatus => device,
    vkCreateSemaphore => device, vkDestroySemaphore => device,
    vkQueueSubmit => device,
    vkCreateImage => image, vkDestroyImage => image,
    vkGetImageMemoryRequirements => image, vkBindImageMemory => image,
    vkGetImageSubresourceLayout => image,
    vkCreateImageView => image, vkDestroyImageView => image,
    vkCreateSampler => image, vkDestroySampler => image,
    vkCreateDescriptorSetLayout => descriptor, vkDestroyDescriptorSetLayout => descriptor,
    vkGetDescriptorSetLayoutSupport => descriptor,
    vkCreateDescriptorPool => descriptor, vkDestroyDescriptorPool => descriptor,
    vkResetDescriptorPool => descriptor, vkAllocateDescriptorSets => descriptor,
    vkFreeDescriptorSets => descriptor, vkUpdateDescriptorSets => descriptor,
    vkCreateShaderModule => pipeline, vkDestroyShaderModule => pipeline,
    vkCreatePipelineLayout => pipeline, vkDestroyPipelineLayout => pipeline,
    vkCreateGraphicsPipelines => pipeline, vkDestroyPipeline => pipeline,
    vkCreateCommandPool => cmd, vkDestroyCommandPool => cmd, vkResetCommandPool => cmd,
    vkAllocateCommandBuffers => cmd, vkFreeCommandBuffers => cmd,
    vkBeginCommandBuffer => cmd, vkEndCommandBuffer => cmd, vkResetCommandBuffer => cmd,
    vkCmdBeginRendering => cmd, vkCmdEndRendering => cmd,
    vkCmdBindPipeline => cmd, vkCmdBindVertexBuffers => cmd,
    vkCmdSetViewport => cmd, vkCmdSetScissor => cmd, vkCmdDraw => cmd,
    vkCmdPipelineBarrier => cmd, vkCmdBindDescriptorSets => cmd,
    vkCmdCopyBufferToImage => cmd, vkCmdCopyBuffer => cmd, vkCmdPushConstants => cmd,
    vkGetInstanceProcAddr => self_, vkGetDeviceProcAddr => self_,
}

mod self_ {
    pub use super::{vkGetDeviceProcAddr, vkGetInstanceProcAddr};
}

unsafe fn proc_name<'a>(name: *const c_char) -> &'a [u8] {
    unsafe {
        if name.is_null() {
            return &[];
        }
        core::ffi::CStr::from_ptr(name).to_bytes()
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkGetInstanceProcAddr(
    _instance: vk::Instance, name: *const c_char,
) -> vk::PFN_vkVoidFunction {
    let wanted = unsafe { proc_name(name) };
    let found = lookup(wanted);
    if found.is_none() {
        log!("vulkan: nothing called {}", core::str::from_utf8(wanted).unwrap_or("?"));
    }
    found
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkGetDeviceProcAddr(
    _device: vk::Device, name: *const c_char,
) -> vk::PFN_vkVoidFunction {
    lookup(unsafe { proc_name(name) })
}
