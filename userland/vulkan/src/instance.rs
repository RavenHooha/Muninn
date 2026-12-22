//! The instance and the one physical device: what the card says it is.

use crate::{enumerate, handle, log, name, release};
use ash::vk;
use core::ffi::c_char;

pub struct Instance;

/// The card. One, so a static: a physical device lives as long as the
/// instance and nothing is ever made of it.
pub struct Physical;
static PHYSICAL: Physical = Physical;

pub(crate) fn physical() -> vk::PhysicalDevice {
    vk::Handle::from_raw(&PHYSICAL as *const Physical as u64)
}

/// Vulkan 1.3: dynamic rendering is core, which is how a program draws
/// here without render pass objects.
pub(crate) const API: u32 = vk::make_api_version(0, 1, 3, 0);

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCreateInstance(
    info: *const vk::InstanceCreateInfo<'_>, _: *const Callbacks,
    out: *mut vk::Instance,
) -> vk::Result {
    if info.is_null() || out.is_null() {
        return vk::Result::ERROR_INITIALIZATION_FAILED;
    }
    unsafe { *out = handle(Instance) };
    log!("vulkan: an instance - Muninn's driver, Vulkan 1.3, shaders by its own compiler");
    vk::Result::SUCCESS
}

/// The allocation callbacks every create takes, never used: the driver's
/// memory is its own heap's.
pub type Callbacks = vk::AllocationCallbacks<'static>;

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkDestroyInstance(instance: vk::Instance, _: *const Callbacks) {
    unsafe { release::<_, Instance>(instance) };
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkEnumerateInstanceVersion(out: *mut u32) -> vk::Result {
    unsafe { *out = API };
    vk::Result::SUCCESS
}

fn extension(text: &[u8], version: u32) -> vk::ExtensionProperties {
    vk::ExtensionProperties { extension_name: name(text), spec_version: version }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkEnumerateInstanceExtensionProperties(
    _layer: *const c_char, count: *mut u32, out: *mut vk::ExtensionProperties,
) -> vk::Result {
    let list = [extension(b"VK_KHR_surface", 25), extension(b"VK_KHR_win32_surface", 6),
                extension(b"VK_KHR_get_physical_device_properties2", 2)];
    unsafe { enumerate(&list, count, out) }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkEnumerateInstanceLayerProperties(
    count: *mut u32, out: *mut vk::LayerProperties,
) -> vk::Result {
    unsafe { enumerate::<vk::LayerProperties>(&[], count, out) }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkEnumeratePhysicalDevices(
    _instance: vk::Instance, count: *mut u32, out: *mut vk::PhysicalDevice,
) -> vk::Result {
    unsafe { enumerate(&[physical()], count, out) }
}

fn properties() -> vk::PhysicalDeviceProperties {
    let mut limits = vk::PhysicalDeviceLimits::default();
    limits.max_image_dimension2_d = 16384;
    limits.max_viewports = 16;
    limits.max_viewport_dimensions = [16384, 16384];
    limits.viewport_bounds_range = [-32768.0, 32767.0];
    limits.max_framebuffer_width = 16384;
    limits.max_framebuffer_height = 16384;
    limits.max_framebuffer_layers = 1;
    limits.max_color_attachments = 1;
    limits.max_vertex_input_attributes = 16;
    limits.max_vertex_input_bindings = 1;
    limits.max_vertex_input_attribute_offset = 2047;
    limits.max_vertex_input_binding_stride = 2048;
    limits.max_memory_allocation_count = 4096;
    limits.max_bound_descriptor_sets = 4;
    limits.max_push_constants_size = 256;
    limits.min_memory_map_alignment = 4096;
    limits.non_coherent_atom_size = 64;
    limits.buffer_image_granularity = 4096;
    limits.optimal_buffer_copy_offset_alignment = 256;
    limits.optimal_buffer_copy_row_pitch_alignment = 256;
    limits.min_uniform_buffer_offset_alignment = 256;
    limits.min_storage_buffer_offset_alignment = 16;
    limits.timestamp_period = 1.0;
    limits.framebuffer_color_sample_counts = vk::SampleCountFlags::TYPE_1;
    limits.sampled_image_color_sample_counts = vk::SampleCountFlags::TYPE_1;
    vk::PhysicalDeviceProperties {
        api_version: API,
        driver_version: vk::make_api_version(0, 0, 1, 0),
        vendor_id: 0x10de,
        device_id: 0x2520,
        device_type: vk::PhysicalDeviceType::DISCRETE_GPU,
        device_name: name(b"NVIDIA GA106 (Muninn)"),
        limits,
        ..Default::default()
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkGetPhysicalDeviceProperties(
    _p: vk::PhysicalDevice, out: *mut vk::PhysicalDeviceProperties,
) {
    unsafe { *out = properties() };
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkGetPhysicalDeviceProperties2(
    _p: vk::PhysicalDevice, out: *mut vk::PhysicalDeviceProperties2<'_>,
) {
    unsafe { (*out).properties = properties() };
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkGetPhysicalDeviceFeatures(
    _p: vk::PhysicalDevice, out: *mut vk::PhysicalDeviceFeatures,
) {
    unsafe { *out = vk::PhysicalDeviceFeatures::default() };
}

/// The features chain: everything off except dynamic rendering, which
/// is how drawing works here.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkGetPhysicalDeviceFeatures2(
    _p: vk::PhysicalDevice, out: *mut vk::PhysicalDeviceFeatures2<'_>,
) {
    unsafe {
        (*out).features = vk::PhysicalDeviceFeatures::default();
        let mut next = (*out).p_next as *mut vk::BaseOutStructure<'_>;
        while !next.is_null() {
            if (*next).s_type == vk::StructureType::PHYSICAL_DEVICE_VULKAN_1_3_FEATURES {
                (*(next as *mut vk::PhysicalDeviceVulkan13Features<'_>)).dynamic_rendering = vk::TRUE;
            } else if (*next).s_type == vk::StructureType::PHYSICAL_DEVICE_DYNAMIC_RENDERING_FEATURES {
                (*(next as *mut vk::PhysicalDeviceDynamicRenderingFeatures<'_>)).dynamic_rendering = vk::TRUE;
            }
            next = (*next).p_next;
        }
    }
}

fn family() -> vk::QueueFamilyProperties {
    vk::QueueFamilyProperties {
        queue_flags: vk::QueueFlags::GRAPHICS | vk::QueueFlags::COMPUTE | vk::QueueFlags::TRANSFER,
        queue_count: 1,
        timestamp_valid_bits: 0,
        min_image_transfer_granularity: vk::Extent3D { width: 1, height: 1, depth: 1 },
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkGetPhysicalDeviceQueueFamilyProperties(
    _p: vk::PhysicalDevice, count: *mut u32, out: *mut vk::QueueFamilyProperties,
) {
    let _ = unsafe { enumerate(&[family()], count, out) };
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkGetPhysicalDeviceQueueFamilyProperties2(
    _p: vk::PhysicalDevice, count: *mut u32, out: *mut vk::QueueFamilyProperties2<'_>,
) {
    unsafe {
        if out.is_null() {
            *count = 1;
        } else if *count >= 1 {
            (*out).queue_family_properties = family();
            *count = 1;
        }
    }
}

/// One heap, one type: memory both the program and the card see. It is
/// system memory today; when buffers move into the card's own, a second
/// type joins this one and nothing a program wrote has to change.
fn memory() -> vk::PhysicalDeviceMemoryProperties {
    let mut m = vk::PhysicalDeviceMemoryProperties {
        memory_type_count: 1,
        memory_heap_count: 1,
        ..Default::default()
    };
    m.memory_types[0] = vk::MemoryType {
        property_flags: vk::MemoryPropertyFlags::DEVICE_LOCAL
            | vk::MemoryPropertyFlags::HOST_VISIBLE
            | vk::MemoryPropertyFlags::HOST_COHERENT,
        heap_index: 0,
    };
    m.memory_heaps[0] = vk::MemoryHeap {
        size: 1 << 30,
        flags: vk::MemoryHeapFlags::DEVICE_LOCAL,
    };
    m
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkGetPhysicalDeviceMemoryProperties(
    _p: vk::PhysicalDevice, out: *mut vk::PhysicalDeviceMemoryProperties,
) {
    unsafe { *out = memory() };
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkGetPhysicalDeviceMemoryProperties2(
    _p: vk::PhysicalDevice, out: *mut vk::PhysicalDeviceMemoryProperties2<'_>,
) {
    unsafe { (*out).memory_properties = memory() };
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkGetPhysicalDeviceFormatProperties(
    _p: vk::PhysicalDevice, format: vk::Format, out: *mut vk::FormatProperties,
) {
    let colour = vk::FormatFeatureFlags::COLOR_ATTACHMENT | vk::FormatFeatureFlags::TRANSFER_DST
        | vk::FormatFeatureFlags::TRANSFER_SRC | vk::FormatFeatureFlags::SAMPLED_IMAGE
        | vk::FormatFeatureFlags::SAMPLED_IMAGE_FILTER_LINEAR;
    let sampled = vk::FormatFeatureFlags::TRANSFER_DST | vk::FormatFeatureFlags::TRANSFER_SRC
        | vk::FormatFeatureFlags::SAMPLED_IMAGE | vk::FormatFeatureFlags::SAMPLED_IMAGE_FILTER_LINEAR;
    let vertex = vk::FormatFeatureFlags::VERTEX_BUFFER;
    let p = match format {
        vk::Format::B8G8R8A8_UNORM => vk::FormatProperties {
            linear_tiling_features: colour, optimal_tiling_features: colour,
            buffer_features: vk::FormatFeatureFlags::empty(),
        },
        vk::Format::R8G8B8A8_UNORM => vk::FormatProperties {
            linear_tiling_features: sampled, optimal_tiling_features: sampled,
            buffer_features: vertex,
        },
        vk::Format::R32G32B32_SFLOAT | vk::Format::R32G32_SFLOAT
        | vk::Format::R32G32B32A32_SFLOAT | vk::Format::R32_SFLOAT => vk::FormatProperties {
            buffer_features: vertex, ..Default::default()
        },
        _ => vk::FormatProperties::default(),
    };
    unsafe { *out = p };
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkEnumerateDeviceExtensionProperties(
    _p: vk::PhysicalDevice, _layer: *const c_char, count: *mut u32,
    out: *mut vk::ExtensionProperties,
) -> vk::Result {
    unsafe { enumerate(&[extension(b"VK_KHR_swapchain", 70)], count, out) }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkEnumerateDeviceLayerProperties(
    _p: vk::PhysicalDevice, count: *mut u32, out: *mut vk::LayerProperties,
) -> vk::Result {
    unsafe { enumerate::<vk::LayerProperties>(&[], count, out) }
}
