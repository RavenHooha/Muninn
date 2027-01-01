//! Surfaces and swapchains: a window's images, from the kernel.
//!
//! A swapchain is the window's own - the kernel carved its images at boot
//! beside the surface the desktop's compositor copies a pane from, and
//! mapped them into this program's channel on request. Acquire asks the
//! kernel for an image neither shown nor being copied; present hands one
//! over with the fence of the last submission, FIFO or mailbox.

use crate::device::{device, queue_device, Fence};
use crate::image::Image;
use crate::instance::Callbacks;
use crate::{enumerate, handle, log, lost, muninn_gpu, object, op, release, REFUSED};
use alloc::vec::Vec;
use ash::vk;

#[link(name = "user32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetClientRect(window: isize, rect: *mut [i32; 4]) -> i32;
    /// The kernel's number for a window, given it now if it had none.
    fn muninn_glass(window: isize) -> u64;
    /// Whether what is presented on a window is blended by its own alpha.
    fn muninn_window_alpha(window: isize, counts: i32);
}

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

/// The window's client area: what a Win32 surface's extent always is.
/// None when user32 does not know the window - which is a lost surface,
/// not a 1x1 one. This once turned a failed or empty answer into 1x1
/// with `max(1)`, and a swapchain of one pixel looked like a working one.
fn extent(hwnd: isize) -> Option<vk::Extent2D> {
    let mut r = [0i32; 4];
    if unsafe { GetClientRect(hwnd, &mut r) } == 0 {
        return None;
    }
    Some(vk::Extent2D { width: (r[2] - r[0]).max(0) as u32, height: (r[3] - r[1]).max(0) as u32 })
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkGetPhysicalDeviceSurfaceCapabilitiesKHR(
    _p: vk::PhysicalDevice, s: vk::SurfaceKHR, out: *mut vk::SurfaceCapabilitiesKHR,
) -> vk::Result {
    let Some(surface) = (unsafe { object::<_, Surface>(s) }) else {
        return vk::Result::ERROR_SURFACE_LOST_KHR;
    };
    let Some(e) = extent(surface.hwnd) else {
        return vk::Result::ERROR_SURFACE_LOST_KHR;
    };
    unsafe {
        *out = vk::SurfaceCapabilitiesKHR {
            min_image_count: 3,
            max_image_count: 3,
            current_extent: e,
            min_image_extent: e,
            max_image_extent: e,
            max_image_array_layers: 1,
            supported_transforms: vk::SurfaceTransformFlagsKHR::IDENTITY,
            current_transform: vk::SurfaceTransformFlagsKHR::IDENTITY,
            // What NVIDIA's driver for Windows says of a Win32 surface
            // on this card, asked of it with a window nobody sees: the
            // image laid down whole, or blended by its own alpha with
            // its colours multiplied by it already. The second is done:
            // the desktop blends the window's pane so.
            supported_composite_alpha: vk::CompositeAlphaFlagsKHR::OPAQUE
                | vk::CompositeAlphaFlagsKHR::PRE_MULTIPLIED,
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

pub struct Swapchain {
    window: u64,
    /// The window as user32 names it, and the size the images were made
    /// at: a window that has since been made another size no longer
    /// matches its swapchain, and acquire and present say so.
    hwnd: isize,
    extent: vk::Extent2D,
    fifo: bool,
    images: Vec<vk::Image>,
}

/// Whether a swapchain still matches its window. On Windows a Win32
/// surface's extent is the window's client area, and a swapchain made at
/// another size is out of date: acquire and present return
/// VK_ERROR_OUT_OF_DATE_KHR and the program makes a new one at the new
/// size - DXVK does exactly that. Without this a window made larger after
/// its swapchain went on showing the old, smaller images in its corner.
fn out_of_date(sc: &Swapchain) -> bool {
    match extent(sc.hwnd) {
        Some(e) => e.width != sc.extent.width || e.height != sc.extent.height,
        None => true,
    }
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
    let window = unsafe { muninn_glass(surface.hwnd) };
    let mut shape = [0u32; 8];
    if unsafe { muninn_gpu(op::MAP_WINDOW, window, shape.as_mut_ptr() as u64) } == REFUSED {
        log!("vulkan: the window has no surface to present to - not on the desktop");
        return vk::Result::ERROR_SURFACE_LOST_KHR;
    }
    let image0 = shape[0] as u64 | (shape[1] as u64) << 32;
    let (pitch, width, height, count) = (shape[2], shape[3], shape[4], shape[5]);
    let stride = shape[6] as u64 | (shape[7] as u64) << 32;
    let mut images = Vec::new();
    for j in 0..count as u64 {
        // B8G8R8A8_UNORM is in the format table: this cannot be refused.
        let Some(image) = Image::linear(image0 + j * stride, pitch, width, height, vk::Format::B8G8R8A8_UNORM)
        else {
            return vk::Result::ERROR_INITIALIZATION_FAILED;
        };
        images.push(handle(image));
    }
    let fifo = info.present_mode != vk::PresentModeKHR::MAILBOX;
    // The window is blended by what its newest swapchain asked. One that
    // asked for nothing is laid down whole, unless the window itself was
    // made see-through some other way, which is user32's to know.
    let blended = info.composite_alpha == vk::CompositeAlphaFlagsKHR::PRE_MULTIPLIED;
    unsafe { muninn_window_alpha(surface.hwnd, blended as i32) };
    log!("vulkan: a swapchain of {} images, {}x{}, {}{}", count, width, height,
         if fifo { "FIFO" } else { "mailbox" },
         if blended { ", blended by its own alpha" } else { "" });
    crate::capture::swapchain_made(width);
    let extent = vk::Extent2D { width, height };
    unsafe { *out = handle(Swapchain { window, hwnd: surface.hwnd, extent, fifo, images }) };
    vk::Result::SUCCESS
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkDestroySwapchainKHR(_d: vk::Device, s: vk::SwapchainKHR, _: *const Callbacks) {
    unsafe {
        if let Some(sc) = object::<_, Swapchain>(s) {
            // Each image as vkDestroyImage takes one: a shadow it was
            // drawn through goes with it.
            for image in sc.images.drain(..) {
                crate::image::vkDestroyImage(_d, image, core::ptr::null());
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
    if out_of_date(sc) {
        return vk::Result::ERROR_OUT_OF_DATE_KHR;
    }
    let ms = if timeout == u64::MAX { 1000 } else { (timeout / 1_000_000).max(1) };
    let j = unsafe { muninn_gpu(op::ACQUIRE, sc.window, ms) };
    if j == REFUSED {
        if lost() {
            return vk::Result::ERROR_DEVICE_LOST;
        }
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
            Some(sc) if out_of_date(sc) => vk::Result::ERROR_OUT_OF_DATE_KHR,
            Some(sc) => {
                // The frame capture's count, and its frame read back
                // while the image is still the program's.
                crate::profile::presented(sc.extent.width);
                if let Some(&img) = sc.images.get(image as usize) {
                    crate::capture::presenting(dev, vk::Handle::as_raw(img) as *mut Image, sc.extent.width);
                }
                // The fence of the last submission: the kernel shows the
                // image once it passes, and returns now - the next frame
                // is recorded while the card draws this one.
                let packed = (dev.last as u64) << 32 | if sc.fifo { 0 } else { 0x100 } | image;
                if unsafe { muninn_gpu(op::PRESENT, sc.window, packed) } == REFUSED {
                    if lost() { vk::Result::ERROR_DEVICE_LOST } else { vk::Result::ERROR_OUT_OF_DATE_KHR }
                } else {
                    // Behind the frame, so it is no later for this.
                    crate::clock::presented(dev);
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
