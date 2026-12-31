//! Muninn's Vulkan driver: WINEVULKAN.DLL.
//!
//! DXVK, which turns Direct3D into Vulkan, asks for it by that name. The
//! name Vulkan programs load, VULKAN-1.DLL, has the same functions and
//! says that they are this library's (userland/vulkan1). Nothing sits
//! between: with one card, a call goes straight to the driver.
//! `vkGetInstanceProcAddr` hands out everything for the programs that
//! ask that way, DXVK among them - and for every function DXVK names that
//! the driver does not do, a stub that says so in the log and stops the
//! program (see `missing!`), never a null DXVK would jump through.
//!
//! Everything below the API is the kernel's GPU system call (54): a
//! device is a channel with the 3D engine, memory is memory both sides
//! see, a queue submit is a pushbuffer and a fence, and a swapchain is a
//! window's images with acquire and present. The command words come
//! from `nvpush`, the same encodings the desktop draws with.
//!
//! Shaders are compiled by Muninn's own compiler (`userland/shader`)
//! when a pipeline is made, with its specialization constants; see
//! `pipeline`. Which formats are what is one table, `format`.
//!
//! The structure layouts are `ash`'s, generated from Khronos' registry:
//! the API's shape, transcribed by a machine, so a field in the wrong
//! place is not a thing that can happen here by typing.

#![no_std]
#![allow(non_snake_case)]
#![allow(clippy::missing_safety_doc)]

extern crate alloc;

mod capture;
mod clock;
mod cmd;
mod descriptor;
mod device;
mod format;
mod image;
mod instance;
mod mem;
mod pipeline;
mod pixels;
mod plan;
mod profile;
mod query;
mod shared_check;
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
    // For shader dumps written as files (pipeline.rs `dump`).
    pub(crate) fn CreateDirectoryW(path: *const u16, security: *mut c_void) -> i32;
    pub(crate) fn CreateFileW(path: *const u16, access: u32, share: u32, security: *mut c_void,
                              disposition: u32, flags: u32, template: *mut c_void) -> *mut c_void;
    pub(crate) fn WriteFile(file: *mut c_void, data: *const u8, len: u32, written: *mut u32,
                            overlapped: *mut c_void) -> i32;
    pub(crate) fn CloseHandle(handle: *mut c_void) -> i32;
    pub(crate) fn GetCurrentProcessId() -> u32;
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
    pub const ALIAS: u64 = 10;
    pub const UNALIAS: u64 = 11;
    pub const STATUS: u64 = 12;
    pub const SUBMIT_LIST: u64 = 13;
    /// Where a shader's code is (`note_code`), so the kernel can name
    /// the shader and instruction a faulting warp's PC falls in.
    pub const NOTE_CODE: u64 = 15;
    /// How much card memory to report as the heap, in bytes.
    pub const HEAP: u64 = 16;
    /// A program's VRAM (VRAM.md, memory type 0), named by card address:
    /// take `a` bytes (the answer is the card address); give back the
    /// allocation at `a` (`b` bit 0: no courtesy wait); see `b`'s
    /// {bytes, kind} of it from card address `a` again with that kind;
    /// and {heap, this program's, the pool's free} written to `a`,
    /// refused when the kernel offers programs no VRAM.
    pub const VRAM_MEMORY: u64 = 18;
    pub const VRAM_FREE: u64 = 19;
    pub const VRAM_ALIAS: u64 = 20;
    pub const VRAM_INFO: u64 = 21;
    /// VRAM the program writes through BAR1 (memory type 2): {processor
    /// address, card address} written to the second argument; and
    /// whether it is offered.
    pub const VRAM_SEEN: u64 = 22;
    pub const VRAM_SEEN_OFFERED: u64 = 23;
    /// Whether render targets in VRAM may be compressed (`VRAM_ALIAS`
    /// with a compressible kind): 0 for no, else the size their start and
    /// length keep to (31:0) and whether colour may have post-L2
    /// compression (bit 32).
    pub const COMPRESSION: u64 = 24;
    /// Whether there is a card for programs: 1 or 0.
    pub const CARD: u64 = 25;
}

