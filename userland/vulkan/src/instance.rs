//! The instance and the one physical device: what the card says it is.

use crate::{enumerate, format, handle, log, name, release};
use nvpush::gpfifo::draw;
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
    // None where there is no card to drive: in QEMU, or with the card
    // given to something else.
    if unsafe { crate::muninn_gpu(crate::op::CARD, 0, 0) } != 1 {
        return unsafe { enumerate(&[], count, out) };
    }
    unsafe { enumerate(&[physical()], count, out) }
}

/// The limits, each what the driver can meet today - not the card's,
/// where the driver does less. Descriptor counts follow from how sets
/// are held (`descriptor`): a set is one constant buffer of at most 64
/// KiB, four sets are bound (constant buffers 1 to 4), and uniform
/// buffers take constant buffers 5 to 15 - eleven, one short of the
/// twelve Vulkan's minimum asks, which DXVK reads and packs into.
fn limits() -> vk::PhysicalDeviceLimits {
    let mut l = vk::PhysicalDeviceLimits::default();
    l.max_image_dimension1_d = 16384;
    l.max_image_dimension2_d = 16384;
    l.max_image_dimension3_d = 2048;
    l.max_image_dimension_cube = 16384;
    l.max_image_array_layers = 2048;
    l.max_texel_buffer_elements = crate::image::MAX_TEXEL_ELEMENTS as u32;
    l.max_uniform_buffer_range = 65536;
    l.max_storage_buffer_range = u32::MAX;
    l.max_push_constants_size = 256;
    l.max_memory_allocation_count = 4096;
    l.max_sampler_allocation_count = crate::image::SAMPLER_ENTRIES - 1;
    l.buffer_image_granularity = 4096;
    l.max_bound_descriptor_sets = draw::SETS as u32;
    // A sampler or an image is a word of a set, so 16384 fit in one;
    // a buffer sixteen bytes, 4096. A uniform buffer is a constant
    // buffer of its own while the stage has one free (eleven of a draw,
    // three of a grid) and is read by address after that, so the set's
    // memory is the bound for it too.
    l.max_per_stage_descriptor_samplers = 16384;
    l.max_per_stage_descriptor_uniform_buffers = 4096;
    l.max_per_stage_descriptor_storage_buffers = 4096;
    l.max_per_stage_descriptor_sampled_images = 16384;
    l.max_per_stage_descriptor_storage_images = 4096;
    l.max_per_stage_descriptor_input_attachments = 0;
    l.max_per_stage_resources = 16384;
    l.max_descriptor_set_samplers = 16384;
    l.max_descriptor_set_uniform_buffers = 4096;
    // Every dynamic buffer takes one of the words of slot 0 a shader
    // reading it by address adds (draw::DYNAMIC_WORDS): half each, as
    // NVK splits its own.
    l.max_descriptor_set_uniform_buffers_dynamic = draw::DYNAMIC_WORDS as u32 / 2;
    l.max_descriptor_set_storage_buffers = 4096;
    l.max_descriptor_set_storage_buffers_dynamic = draw::DYNAMIC_WORDS as u32 / 2;
    l.max_descriptor_set_sampled_images = 16384;
    l.max_descriptor_set_storage_images = 4096;
    l.max_descriptor_set_input_attachments = 0;
    l.max_vertex_input_attributes = draw::ATTRIBUTES as u32;
    l.max_vertex_input_bindings = draw::STREAMS as u32;
    l.max_vertex_input_attribute_offset = 2047;
    l.max_vertex_input_binding_stride = 2048;
    l.max_vertex_output_components = 128;
    // Geometry shaders (shader's `compile`, GS lowering): NVK's limits,
    // which the compiler checks - invocations and output vertices - and
    // the attribute space the header's maps cover.
    l.max_geometry_shader_invocations = shader::compile::MAX_GEOMETRY_INVOCATIONS;
    l.max_geometry_input_components = 128;
    l.max_geometry_output_components = 128;
    l.max_geometry_output_vertices = shader::compile::MAX_GEOMETRY_VERTICES;
    l.max_geometry_total_output_components = 1024;
    l.max_fragment_input_components = 128;
    // Eight colour targets (SET_CT_SELECT's, NVK_MAX_RTS), and one of
    // them dual-source blended - location 0's second colour is target 1's
    // output (shader's `compile`, nvpush's `blend`).
    l.max_fragment_output_attachments = 8;
    l.max_fragment_dual_src_attachments = 1;
    // Storage buffers, storage images and texel buffers a pixel shader
    // writes, and its colour output: descriptors are words in memory,
    // so the descriptor limits are the bound.
    l.max_fragment_combined_output_resources = 4096;
    l.max_compute_shared_memory_size = 49152;
    l.max_compute_work_group_count = [65535; 3];
    l.max_compute_work_group_invocations = 1024;
    l.max_compute_work_group_size = [1024, 1024, 64];
    l.sub_pixel_precision_bits = 8;
    l.sub_texel_precision_bits = 8;
    l.mipmap_precision_bits = 8;
    l.max_draw_indexed_index_value = u32::MAX;
    // Indirect draws are copied into a fragment a batch at a time
    // (`cmd::draw_indirect`): no count is too many.
    l.max_draw_indirect_count = u32::MAX;
    l.max_sampler_lod_bias = 15.0;
    l.max_sampler_anisotropy = 16.0;
    l.max_viewports = 16;
    l.max_viewport_dimensions = [16384, 16384];
    l.viewport_bounds_range = [-32768.0, 32767.0];
    l.viewport_sub_pixel_bits = 8;
    l.min_memory_map_alignment = 4096;
    l.min_texel_buffer_offset_alignment = 16;
    l.min_uniform_buffer_offset_alignment = 256;
    l.min_storage_buffer_offset_alignment = 16;
    l.min_texel_offset = -8;
    l.max_texel_offset = 7;
    l.min_texel_gather_offset = -32;
    l.max_texel_gather_offset = 31;
    l.min_interpolation_offset = -0.5;
    l.max_interpolation_offset = 0.4375;
    l.sub_pixel_interpolation_offset_bits = 4;
    l.max_framebuffer_width = 16384;
    l.max_framebuffer_height = 16384;
    // A layered pass binds its colour and depth targets with a third
    // dimension of up to the image's layers (`cmd::pass_targets`); NVK
    // reports 2048, as many as an image may have here.
    l.max_framebuffer_layers = 2048;
    // One sample and four: what `format::sample_counts` lets an image be
    // made with, a pass draw into (`cmd`) and a shader fetch a sample of
    // (the compiler's TLD.MS). Two and eight have layouts on the card
    // that nothing here makes. A pass with no attachment at all draws
    // nothing here, and no multisampled image is a storage image.
    let samples = vk::SampleCountFlags::TYPE_1 | vk::SampleCountFlags::TYPE_4;
    l.framebuffer_color_sample_counts = samples;
    l.framebuffer_depth_sample_counts = samples;
    l.framebuffer_stencil_sample_counts = samples;
    l.framebuffer_no_attachments_sample_counts = vk::SampleCountFlags::TYPE_1;
    l.max_color_attachments = 8;
    l.sampled_image_color_sample_counts = samples;
    l.sampled_image_integer_sample_counts = samples;
    l.sampled_image_depth_sample_counts = samples;
    l.sampled_image_stencil_sample_counts = samples;
    l.storage_image_sample_counts = vk::SampleCountFlags::TYPE_1;
    l.max_sample_mask_words = 1;
    // Timestamps are the 3D engine's four-word release, which carries
    // the GPU's clock in nanoseconds; written on the one queue for
    // graphics and compute work alike.
    l.timestamp_compute_and_graphics = vk::TRUE;
    l.timestamp_period = 1.0;
    l.max_clip_distances = 8;
    l.max_cull_distances = 8;
    l.max_combined_clip_and_cull_distances = 8;
    l.discrete_queue_priorities = 2;
    l.point_size_range = [1.0, 1.0];
    l.line_width_range = [1.0, 1.0];
    l.point_size_granularity = 0.0;
    l.line_width_granularity = 0.0;
    l.strict_lines = vk::FALSE;
    // Every draw sets them: Vulkan's standard locations for one sample
    // and for four (nvpush's `blend::sample_positions`).
    l.standard_sample_locations = vk::TRUE;
    l.optimal_buffer_copy_offset_alignment = 256;
    l.optimal_buffer_copy_row_pitch_alignment = 256;
    l.non_coherent_atom_size = 64;
    l
}

