//! Surfaces and swapchains: a window's images, from the kernel.
//!
//! A swapchain is the window's own - the kernel carved its images at boot
//! beside the surface the desktop's compositor copies a pane from, and
//! mapped them into this program's channel on request. Acquire asks the
//! kernel for an image neither shown nor being copied; present hands one
//! over with the fence of the last submission, FIFO or mailbox.

use crate::device::{device, queue_device, Fence};
use crate::instance::Callbacks;
use crate::{enumerate, handle, log, muninn_gpu, object, op, release, REFUSED};
use alloc::vec::Vec;
use ash::vk;

#[link(name = "user32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetClientRect(window: isize, rect: *mut [i32; 4]) -> i32;
}

/// user32's window handles are this mark or'd with the kernel's.
const WINDOW_MARK: isize = 0x1300_0000;

pub struct Surface {
    pub hwnd: isize,
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCreateWin32SurfaceKHR(
    _i: vk::Instance, info: *const vk::Win32SurfaceCreateInfoKHR<'_>, _: *const Callbacks,
    out: *mut vk::SurfaceKHR,
) -> vk::Result {
    unsafe { *out = handle(Surface { hwnd: (*info).hwnd }) };
    vk::Result::SUCCESS
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkDestroySurfaceKHR(_i: vk::Instance, s: vk::SurfaceKHR, _: *const Callbacks) {
    unsafe { release::<_, Surface>(s) };
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkGetPhysicalDeviceSurfaceSupportKHR(
    _p: vk::PhysicalDevice, _family: u32, _s: vk::SurfaceKHR, out: *mut vk::Bool32,
) -> vk::Result {
    unsafe { *out = vk::TRUE };
    vk::Result::SUCCESS
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkGetPhysicalDeviceWin32PresentationSupportKHR(
    _p: vk::PhysicalDevice, _family: u32,
) -> vk::Bool32 {
    vk::TRUE
}

fn extent(hwnd: isize) -> vk::Extent2D {
    let mut r = [0i32; 4];
    unsafe { GetClientRect(hwnd, &mut r) };
    vk::Extent2D { width: (r[2] - r[0]).max(1) as u32, height: (r[3] - r[1]).max(1) as u32 }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkGetPhysicalDeviceSurfaceCapabilitiesKHR(
    _p: vk::PhysicalDevice, s: vk::SurfaceKHR, out: *mut vk::SurfaceCapabilitiesKHR,
) -> vk::Result {
    let Some(surface) = (unsafe { object::<_, Surface>(s) }) else {
        return vk::Result::ERROR_SURFACE_LOST_KHR;
    };
    let e = extent(surface.hwnd);
    unsafe {
        *out = vk::SurfaceCapabilitiesKHR {
            min_image_count: 2,
            max_image_count: 2,
            current_extent: e,
            min_image_extent: e,
            max_image_extent: e,
            max_image_array_layers: 1,
            supported_transforms: vk::SurfaceTransformFlagsKHR::IDENTITY,
            current_transform: vk::SurfaceTransformFlagsKHR::IDENTITY,
            supported_composite_alpha: vk::CompositeAlphaFlagsKHR::OPAQUE,
            supported_usage_flags: vk::ImageUsageFlags::COLOR_ATTACHMENT
                | vk::ImageUsageFlags::TRANSFER_DST,
        };
    }
    vk::Result::SUCCESS
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkGetPhysicalDeviceSurfaceFormatsKHR(
    _p: vk::PhysicalDevice, _s: vk::SurfaceKHR, count: *mut u32, out: *mut vk::SurfaceFormatKHR,
) -> vk::Result {
    let list = [vk::SurfaceFormatKHR {
        format: vk::Format::B8G8R8A8_UNORM,
        color_space: vk::ColorSpaceKHR::SRGB_NONLINEAR,
    }];
    unsafe { enumerate(&list, count, out) }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkGetPhysicalDeviceSurfacePresentModesKHR(
    _p: vk::PhysicalDevice, _s: vk::SurfaceKHR, count: *mut u32, out: *mut vk::PresentModeKHR,
) -> vk::Result {
    unsafe { enumerate(&[vk::PresentModeKHR::FIFO, vk::PresentModeKHR::MAILBOX], count, out) }
}

/// An image: a window's swapchain image today, the only kind there is.
pub struct Image {
    pub gpu: u64,
    pub pitch: u32,
    pub width: u32,
    pub height: u32,
}

pub struct Swapchain {
    window: u64,
    fifo: bool,
    images: Vec<vk::Image>,
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCreateSwapchainKHR(
    d: vk::Device, info: *const vk::SwapchainCreateInfoKHR<'_>, _: *const Callbacks,
    out: *mut vk::SwapchainKHR,
) -> vk::Result {
    let info = unsafe { &*info };
    let Some(surface) = (unsafe { object::<_, Surface>(info.surface) }) else {
        return vk::Result::ERROR_SURFACE_LOST_KHR;
    };
    if unsafe { device(d) }.is_none() {
        return vk::Result::ERROR_DEVICE_LOST;
    }
    let window = (surface.hwnd & !WINDOW_MARK) as u64;
    let mut shape = [0u32; 8];
    if unsafe { muninn_gpu(op::MAP_WINDOW, window, shape.as_mut_ptr() as u64) } == REFUSED {
        log!("vulkan: the window has no surface to present to - not on the desktop");
        return vk::Result::ERROR_SURFACE_LOST_KHR;
    }
    let image0 = shape[0] as u64 | (shape[1] as u64) << 32;
    let (pitch, width, height, count) = (shape[2], shape[3], shape[4], shape[5]);
    let stride = shape[6] as u64 | (shape[7] as u64) << 32;
    let images = (0..count as u64)
        .map(|j| handle(Image { gpu: image0 + j * stride, pitch, width, height }))
        .collect();
    let fifo = info.present_mode != vk::PresentModeKHR::MAILBOX;
    log!("vulkan: a swapchain of {} images, {}x{}, {}", count, width, height,
         if fifo { "FIFO" } else { "mailbox" });
    unsafe { *out = handle(Swapchain { window, fifo, images }) };
    vk::Result::SUCCESS
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkDestroySwapchainKHR(_d: vk::Device, s: vk::SwapchainKHR, _: *const Callbacks) {
    unsafe {
        if let Some(sc) = object::<_, Swapchain>(s) {
            for image in sc.images.drain(..) {
                release::<_, Image>(image);
            }
        }
        release::<_, Swapchain>(s);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkGetSwapchainImagesKHR(
    _d: vk::Device, s: vk::SwapchainKHR, count: *mut u32, out: *mut vk::Image,
) -> vk::Result {
    match unsafe { object::<_, Swapchain>(s) } {
        Some(sc) => unsafe { enumerate(&sc.images, count, out) },
        None => vk::Result::ERROR_SURFACE_LOST_KHR,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkAcquireNextImageKHR(
    _d: vk::Device, s: vk::SwapchainKHR, timeout: u64, _sem: vk::Semaphore, fence: vk::Fence,
    out: *mut u32,
) -> vk::Result {
    let Some(sc) = (unsafe { object::<_, Swapchain>(s) }) else {
        return vk::Result::ERROR_SURFACE_LOST_KHR;
    };
    let ms = if timeout == u64::MAX { 1000 } else { (timeout / 1_000_000).max(1) };
    let j = unsafe { muninn_gpu(op::ACQUIRE, sc.window, ms) };
    if j == REFUSED {
        return if timeout == 0 { vk::Result::NOT_READY } else { vk::Result::TIMEOUT };
    }
    // The kernel returns an image only once nothing reads it: whatever
    // the acquire's fence or semaphore wait for has already happened.
    if let Some(f) = unsafe { object::<_, Fence>(fence) } {
        f.seq = 0;
    }
    unsafe { *out = j as u32 };
    vk::Result::SUCCESS
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkQueuePresentKHR(
    q: vk::Queue, info: *const vk::PresentInfoKHR<'_>,
) -> vk::Result {
    let Some(dev) = (unsafe { queue_device(q) }) else { return vk::Result::ERROR_DEVICE_LOST };
    let info = unsafe { &*info };
    let mut result = vk::Result::SUCCESS;
    for i in 0..info.swapchain_count as usize {
        let s = unsafe { *info.p_swapchains.add(i) };
        let image = unsafe { *info.p_image_indices.add(i) } as u64;
        let r = match unsafe { object::<_, Swapchain>(s) } {
            Some(sc) => {
                // The fence of the last submission: the kernel waits for
                // it before the image is shown.
                let packed = (dev.last as u64) << 32 | if sc.fifo { 0 } else { 0x100 } | image;
                if unsafe { muninn_gpu(op::PRESENT, sc.window, packed) } == REFUSED {
                    vk::Result::ERROR_OUT_OF_DATE_KHR
                } else {
                    vk::Result::SUCCESS
                }
            }
            None => vk::Result::ERROR_SURFACE_LOST_KHR,
        };
        if !info.p_results.is_null() {
            unsafe { *info.p_results.add(i) = r };
        }
        if r != vk::Result::SUCCESS {
            result = r;
        }
    }
    result
}

/// A view of an image: the image itself is all a draw here needs.
pub struct ImageView {
    pub image: *mut Image,
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCreateImageView(
    _d: vk::Device, info: *const vk::ImageViewCreateInfo<'_>, _: *const Callbacks,
    out: *mut vk::ImageView,
) -> vk::Result {
    let image = unsafe { (*info).image.as_raw_ptr() };
    unsafe { *out = handle(ImageView { image }) };
    vk::Result::SUCCESS
}

trait RawPtr {
    fn as_raw_ptr(self) -> *mut Image;
}

impl RawPtr for vk::Image {
    fn as_raw_ptr(self) -> *mut Image {
        vk::Handle::as_raw(self) as *mut Image
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkDestroyImageView(_d: vk::Device, v: vk::ImageView, _: *const Callbacks) {
    unsafe { release::<_, ImageView>(v) };
}