/// Tell the kernel the code at card address `va` is `bytes` long with
/// `header` bytes of program header in front, the driver's dump `tag`
/// and Vulkan stage bit `stage`: if a warp of it faults, the kernel's
/// log names the shader and the instruction. A refusal costs nothing but
/// that line.
pub(crate) fn note_code(va: u64, bytes: usize, header: u32, tag: u32, stage: u32) {
    let record: [u32; 6] = [va as u32, (va >> 32) as u32, bytes as u32, header, tag, stage];
    unsafe { muninn_gpu(op::NOTE_CODE, record.as_ptr() as u64, 0) };
}

/// Set once the kernel has said this program's channel is lost.
static LOST: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// Whether the device is lost: the card's firmware took this program's
/// channel down (a fault, a forbidden method, a shader gone wrong), so
/// nothing submitted will run again and no fence still pending will
/// ever pass. Every refusal from the kernel looks the same, so after
/// one the driver asks (`STATUS`) which kind it was; once lost, always
/// lost, and that is said in the log once. Everything that waits or
/// submits answers `VK_ERROR_DEVICE_LOST` from then on.
pub(crate) fn lost() -> bool {
    use core::sync::atomic::Ordering::Relaxed;
    if LOST.load(Relaxed) {
        return true;
    }
    let mut st = [0u32; 8];
    if unsafe { muninn_gpu(op::STATUS, st.as_mut_ptr() as u64, 0) } != 1 {
        return false;
    }
    if !LOST.swap(true, Relaxed) {
        let fault = if st[2] == u32::MAX {
            alloc::string::String::new()
        } else {
            alloc::format!(", fault type {} at {:#x}", st[2], st[4] as u64 | (st[5] as u64) << 32)
        };
        log!("vulkan: VK_ERROR_DEVICE_LOST - the card's firmware took this program's channel down \
              (exception {}{}); every wait, submit, acquire and present answers that from now on",
             st[1], fault);
        // A shader that faulted on shared memory wrote what it was about
        // to do first, if the check was on: now is when it is wanted.
        shared_check::report();
    }
    true
}