fn properties() -> vk::PhysicalDeviceProperties {
    vk::PhysicalDeviceProperties {
        api_version: API,
        driver_version: vk::make_api_version(0, 0, 1, 0),
        vendor_id: 0x10de,
        device_id: 0x2520,
        device_type: vk::PhysicalDeviceType::DISCRETE_GPU,
        device_name: name(b"NVIDIA GA106 (Muninn)"),
        pipeline_cache_uuid: *b"Muninn-vk-0.1.0\0",
        limits: limits(),
        ..Default::default()
    }
}

/// The driver's identity for Vulkan 1.2. DXVK keys its workarounds on
/// the driver ID: NVIDIA's own and NVK's switch on paths this driver
/// does not have (descriptor heaps and buffers among them), so the ID
/// is one DXVK has no case for - CoreAVI's, a safety-critical embedded
/// driver that will never be a DXVK target. The name says what it is.
pub(crate) const DRIVER_ID: vk::DriverId = vk::DriverId::COREAVI_PROPRIETARY;

/// Writes `value` over the structure at `at`, keeping its place in the
/// chain.
unsafe fn fill<T: Copy>(at: *mut vk::BaseOutStructure<'_>, value: T) {
    unsafe {
        let next = (*at).p_next;
        *(at as *mut T) = value;
        (*at).p_next = next;
    }
}

/// Every structure of a properties chain the driver knows, filled; the
/// rest left as they were.
unsafe fn fill_properties(mut next: *mut vk::BaseOutStructure<'_>) {
    use vk::StructureType as S;
    unsafe {
        while !next.is_null() {
            match (*next).s_type {
                S::PHYSICAL_DEVICE_VULKAN_1_1_PROPERTIES => fill(next, vk::PhysicalDeviceVulkan11Properties {
                    device_uuid: *b"Muninn-GA106-gpu",
                    driver_uuid: *b"Muninn-vulkan-01",
                    device_luid_valid: vk::FALSE,
                    subgroup_size: 32,
                    // Subgroup operations are not compiled: a shader that
                    // uses one is refused by the compiler, by name.
                    subgroup_supported_stages: vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT,
                    subgroup_supported_operations: vk::SubgroupFeatureFlags::BASIC,
                    point_clipping_behavior: vk::PointClippingBehavior::ALL_CLIP_PLANES,
                    max_multiview_view_count: 1,
                    max_multiview_instance_index: 0,
                    max_per_set_descriptors: 16384,
                    max_memory_allocation_size: heap_bytes(),
                    ..Default::default()
                }),
                S::PHYSICAL_DEVICE_VULKAN_1_2_PROPERTIES => fill(next, vk::PhysicalDeviceVulkan12Properties {
                    driver_id: DRIVER_ID,
                    driver_name: name(b"Muninn"),
                    driver_info: name(b"Muninn's own Vulkan driver and shader compiler"),
                    conformance_version: vk::ConformanceVersion { major: 0, minor: 0, subminor: 0, patch: 0 },
                    // Float controls: rounding is to nearest even, the
                    // hardware's default and the compiler's only mode;
                    // signed zeros, infinities and NaNs are kept when a
                    // shader asks (the compiler's `exact`). Denormals are
                    // left to the hardware, so neither is promised.
                    denorm_behavior_independence: vk::ShaderFloatControlsIndependence::ALL,
                    rounding_mode_independence: vk::ShaderFloatControlsIndependence::ALL,
                    shader_signed_zero_inf_nan_preserve_float32: vk::TRUE,
                    shader_rounding_mode_rte_float32: vk::TRUE,
                    max_update_after_bind_descriptors_in_all_pools: 1 << 20,
                    robust_buffer_access_update_after_bind: vk::TRUE,
                    max_per_stage_descriptor_update_after_bind_samplers: 16384,
                    max_per_stage_descriptor_update_after_bind_uniform_buffers: 4096,
                    max_per_stage_descriptor_update_after_bind_storage_buffers: 4096,
                    max_per_stage_descriptor_update_after_bind_sampled_images: 16384,
                    max_per_stage_descriptor_update_after_bind_storage_images: 4096,
                    max_per_stage_update_after_bind_resources: 16384,
                    max_descriptor_set_update_after_bind_samplers: 16384,
                    max_descriptor_set_update_after_bind_uniform_buffers: 4096,
                    max_descriptor_set_update_after_bind_uniform_buffers_dynamic: draw::DYNAMIC_WORDS as u32 / 2,
                    max_descriptor_set_update_after_bind_storage_buffers: 4096,
                    max_descriptor_set_update_after_bind_storage_buffers_dynamic: draw::DYNAMIC_WORDS as u32 / 2,
                    max_descriptor_set_update_after_bind_sampled_images: 16384,
                    max_descriptor_set_update_after_bind_storage_images: 4096,
                    // A depth or stencil attachment of four samples is
                    // resolved as sample zero, by the copy engine, either
                    // aspect alone or both (cmd's `resolve`); no other
                    // mode is done. (Colour resolves as its mean or as
                    // sample zero; no property reports those.)
                    supported_depth_resolve_modes: vk::ResolveModeFlags::SAMPLE_ZERO,
                    supported_stencil_resolve_modes: vk::ResolveModeFlags::SAMPLE_ZERO,
                    independent_resolve_none: vk::TRUE,
                    independent_resolve: vk::TRUE,
                    max_timeline_semaphore_value_difference: u64::MAX >> 1,
                    framebuffer_integer_color_sample_counts: vk::SampleCountFlags::TYPE_1
                        | vk::SampleCountFlags::TYPE_4,
                    ..Default::default()
                }),
                S::PHYSICAL_DEVICE_VULKAN_1_3_PROPERTIES => fill(next, vk::PhysicalDeviceVulkan13Properties {
                    min_subgroup_size: 32,
                    max_subgroup_size: 32,
                    max_compute_workgroup_subgroups: 32,
                    required_subgroup_size_stages: vk::ShaderStageFlags::COMPUTE,
                    max_inline_uniform_block_size: 256,
                    max_per_stage_descriptor_inline_uniform_blocks: 4,
                    max_per_stage_descriptor_update_after_bind_inline_uniform_blocks: 4,
                    max_descriptor_set_inline_uniform_blocks: 4,
                    max_descriptor_set_update_after_bind_inline_uniform_blocks: 4,
                    max_inline_uniform_total_size: 1024,
                    storage_texel_buffer_offset_alignment_bytes: 16,
                    storage_texel_buffer_offset_single_texel_alignment: vk::TRUE,
                    uniform_texel_buffer_offset_alignment_bytes: 16,
                    uniform_texel_buffer_offset_single_texel_alignment: vk::TRUE,
                    max_buffer_size: heap_bytes(),
                    ..Default::default()
                }),
                S::PHYSICAL_DEVICE_DRIVER_PROPERTIES => fill(next, vk::PhysicalDeviceDriverProperties {
                    driver_id: DRIVER_ID,
                    driver_name: name(b"Muninn"),
                    driver_info: name(b"Muninn's own Vulkan driver and shader compiler"),
                    ..Default::default()
                }),
                S::PHYSICAL_DEVICE_ROBUSTNESS_2_PROPERTIES_EXT => fill(next, vk::PhysicalDeviceRobustness2PropertiesEXT {
                    // Constant buffers are bound in 256-byte steps; the
                    // bound size is what out-of-range reads are checked
                    // against.
                    robust_storage_buffer_access_size_alignment: 4,
                    robust_uniform_buffer_access_size_alignment: 256,
                    ..Default::default()
                }),
                S::PHYSICAL_DEVICE_MAINTENANCE_5_PROPERTIES_KHR => fill(next, vk::PhysicalDeviceMaintenance5PropertiesKHR {
                    early_fragment_multisample_coverage_after_sample_counting: vk::TRUE,
                    early_fragment_sample_mask_test_before_sample_counting: vk::TRUE,
                    depth_stencil_swizzle_one_support: vk::TRUE,
                    polygon_mode_point_size: vk::TRUE,
                    non_strict_single_pixel_wide_lines_use_parallelogram: vk::FALSE,
                    non_strict_wide_lines_use_parallelogram: vk::FALSE,
                    ..Default::default()
                }),
                S::PHYSICAL_DEVICE_MAINTENANCE_6_PROPERTIES_KHR => fill(next, vk::PhysicalDeviceMaintenance6PropertiesKHR {
                    block_texel_view_compatible_multiple_layers: vk::FALSE,
                    max_combined_image_sampler_descriptor_count: 1,
                    fragment_shading_rate_clamp_combiner_inputs: vk::FALSE,
                    ..Default::default()
                }),
                _ => {}
            }
            next = (*next).p_next;
        }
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
    unsafe {
        (*out).properties = properties();
        fill_properties((*out).p_next as *mut vk::BaseOutStructure<'_>);
    }
}

/// The Vulkan 1.0 features: what DXVK requires, every one. Each is
/// either done, or a shader or command that needs it is refused loudly -
/// by the compiler, by pipeline or image creation, or by the stub that
/// stops the program and names what it called (see `lib.rs`) - so a
/// program never draws wrongly in silence. Reported but not done yet:
///
/// - fillModeNonSolid: a pipeline asking says so.
/// - tessellationShader: such a pipeline is refused. geometryShader is
///   done (`pipeline`, the compiler's GS lowering) but for vertex streams
///   past 0, which need transform feedback, and clip and cull distances
///   in gl_PerVertex, which the compiler refuses by name.
/// - multiViewport: viewports and scissors past the first are refused
///   with a line in the log.
/// - shaderClipDistance, shaderCullDistance, shaderImageGatherExtended,
///   shaderInt64: the compiler refuses a shader using them, by name.
///
/// Done, and no longer on this list: independentBlend, dualSrcBlend and
/// logicOp (`pipeline::blend_state`, nvpush's `blend`: every factor and
/// op per attachment, location 0's second colour as SRC1, the logic op
/// with blending off as Vulkan says - and not applied to float or sRGB
/// attachments by the hardware, as NVK, which reports it, relies on);
/// multiDrawIndirect and
/// drawIndirectFirstInstance (`cmd::draw_indirect`), occlusionQueryPrecise
/// (occlusion queries count every sample that passes, precise or not -
/// `query`); imageCubeArray, textureCompressionBC
/// and samplerAnisotropy (`image`, `format`, nvpush's `image` and `tex`);
/// fragmentStoresAndAtomics (storage buffers, storage images and texel
/// buffers written from a pixel shader); shaderStorageImageReadWithoutFormat
/// and shaderStorageImageWriteWithoutFormat - the surface instructions
/// convert by the view's texture header, so a shader needs no format
/// (NVK on Maxwell and later, likewise); sampleRateShading - a pixel
/// shader runs once for each sample when it reads which sample it is or
/// where (SampleId, SamplePosition) or has an input interpolated at the
/// sample, and as often as minSampleShading asks when a pipeline enables
/// sample shading (`pipeline::create_one`, the compiler's
/// `compile/sample.rs`, nvpush's `blend`), with the sample mask read and
/// written and the interpolation functions.
///
/// robustBufferAccess is the hardware's: constant buffers and vertex
/// streams are bound with their sizes and read zeros past them.
fn features() -> vk::PhysicalDeviceFeatures {
    let t = vk::TRUE;
    vk::PhysicalDeviceFeatures {
        robust_buffer_access: t,
        full_draw_index_uint32: t,
        image_cube_array: t,
        independent_blend: t,
        logic_op: t,
        geometry_shader: t,
        tessellation_shader: t,
        sample_rate_shading: t,
        dual_src_blend: t,
        multi_draw_indirect: t,
        draw_indirect_first_instance: t,
        depth_clamp: t,
        depth_bias_clamp: t,
        fill_mode_non_solid: t,
        multi_viewport: t,
        sampler_anisotropy: t,
        texture_compression_bc: t,
        occlusion_query_precise: t,
        fragment_stores_and_atomics: t,
        shader_storage_image_read_without_format: t,
        shader_storage_image_write_without_format: t,
        shader_image_gather_extended: t,
        shader_sampled_image_array_dynamic_indexing: t,
        shader_clip_distance: t,
        shader_cull_distance: t,
        shader_int64: t,
        shader_int16: t,
        ..Default::default()
    }
}

/// The feature chain. Vulkan 1.1 to 1.3, as DXVK requires them; done
/// unless noted:
///
/// - shaderDrawParameters, storageBuffer16BitAccess,
///   storageBuffer8BitAccess, shaderInt8, inlineUniformBlock: a shader
///   using them is refused by the compiler (or, for an inline uniform
///   block, by the layout lacking the binding it reads).
/// - computeFullSubgroups, subgroupSizeControl,
///   shaderZeroInitializeWorkgroupMemory: compute pipelines are a stub
///   that stops the program.
/// - hostQueryReset is done (`query::vkResetQueryPool`); timeline
///   semaphores and synchronization 2's events and barriers too.
/// - pipelineStatisticsQuery is not advertised: the statistics are
///   counted (`query`), but an indirect dispatch's compute invocations
///   are not. DXVK makes such pools for Direct3D whatever it says.
/// - bufferDeviceAddress: the address is the buffer's card address;
///   a shader reading through one is refused by the compiler.
///
/// Descriptor indexing is the way sets are held: a descriptor is words
/// in memory the card reads when it draws, so a set partially bound reads
/// the null descriptor (zeros, see `image::NULL`), and one updated after
/// binding is read as updated - for every kind but uniform buffers,
/// which are bound when the set is, so update-after-bind is refused for
/// them (`descriptor`).
unsafe fn fill_features(mut next: *mut vk::BaseOutStructure<'_>) {
    use vk::StructureType as S;
    let t = vk::TRUE;
    unsafe {
        while !next.is_null() {
            match (*next).s_type {
                S::PHYSICAL_DEVICE_VULKAN_1_1_FEATURES => fill(next, vk::PhysicalDeviceVulkan11Features {
                    storage_buffer16_bit_access: t,
                    shader_draw_parameters: t,
                    ..Default::default()
                }),
                S::PHYSICAL_DEVICE_VULKAN_1_2_FEATURES => fill(next, vk::PhysicalDeviceVulkan12Features {
                    sampler_mirror_clamp_to_edge: t,
                    storage_buffer8_bit_access: t,
                    shader_int8: t,
                    descriptor_indexing: t,
                    shader_sampled_image_array_non_uniform_indexing: vk::FALSE,
                    descriptor_binding_sampled_image_update_after_bind: t,
                    descriptor_binding_update_unused_while_pending: t,
                    descriptor_binding_partially_bound: t,
                    runtime_descriptor_array: t,
                    scalar_block_layout: t,
                    uniform_buffer_standard_layout: t,
                    host_query_reset: t,
                    timeline_semaphore: t,
                    buffer_device_address: t,
                    vulkan_memory_model: t,
                    // The layer written by a vertex shader (compiled to
                    // RT_ARRAY_INDEX, the draw's SET_RT_LAYER taking it
                    // from the shader, `cmd::pass_targets` binding every
                    // layer), and the viewport (VIEWPORT_INDEX, every one
                    // of the sixteen viewports and scissors programmed).
                    // DXVK needs both for D3D11's
                    // VPAndRTArrayIndexFromAnyShaderFeedingRasterizer;
                    // without it HDRP has no volumetric fog, and said so
                    // in its log every frame, a stack trace a line
                    // (2026-12-27).
                    shader_output_viewport_index: t,
                    shader_output_layer: t,
                    ..Default::default()
                }),
                S::PHYSICAL_DEVICE_VULKAN_1_3_FEATURES => fill(next, vk::PhysicalDeviceVulkan13Features {
                    inline_uniform_block: t,
                    subgroup_size_control: t,
                    compute_full_subgroups: t,
                    synchronization2: t,
                    shader_zero_initialize_workgroup_memory: t,
                    dynamic_rendering: t,
                    shader_demote_to_helper_invocation: t,
                    maintenance4: t,
                    ..Default::default()
                }),
                S::PHYSICAL_DEVICE_DYNAMIC_RENDERING_FEATURES => fill(next, vk::PhysicalDeviceDynamicRenderingFeatures {
                    dynamic_rendering: t, ..Default::default()
                }),
                S::PHYSICAL_DEVICE_TIMELINE_SEMAPHORE_FEATURES => fill(next, vk::PhysicalDeviceTimelineSemaphoreFeatures {
                    timeline_semaphore: t, ..Default::default()
                }),
                S::PHYSICAL_DEVICE_SYNCHRONIZATION_2_FEATURES => fill(next, vk::PhysicalDeviceSynchronization2Features {
                    synchronization2: t, ..Default::default()
                }),
                // Depth clip: the geometry clipper's Z clip, on or off
                // per pipeline (`depth::clip_control`).
                S::PHYSICAL_DEVICE_DEPTH_CLIP_ENABLE_FEATURES_EXT => fill(next, vk::PhysicalDeviceDepthClipEnableFeaturesEXT {
                    depth_clip_enable: t, ..Default::default()
                }),
                // Robustness 2: constant buffers and streams are bound
                // with their exact sizes, and a null descriptor reads
                // zeros (a null texture and sampler at index 0 of the
                // pools, an invalid constant buffer).
                S::PHYSICAL_DEVICE_ROBUSTNESS_2_FEATURES_EXT => fill(next, vk::PhysicalDeviceRobustness2FeaturesEXT {
                    robust_buffer_access2: t,
                    robust_image_access2: vk::FALSE,
                    null_descriptor: t,
                    ..Default::default()
                }),
                S::PHYSICAL_DEVICE_MAINTENANCE_5_FEATURES_KHR => fill(next, vk::PhysicalDeviceMaintenance5FeaturesKHR {
                    maintenance5: t, ..Default::default()
                }),
                S::PHYSICAL_DEVICE_MAINTENANCE_6_FEATURES_KHR => fill(next, vk::PhysicalDeviceMaintenance6FeaturesKHR {
                    maintenance6: t, ..Default::default()
                }),
                _ => {}
            }
            next = (*next).p_next;
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkGetPhysicalDeviceFeatures(
    _p: vk::PhysicalDevice, out: *mut vk::PhysicalDeviceFeatures,
) {
    unsafe { *out = features() };
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkGetPhysicalDeviceFeatures2(
    _p: vk::PhysicalDevice, out: *mut vk::PhysicalDeviceFeatures2<'_>,
) {
    unsafe {
        (*out).features = features();
        fill_features((*out).p_next as *mut vk::BaseOutStructure<'_>);
    }
}

fn family() -> vk::QueueFamilyProperties {
    vk::QueueFamilyProperties {
        queue_flags: vk::QueueFlags::GRAPHICS | vk::QueueFlags::COMPUTE | vk::QueueFlags::TRANSFER,
        queue_count: 1,
        timestamp_valid_bits: 64,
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

/// How big the heap is: what the kernel says a program should plan for
/// (`SYS_GPU` op 16 - half the machine's memory, at most the sixteen
/// gigabytes of a program's card window), asked once.
///
/// It was a fixed gigabyte, the size of the window then. DXVK plans its
/// chunks against this number and Monsters & Memories reached it -
/// 944 MiB allocated - a hundred seconds in. The largest single
/// allocation, buffer and resource are the same number: the kernel maps
/// an allocation page by page, so one the size of the heap is as good
/// as many that add up to it. A kernel that does not answer gets the old
/// gigabyte.
pub(crate) fn heap_bytes() -> u64 {
    use core::sync::atomic::{AtomicU64, Ordering::Relaxed};
    static HEAP: AtomicU64 = AtomicU64::new(0);
    match HEAP.load(Relaxed) {
        0 => {
            let asked = unsafe { crate::muninn_gpu(crate::op::HEAP, 0, 0) };
            let bytes = if asked == crate::REFUSED || asked == 0 { 1 << 30 } else { asked };
            HEAP.store(bytes, Relaxed);
            bytes
        }
        known => known,
    }
}

/// How much of the card's own memory programs may have (`SYS_GPU` op 21),
/// asked once: None when the kernel offers none - its scrub of the pool
/// did not run, or the card does not walk the page size it needs.
pub(crate) fn vram_heap() -> Option<u64> {
    use core::sync::atomic::{AtomicU64, Ordering::Relaxed};
    // 0 not asked, 1 none, else the heap.
    static HEAP: AtomicU64 = AtomicU64::new(0);
    match HEAP.load(Relaxed) {
        0 => {
            let mut out = [0u64; 3];
            let asked = unsafe { crate::muninn_gpu(crate::op::VRAM_INFO, out.as_mut_ptr() as u64, 0) };
            let heap = if asked == crate::REFUSED || out[0] < (64 << 20) { 1 } else { out[0] };
            HEAP.store(heap, Relaxed);
            (heap > 1).then_some(heap)
        }
        1 => None,
        known => Some(known),
    }
}

/// Whether the kernel offers VRAM the program's processor writes
/// (`SYS_GPU` op 23: BAR1 maps the pool), asked once.
pub(crate) fn seen_vram() -> bool {
    use core::sync::atomic::{AtomicU8, Ordering::Relaxed};
    // 0 not asked, 1 no, 2 yes.
    static SEEN: AtomicU8 = AtomicU8::new(0);
    match SEEN.load(Relaxed) {
        0 => {
            let yes = vram_heap().is_some()
                && unsafe { crate::muninn_gpu(crate::op::VRAM_SEEN_OFFERED, 0, 0) } == 1;
            SEEN.store(if yes { 2 } else { 1 }, Relaxed);
            yes
        }
        v => v == 2,
    }
}

/// Whether memory type `index` is the card's own memory: type 1, and
/// type 2 when the processor may see it too.
pub(crate) fn is_vram_type(index: u32) -> bool {
    (index == 1 && vram_heap().is_some()) || is_seen_vram_type(index)
}

/// Whether memory type `index` is VRAM the processor writes: type 2.
pub(crate) fn is_seen_vram_type(index: u32) -> bool {
    index == 2 && seen_vram()
}

/// Every memory type there is, as a requirements mask.
pub(crate) fn all_memory_types() -> u32 {
    match (vram_heap().is_some(), seen_vram()) {
        (true, true) => 0b111,
        (true, false) => 0b11,
        _ => 0b1,
    }
}

/// The memory types, as NVK reports a discrete card's (VRAM.md):
///
/// - with the card's own memory offered: type 0 HOST_VISIBLE,
///   HOST_COHERENT, HOST_CACHED on heap 1, system memory, not
///   DEVICE_LOCAL - while it said DEVICE_LOCAL, DXVK put everything in
///   system memory believing it was the card's, and every texture read
///   and render target write crossed the bus - and type 1 DEVICE_LOCAL
///   on heap 0, the card's memory: images, render targets, buffers the
///   program never maps. Neither type's flags are a subset of the
///   other's, so the specification leaves their order free; host-visible
///   first keeps every program that maps type 0 working, as programs
///   written against the one type did;
/// - without: one type on one heap, memory both the program and the card
///   see, system memory, as before.
fn memory() -> vk::PhysicalDeviceMemoryProperties {
    if let Some(vram) = vram_heap() {
        let mut m = vk::PhysicalDeviceMemoryProperties {
            memory_type_count: if seen_vram() { 3 } else { 2 },
            memory_heap_count: 2,
            ..Default::default()
        };
        // Type 2: the card's memory the program also writes, through BAR1
        // write-combining - DXVK's constant buffers and other per-frame
        // data, which the card then reads at its own speed. After type 1,
        // whose flags are a strict subset of its own.
        if seen_vram() {
            m.memory_types[2] = vk::MemoryType {
                property_flags: vk::MemoryPropertyFlags::DEVICE_LOCAL
                    | vk::MemoryPropertyFlags::HOST_VISIBLE
                    | vk::MemoryPropertyFlags::HOST_COHERENT,
                heap_index: 0,
            };
        }
        m.memory_types[0] = vk::MemoryType {
            property_flags: vk::MemoryPropertyFlags::HOST_VISIBLE
                | vk::MemoryPropertyFlags::HOST_COHERENT
                | vk::MemoryPropertyFlags::HOST_CACHED,
            heap_index: 1,
        };
        m.memory_types[1] = vk::MemoryType {
            property_flags: vk::MemoryPropertyFlags::DEVICE_LOCAL,
            heap_index: 0,
        };
        m.memory_heaps[0] = vk::MemoryHeap { size: vram, flags: vk::MemoryHeapFlags::DEVICE_LOCAL };
        m.memory_heaps[1] = vk::MemoryHeap { size: heap_bytes(), flags: vk::MemoryHeapFlags::empty() };
        return m;
    }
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
        size: heap_bytes(),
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
    unsafe { *out = format::features1(format) };
}

/// The format's features, and in a chained VkFormatProperties3 (the
/// structure DXVK reads) the same in 64-bit flags.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkGetPhysicalDeviceFormatProperties2(
    _p: vk::PhysicalDevice, format: vk::Format, out: *mut vk::FormatProperties2<'_>,
) {
    unsafe {
        (*out).format_properties = format::features1(format);
        let mut next = (*out).p_next as *mut vk::BaseOutStructure<'_>;
        while !next.is_null() {
            if (*next).s_type == vk::StructureType::FORMAT_PROPERTIES_3 {
                let (linear, optimal, buffer) = format::features(format);
                fill(next, vk::FormatProperties3 {
                    linear_tiling_features: linear,
                    optimal_tiling_features: optimal,
                    buffer_features: buffer,
                    ..Default::default()
                });
            }
            next = (*next).p_next;
        }
    }
}

/// What an image of a format can be, as `image::shape` makes them and
/// NVK's nvk_GetPhysicalDeviceImageFormatProperties2 bounds them:
///
/// - optimal tiling: 1D and 2D up to 16384 with 2048 layers, 3D up to
///   2048 with one, a full mip chain, cube compatible for 2D, 2D-array
///   compatible for 3D;
/// - linear tiling: one 2D level of one layer;
/// - one sample, or four for a 2D image of optimal tiling that is drawn
///   into (`format::sample_counts`, which is also what `image::shape`
///   makes); no sparse residency;
///
/// and only for the uses the format's features for that tiling allow -
/// unless EXTENDED_USAGE says a view in another format carries them.
fn image_format(format: vk::Format, ty: vk::ImageType, tiling: vk::ImageTiling, usage: vk::ImageUsageFlags,
                flags: vk::ImageCreateFlags) -> Option<vk::ImageFormatProperties> {
    use crate::image::{MAX_2D, MAX_3D, MAX_LAYERS};
    use vk::FormatFeatureFlags2 as F;
    use vk::ImageUsageFlags as U;
    let (linear, optimal, _) = format::features(format);
    let features = if tiling == vk::ImageTiling::LINEAR { linear } else { optimal };
    if features.is_empty() || tiling == vk::ImageTiling::DRM_FORMAT_MODIFIER_EXT {
        return None;
    }
    if flags.intersects(vk::ImageCreateFlags::SPARSE_BINDING | vk::ImageCreateFlags::SPARSE_RESIDENCY
                            | vk::ImageCreateFlags::SPARSE_ALIASED) {
        return None;
    }
    let linear_tiling = tiling == vk::ImageTiling::LINEAR;
    if linear_tiling && ty != vk::ImageType::TYPE_2D {
        return None;
    }
    if flags.contains(vk::ImageCreateFlags::CUBE_COMPATIBLE) && ty != vk::ImageType::TYPE_2D {
        return None;
    }
    if flags.intersects(vk::ImageCreateFlags::TYPE_2D_ARRAY_COMPATIBLE | vk::ImageCreateFlags::TYPE_2D_VIEW_COMPATIBLE_EXT)
        && ty != vk::ImageType::TYPE_3D
    {
        return None;
    }
    if !flags.contains(vk::ImageCreateFlags::EXTENDED_USAGE) {
        let needs = [(U::TRANSFER_SRC, F::TRANSFER_SRC), (U::TRANSFER_DST, F::TRANSFER_DST),
                     (U::SAMPLED, F::SAMPLED_IMAGE), (U::COLOR_ATTACHMENT, F::COLOR_ATTACHMENT),
                     (U::STORAGE, F::STORAGE_IMAGE), (U::DEPTH_STENCIL_ATTACHMENT, F::DEPTH_STENCIL_ATTACHMENT),
                     (U::INPUT_ATTACHMENT, F::COLOR_ATTACHMENT)];
        for (u, f) in needs {
            if usage.contains(u) && !features.contains(f) {
                return None;
            }
        }
    }
    // Storage is made on optimal images only (`format::features`); a
    // linear one refuses it even through a view in another format.
    if usage.contains(U::STORAGE) && linear_tiling {
        return None;
    }
    let (extent, layers) = match ty {
        vk::ImageType::TYPE_1D => (vk::Extent3D { width: MAX_2D, height: 1, depth: 1 }, MAX_LAYERS),
        vk::ImageType::TYPE_2D => (vk::Extent3D { width: MAX_2D, height: MAX_2D, depth: 1 }, MAX_LAYERS),
        vk::ImageType::TYPE_3D => (vk::Extent3D { width: MAX_3D, height: MAX_3D, depth: MAX_3D }, 1),
        _ => return None,
    };
    let longest = extent.width.max(extent.height).max(extent.depth);
    Some(vk::ImageFormatProperties {
        max_extent: extent,
        max_mip_levels: if linear_tiling { 1 } else { 32 - longest.leading_zeros() },
        max_array_layers: if linear_tiling { 1 } else { layers },
        sample_counts: format::sample_counts(format, ty, tiling, usage, flags),
        // The largest allocation (maxMemoryAllocationSize).
        max_resource_size: heap_bytes(),
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkGetPhysicalDeviceImageFormatProperties(
    _p: vk::PhysicalDevice, format: vk::Format, ty: vk::ImageType, tiling: vk::ImageTiling,
    usage: vk::ImageUsageFlags, flags: vk::ImageCreateFlags, out: *mut vk::ImageFormatProperties,
) -> vk::Result {
    match image_format(format, ty, tiling, usage, flags) {
        Some(p) => {
            unsafe { *out = p };
            vk::Result::SUCCESS
        }
        None => vk::Result::ERROR_FORMAT_NOT_SUPPORTED,
    }
}

/// The same, refusing what is asked through the chain: external memory
/// (an image shared with another process or API) is not done.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkGetPhysicalDeviceImageFormatProperties2(
    _p: vk::PhysicalDevice, info: *const vk::PhysicalDeviceImageFormatInfo2<'_>,
    out: *mut vk::ImageFormatProperties2<'_>,
) -> vk::Result {
    unsafe {
        let info = &*info;
        let mut next = info.p_next as *const vk::BaseInStructure<'_>;
        while !next.is_null() {
            if (*next).s_type == vk::StructureType::PHYSICAL_DEVICE_EXTERNAL_IMAGE_FORMAT_INFO
                && !(*(next as *const vk::PhysicalDeviceExternalImageFormatInfo<'_>)).handle_type.is_empty()
            {
                return vk::Result::ERROR_FORMAT_NOT_SUPPORTED;
            }
            next = (*next).p_next;
        }
        match image_format(info.format, info.ty, info.tiling, info.usage, info.flags) {
            Some(p) => {
                (*out).image_format_properties = p;
                vk::Result::SUCCESS
            }
            None => vk::Result::ERROR_FORMAT_NOT_SUPPORTED,
        }
    }
}

/// The device extensions: DXVK's required ones, each done as far as its
/// features say (see `fill_features`). Nothing that DXVK would take a
/// path this driver lacks for - surface capabilities 2, descriptor
/// buffers and heaps - is named here.
fn device_extensions() -> [vk::ExtensionProperties; 6] {
    [
        extension(b"VK_KHR_swapchain", 70),
        extension(b"VK_EXT_depth_clip_enable", 1),
        extension(b"VK_EXT_robustness2", 1),
        extension(b"VK_KHR_load_store_op_none", 1),
        extension(b"VK_KHR_maintenance5", 1),
        extension(b"VK_KHR_maintenance6", 1),
    ]
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkEnumerateDeviceExtensionProperties(
    _p: vk::PhysicalDevice, _layer: *const c_char, count: *mut u32,
    out: *mut vk::ExtensionProperties,
) -> vk::Result {
    unsafe { enumerate(&device_extensions(), count, out) }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkEnumerateDeviceLayerProperties(
    _p: vk::PhysicalDevice, count: *mut u32, out: *mut vk::LayerProperties,
) -> vk::Result {
    unsafe { enumerate::<vk::LayerProperties>(&[], count, out) }
}

/// External semaphores: none. No handle type can be exported or
/// imported - DXVK asks for a Direct3D 11 fence made SHARED, is told
/// so, and makes the fence for this process alone (dxvk_fence.cpp says
/// "not supported by device" and drops the shared type).
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkGetPhysicalDeviceExternalSemaphoreProperties(
    _p: vk::PhysicalDevice, _info: *const vk::PhysicalDeviceExternalSemaphoreInfo<'_>,
    out: *mut vk::ExternalSemaphoreProperties<'_>,
) {
    unsafe {
        (*out).export_from_imported_handle_types = vk::ExternalSemaphoreHandleTypeFlags::empty();
        (*out).compatible_handle_types = vk::ExternalSemaphoreHandleTypeFlags::empty();
        (*out).external_semaphore_features = vk::ExternalSemaphoreFeatureFlags::empty();
    }
}

/// Sparse images: none (sparseBinding is not offered), so no format has
/// sparse properties.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkGetPhysicalDeviceSparseImageFormatProperties(
    _p: vk::PhysicalDevice, _format: vk::Format, _ty: vk::ImageType, _samples: vk::SampleCountFlags,
    _usage: vk::ImageUsageFlags, _tiling: vk::ImageTiling, count: *mut u32, _out: *mut vk::SparseImageFormatProperties,
) {
    unsafe {
        if !count.is_null() {
            *count = 0;
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkGetPhysicalDeviceSparseImageFormatProperties2(
    _p: vk::PhysicalDevice, _info: *const vk::PhysicalDeviceSparseImageFormatInfo2<'_>, count: *mut u32,
    _out: *mut vk::SparseImageFormatProperties2<'_>,
) {
    unsafe {
        if !count.is_null() {
            *count = 0;
        }
    }
}