/// Lost already, as far as the driver knows, without asking the kernel.
pub(crate) fn known_lost() -> bool {
    LOST.load(core::sync::atomic::Ordering::Relaxed)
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

// ---- locks and one-time lines -------------------------------------------

/// A spin lock: held briefly, around a pool or a list several of the
/// program's threads change. The guard keeps a pointer, not a borrow,
/// so the thing the lock lives in can be changed while it is held.
pub(crate) struct Lock(core::sync::atomic::AtomicBool);

pub(crate) struct Held(*const core::sync::atomic::AtomicBool);

impl Lock {
    pub const fn new() -> Lock {
        Lock(core::sync::atomic::AtomicBool::new(false))
    }

    pub fn hold(&self) -> Held {
        use core::sync::atomic::Ordering::{Acquire, Relaxed};
        while self.0.compare_exchange_weak(false, true, Acquire, Relaxed).is_err() {
            core::hint::spin_loop();
        }
        Held(&self.0)
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        unsafe { (*self.0).store(false, core::sync::atomic::Ordering::Release) };
    }
}

/// Things the driver does not do yet that a program may ask for on
/// every draw: each is said once, not ten thousand times.
#[derive(Clone, Copy)]
pub(crate) enum Once {
    DepthCopy,
    Layered,
    PolygonMode,
    SampleShading,
    InputAttachments,
    IndirectInvocations,
    Resolve,
    AlphaToOne,
    BlendFormat,
    DualSource,
    Samples,
    ResolveMode,
    MultisampleCopy,
}

static SAID: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

pub(crate) fn once(what: Once, line: &str) {
    let bit = 1 << what as u32;
    if SAID.fetch_or(bit, core::sync::atomic::Ordering::Relaxed) & bit == 0 {
        say(line.as_bytes());
    }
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
    vkGetPhysicalDeviceFormatProperties2 => instance,
    vkGetPhysicalDeviceImageFormatProperties => instance,
    vkGetPhysicalDeviceImageFormatProperties2 => instance,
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
    vkQueueSubmit => device, vkQueueSubmit2 => device,
    vkGetSemaphoreCounterValue => device, vkSignalSemaphore => device, vkWaitSemaphores => device,
    vkGetBufferMemoryRequirements2 => device, vkGetDeviceBufferMemoryRequirements => device,
    vkGetBufferDeviceAddress => device, vkBindBufferMemory2 => device,
    vkCreateImage => image, vkDestroyImage => image,
    vkGetImageMemoryRequirements => image, vkBindImageMemory => image,
    vkGetImageSubresourceLayout => image,
    vkGetImageMemoryRequirements2 => image, vkGetDeviceImageMemoryRequirements => image,
    vkBindImageMemory2 => image,
    vkGetImageSubresourceLayout2KHR => image, vkGetDeviceImageSubresourceLayoutKHR => image,
    vkCreateImageView => image, vkDestroyImageView => image,
    vkCreateBufferView => image, vkDestroyBufferView => image,
    vkCreateSampler => image, vkDestroySampler => image,
    vkCreateDescriptorSetLayout => descriptor, vkDestroyDescriptorSetLayout => descriptor,
    vkGetDescriptorSetLayoutSupport => descriptor,
    vkCreateDescriptorPool => descriptor, vkDestroyDescriptorPool => descriptor,
    vkResetDescriptorPool => descriptor, vkAllocateDescriptorSets => descriptor,
    vkFreeDescriptorSets => descriptor, vkUpdateDescriptorSets => descriptor,
    vkCreateDescriptorUpdateTemplate => descriptor, vkDestroyDescriptorUpdateTemplate => descriptor,
    vkUpdateDescriptorSetWithTemplate => descriptor,
    vkCreateShaderModule => pipeline, vkDestroyShaderModule => pipeline,
    vkCreatePipelineLayout => pipeline, vkDestroyPipelineLayout => pipeline,
    vkCreateGraphicsPipelines => pipeline, vkDestroyPipeline => pipeline,
    vkCreateComputePipelines => pipeline,
    vkCmdDispatch => cmd, vkCmdDispatchBase => cmd,
    vkCreateCommandPool => cmd, vkDestroyCommandPool => cmd, vkResetCommandPool => cmd,
    vkAllocateCommandBuffers => cmd, vkFreeCommandBuffers => cmd,
    vkBeginCommandBuffer => cmd, vkEndCommandBuffer => cmd, vkResetCommandBuffer => cmd,
    vkCmdBeginRendering => cmd, vkCmdEndRendering => cmd,
    vkCmdBindPipeline => cmd, vkCmdBindVertexBuffers => cmd,
    vkCmdSetViewport => cmd, vkCmdSetScissor => cmd, vkCmdDraw => cmd,
    vkCmdPipelineBarrier => cmd, vkCmdBindDescriptorSets => cmd,
    vkCmdCopyBufferToImage => cmd, vkCmdCopyBuffer => cmd, vkCmdPushConstants => cmd,
    vkCmdPipelineBarrier2 => cmd, vkCmdBindVertexBuffers2 => cmd,
    vkCmdBindIndexBuffer => cmd, vkCmdBindIndexBuffer2KHR => cmd,
    vkCmdBindDescriptorSets2KHR => cmd, vkCmdPushConstants2KHR => cmd,
    vkCmdSetViewportWithCount => cmd, vkCmdSetScissorWithCount => cmd,
    vkCmdSetDepthBias => cmd, vkCmdSetDepthBiasEnable => cmd, vkCmdSetCullMode => cmd,
    vkCmdSetFrontFace => cmd, vkCmdSetBlendConstants => cmd,
    vkCmdSetDepthTestEnable => cmd, vkCmdSetDepthWriteEnable => cmd, vkCmdSetDepthCompareOp => cmd,
    vkCmdSetDepthBoundsTestEnable => cmd, vkCmdSetDepthBounds => cmd,
    vkCmdSetStencilTestEnable => cmd, vkCmdSetStencilOp => cmd,
    vkCmdSetStencilCompareMask => cmd, vkCmdSetStencilWriteMask => cmd,
    vkCmdSetStencilReference => cmd,
    vkCmdClearColorImage => cmd, vkCmdFillBuffer => cmd, vkCmdCopyBuffer2 => cmd,
    vkCmdCopyBufferToImage2 => cmd, vkCmdCopyImageToBuffer2 => cmd, vkCmdCopyImage2 => cmd,
    vkCmdCopyImage => cmd, vkCmdCopyImageToBuffer => cmd,
    vkCmdDrawIndexed => cmd, vkCmdUpdateBuffer => cmd, vkCmdClearAttachments => cmd,
    vkCmdClearDepthStencilImage => cmd,
    vkCreateEvent => query, vkDestroyEvent => query, vkGetEventStatus => query, vkSetEvent => query, vkResetEvent => query, vkCreateQueryPool => query, vkDestroyQueryPool => query, vkGetQueryPoolResults => query, vkResetQueryPool => query,
    vkCmdDrawIndirect => cmd, vkCmdDrawIndexedIndirect => cmd, vkCmdDispatchIndirect => cmd, vkCmdResolveImage => cmd, vkCmdResolveImage2 => cmd, vkCmdSetEvent => cmd,
    vkCmdSetEvent2 => cmd, vkCmdResetEvent => cmd, vkCmdResetEvent2 => cmd, vkCmdWaitEvents => cmd, vkCmdWaitEvents2 => cmd, vkCmdBeginQuery => cmd,
    vkCmdEndQuery => cmd, vkCmdResetQueryPool => cmd, vkCmdWriteTimestamp => cmd, vkCmdWriteTimestamp2 => cmd, vkCmdCopyQueryPoolResults => cmd,
    vkGetPhysicalDeviceExternalSemaphoreProperties => instance, vkGetPhysicalDeviceSparseImageFormatProperties => instance, vkGetPhysicalDeviceSparseImageFormatProperties2 => instance,
    vkGetImageSparseMemoryRequirements => image, vkGetImageSparseMemoryRequirements2 => image, vkGetDeviceMemoryCommitment => device,
    vkGetInstanceProcAddr => self_, vkGetDeviceProcAddr => self_,
    vkGetIndirectFragmentMUNINN => cmd,
}

// ---- what DXVK names and the driver does not do --------------------------

/// Every other function DXVK 3.2.1's loader table names. DXVK fetches
/// all of them when it starts and never checks one for null, so a
/// function missing here would be a jump through address zero - a crash
/// that says nothing. Instead each is a stub that names itself in the log
/// and stops the program, with exit code `NOT_IMPLEMENTED` plus its
/// place in this list: the first run says exactly what it reached for.
/// Most are behind extensions or features the driver does not advertise
/// and are never called; the rest are the work list.
macro_rules! missing {
    ($($f:ident),* $(,)?) => {
        static MISSING: &[&str] = &[$(stringify!($f)),*];

        mod missing {
            $(
                pub unsafe extern "system" fn $f() -> ! {
                    super::not_implemented(stringify!($f))
                }
            )*
        }

        fn lookup_missing(wanted: &[u8]) -> vk::PFN_vkVoidFunction {
            $(
                if wanted == stringify!($f).as_bytes() {
                    return Some(unsafe { core::mem::transmute::<*const (), unsafe extern "system" fn()>(missing::$f as *const ()) });
                }
            )*
            None
        }
    };
}

/// The exit code of a call to a function the driver does not do: this
/// plus the function's place in `MISSING`.
pub(crate) const NOT_IMPLEMENTED: u32 = 1000;

fn not_implemented(name: &str) -> ! {
    let at = MISSING.iter().position(|m| *m == name).unwrap_or(0) as u32;
    log!("vulkan: {name} called but not implemented - stopping (exit code {})", NOT_IMPLEMENTED + at);
    unsafe { exit(NOT_IMPLEMENTED + at) }
}

missing! {
    vkGetPhysicalDeviceCalibrateableTimeDomainsKHR, vkGetPhysicalDeviceSurfaceCapabilities2KHR,
    vkGetPhysicalDeviceSurfaceFormats2KHR, vkCreateXcbSurfaceKHR,
    vkGetPhysicalDeviceXcbPresentationSupportKHR, vkCreateXlibSurfaceKHR,
    vkGetPhysicalDeviceXlibPresentationSupportKHR, vkCreateWaylandSurfaceKHR,
    vkGetPhysicalDeviceWaylandPresentationSupportKHR, vkCmdBeginDebugUtilsLabelEXT,
    vkCmdEndDebugUtilsLabelEXT, vkCmdInsertDebugUtilsLabelEXT, vkCreateDebugUtilsMessengerEXT,
    vkDestroyDebugUtilsMessengerEXT, vkSubmitDebugUtilsMessageEXT,
    vkGetPhysicalDeviceDescriptorSizeEXT, vkGetPhysicalDeviceSurfacePresentModes2EXT,
    vkReleaseSwapchainImagesEXT, vkGetPhysicalDeviceMultisamplePropertiesEXT,
    vkQueueBindSparse, vkCreatePipelineCache,
    vkDestroyPipelineCache, vkGetPipelineCacheData, vkMergePipelineCaches,
    vkCreateFramebuffer, vkDestroyFramebuffer, vkCreateRenderPass,
    vkCreateRenderPass2, vkDestroyRenderPass, vkGetRenderAreaGranularity, vkCmdSetLineWidth, vkCmdSetDepthBias2EXT, vkCmdSetPrimitiveTopology,
    vkCmdSetRasterizerDiscardEnable, vkCmdSetPrimitiveRestartEnable, vkCmdDrawIndirectCount, vkCmdDrawIndexedIndirectCount,
    vkCmdBlitImage, vkCmdBlitImage2,
    vkCmdBeginRenderPass,
    vkCmdBeginRenderPass2, vkCmdNextSubpass, vkCmdNextSubpass2, vkCmdEndRenderPass,
    vkCmdEndRenderPass2, vkCmdExecuteCommands, vkCmdBeginConditionalRenderingEXT,
    vkCmdEndConditionalRenderingEXT, vkGetDescriptorSetLayoutSizeEXT,
    vkGetDescriptorSetLayoutBindingOffsetEXT, vkGetDescriptorEXT, vkCmdBindDescriptorBuffersEXT,
    vkCmdSetDescriptorBufferOffsetsEXT, vkCmdBindDescriptorBufferEmbeddedSamplersEXT,
    vkGetBufferOpaqueCaptureDescriptorDataEXT, vkGetImageOpaqueCaptureDescriptorDataEXT,
    vkGetImageViewOpaqueCaptureDescriptorDataEXT, vkGetSamplerOpaqueCaptureDescriptorDataEXT,
    vkGetAccelerationStructureOpaqueCaptureDescriptorDataEXT, vkWriteSamplerDescriptorsEXT,
    vkWriteResourceDescriptorsEXT, vkCmdBindSamplerHeapEXT, vkCmdBindResourceHeapEXT,
    vkCmdPushDataEXT, vkGetImageOpaqueCaptureDataEXT, vkRegisterCustomBorderColorEXT,
    vkUnregisterCustomBorderColorEXT, vkQueueBeginDebugUtilsLabelEXT,
    vkQueueEndDebugUtilsLabelEXT, vkQueueInsertDebugUtilsLabelEXT, vkSetDebugUtilsObjectNameEXT,
    vkSetDebugUtilsObjectTagEXT, vkCmdSetTessellationDomainOriginEXT,
    vkCmdSetDepthClampEnableEXT, vkCmdSetPolygonModeEXT, vkCmdSetRasterizationSamplesEXT,
    vkCmdSetSampleMaskEXT, vkCmdSetAlphaToCoverageEnableEXT, vkCmdSetAlphaToOneEnableEXT,
    vkCmdSetLogicOpEnableEXT, vkCmdSetColorBlendEnableEXT, vkCmdSetColorBlendEquationEXT,
    vkCmdSetColorWriteMaskEXT, vkCmdSetRasterizationStreamEXT,
    vkCmdSetConservativeRasterizationModeEXT, vkCmdSetExtraPrimitiveOverestimationSizeEXT,
    vkCmdSetDepthClipEnableEXT, vkCmdSetSampleLocationsEnableEXT,
    vkCmdSetLineRasterizationModeEXT, vkAcquireFullScreenExclusiveModeEXT,
    vkReleaseFullScreenExclusiveModeEXT, vkGetDeviceGroupSurfacePresentModes2EXT,
    vkSetHdrMetadataEXT, vkSetDeviceMemoryPriorityEXT, vkCmdDrawMultiEXT,
    vkCmdDrawMultiIndexedEXT, vkSetSwapchainPresentTimingQueueSizeEXT,
    vkGetSwapchainTimingPropertiesEXT, vkGetSwapchainTimeDomainPropertiesEXT,
    vkGetPastPresentationTimingEXT, vkCmdSetSampleLocationsEXT,
    vkGetShaderModuleCreateInfoIdentifierEXT, vkGetShaderModuleIdentifierEXT,
    vkCmdBindTransformFeedbackBuffersEXT, vkCmdBeginTransformFeedbackEXT,
    vkCmdEndTransformFeedbackEXT, vkCmdDrawIndirectByteCountEXT, vkCmdBeginQueryIndexedEXT,
    vkCmdEndQueryIndexedEXT, vkGetImageViewHandleNVX, vkGetImageViewAddressNVX,
    vkCreateCuModuleNVX, vkCreateCuFunctionNVX, vkDestroyCuModuleNVX, vkDestroyCuFunctionNVX,
    vkCmdCuLaunchKernelNVX, vkGetCalibratedTimestampsKHR, vkGetMemoryWin32HandleKHR,
    vkGetMemoryWin32HandlePropertiesKHR, vkGetSemaphoreWin32HandleKHR,
    vkImportSemaphoreWin32HandleKHR, vkGetRenderingAreaGranularityKHR,
    vkCmdPushDescriptorSet2KHR, vkCmdPushDescriptorSetWithTemplate2KHR,
    vkCmdSetDescriptorBufferOffsets2EXT, vkCmdBindDescriptorBufferEmbeddedSamplers2EXT,
    vkWaitForPresentKHR, vkWaitForPresent2KHR, wine_vkAcquireKeyedMutex,
    wine_vkReleaseKeyedMutex, vkGetDeviceFaultReportsKHR, vkGetDeviceFaultDebugInfoKHR,
    vkCmdWriteBufferMarkerAMD, vkCmdWriteBufferMarker2AMD, vkCmdSetCheckpointNV,
    vkGetQueueCheckpointDataNV, vkGetQueueCheckpointData2NV, vkSetLatencySleepModeNV,
    vkLatencySleepNV, vkSetLatencyMarkerNV, vkGetLatencyTimingsNV, vkQueueNotifyOutOfBandNV,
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
    let found = lookup(wanted).or_else(|| lookup_missing(wanted));
    if found.is_none() {
        log!("vulkan: nothing called {}", core::str::from_utf8(wanted).unwrap_or("?"));
    }
    found
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkGetDeviceProcAddr(
    _device: vk::Device, name: *const c_char,
) -> vk::PFN_vkVoidFunction {
    let wanted = unsafe { proc_name(name) };
    let found = lookup(wanted).or_else(|| lookup_missing(wanted));
    if found.is_none() {
        log!("vulkan: nothing called {}", core::str::from_utf8(wanted).unwrap_or("?"));
    }
    found
}
