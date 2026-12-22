//! Shader modules and graphics pipelines.
//!
//! A shader is compiled when a pipeline is made, by Muninn's own
//! compiler (`userland/shader`, SPIR-V to the card's machine code) -
//! then, because only the pipeline's layout says where each descriptor
//! set's resources sit. What the compiler cannot do yet it says, and
//! then the SPIR-V is looked up among the shaders NVK compiled on this
//! card (captured 2026-12-20, the blobs in `nvpush`); the log says
//! which path every shader took, so a fallback is never silent.

use crate::descriptor::{is_texture_word, is_uniform_buffer, DescriptorSetLayout, Shape};
use crate::device::device;
use crate::instance::Callbacks;
use crate::{format, handle, log, object, release};
use ash::vk;
use nvpush::gpfifo::draw;
use alloc::vec::Vec;
use nvpush::shaders;

/// SPIR-V this driver has machine code for, and that code (header then
/// instructions) with its register count.
static KNOWN: [(&[u8], &[u8], u32); 2] = [
    (include_bytes!("../../../tools/tridump/capture-2026-12-20/tri.vert.spv"),
     shaders::VERTEX, shaders::VERTEX_REGISTERS),
    (include_bytes!("../../../tools/tridump/capture-2026-12-20/tri.frag.spv"),
     shaders::FRAGMENT, shaders::FRAGMENT_REGISTERS),
];

pub struct ShaderModule {
    spirv: Vec<u32>,
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCreateShaderModule(
    _d: vk::Device, info: *const vk::ShaderModuleCreateInfo<'_>, _: *const Callbacks,
    out: *mut vk::ShaderModule,
) -> vk::Result {
    let info = unsafe { &*info };
    let spirv = unsafe { core::slice::from_raw_parts(info.p_code as *const u8, info.code_size) };
    let words: Vec<u32> = spirv.chunks_exact(4)
        .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
    unsafe { *out = handle(ShaderModule { spirv: words }) };
    vk::Result::SUCCESS
}

/// A module's SPIR-V compiled against a pipeline layout, with the
/// stage's specialization constants: the code and its register count,
/// or why not.
fn compile(module: &ShaderModule, layout: &PipelineLayout, spec: &[(u32, u64)]) -> Result<(Vec<u8>, u32), vk::Result> {
    let bind = |set: u32, binding: u32, kind: shader::Kind| -> Option<(u8, u16)> {
        match kind {
            shader::Kind::Texture => {
                let slot = layout.sets.get(set as usize)?.find(binding)?;
                (is_texture_word(slot.kind) && set < 4).then_some(((1 + set) as u8, slot.offset as u16))
            }
            shader::Kind::Push => Some((0, 0)),
            shader::Kind::Uniform => {
                let b = layout.buffers.iter().find(|b| b.set == set && b.binding == binding)?;
                Some(((draw::BUFFER_SLOT as usize + b.first) as u8, 0))
            }
        }
    };
    let why = match shader::compile_specialized(&module.spirv, &bind, spec) {
        Ok(c) => {
            log!("vulkan: compiled a {:?} shader: {} instructions, {} registers",
                 c.stage, c.code.len() / 4, c.registers);
            return Ok((c.bytes(), c.registers));
        }
        Err(why) => why,
    };
    let bytes: Vec<u8> = module.spirv.iter().flat_map(|w| w.to_le_bytes()).collect();
    match KNOWN.iter().find(|k| k.0 == bytes.as_slice() && spec.is_empty()) {
        Some(&(_, code, registers)) => {
            log!("vulkan: the compiler refused a shader ({why}); using NVK's capture of it");
            Ok((code.to_vec(), registers))
        }
        None => {
            log!("vulkan: a shader of {} words of SPIR-V not compiled: {why}", module.spirv.len());
            Err(vk::Result::ERROR_INVALID_SHADER_NV)
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkDestroyShaderModule(_d: vk::Device, m: vk::ShaderModule, _: *const Callbacks) {
    unsafe { release::<_, ShaderModule>(m) };
}

/// The sets' shapes, copied: a layout outlives nothing it was made of.
/// And where each uniform buffer binding goes: the constant buffer
/// slots, in order of set, binding and element.
pub struct PipelineLayout {
    pub sets: Vec<Shape>,
    pub buffers: Vec<UniformBinding>,
}

/// A uniform buffer binding of a layout: its elements take buffer
/// slots `first..first + count`.
pub struct UniformBinding {
    pub set: u32,
    pub binding: u32,
    pub first: usize,
    pub count: u32,
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCreatePipelineLayout(
    _d: vk::Device, info: *const vk::PipelineLayoutCreateInfo<'_>, _: *const Callbacks,
    out: *mut vk::PipelineLayout,
) -> vk::Result {
    let info = unsafe { &*info };
    let mut sets = Vec::new();
    for i in 0..info.set_layout_count as usize {
        let l = unsafe { *info.p_set_layouts.add(i) };
        match unsafe { object::<_, DescriptorSetLayout>(l) } {
            Some(layout) => sets.push(layout.shape.clone()),
            None => sets.push(Shape { slots: Vec::new(), bytes: 0 }),
        }
    }
    if sets.len() > draw::SETS {
        log!("vulkan: a pipeline layout of {} sets - {} are bound here", sets.len(), draw::SETS);
        return vk::Result::ERROR_INITIALIZATION_FAILED;
    }
    let mut buffers = Vec::new();
    let mut next = 0usize;
    for (s, shape) in sets.iter().enumerate() {
        for slot in &shape.slots {
            if is_uniform_buffer(slot.kind) {
                buffers.push(UniformBinding {
                    set: s as u32, binding: slot.binding, first: next, count: slot.count,
                });
                next += slot.count as usize;
            }
        }
    }
    if next > draw::BUFFERS {
        log!("vulkan: a pipeline layout of {next} uniform buffers - {} are bound here", draw::BUFFERS);
        return vk::Result::ERROR_INITIALIZATION_FAILED;
    }
    unsafe { *out = handle(PipelineLayout { sets, buffers }) };
    vk::Result::SUCCESS
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkDestroyPipelineLayout(_d: vk::Device, l: vk::PipelineLayout, _: *const Callbacks) {
    unsafe { release::<_, PipelineLayout>(l) };
}

/// What a draw needs from its pipeline: the two shaders where the card
/// fetches them, the vertex layout as the 3D class encodes it, the
/// shape, the colour format it draws, and the fixed-function state it
/// fixes - or leaves to the command buffer, where its dynamic state
/// says so (None).
pub struct Pipeline {
    pub vs: (u64, u32, u32),
    pub fs: (u64, u32, u32),
    /// Each vertex binding's stride and instance divisor (zero: per
    /// vertex), by binding number; None for a binding not described.
    /// A stride of None in a described binding: dynamic, from
    /// vkCmdBindVertexBuffers2.
    pub bindings: [Option<(Option<u32>, u32)>; draw::STREAMS],
    pub attributes: [u32; draw::ATTRIBUTES],
    pub topology: (u32, u32),
    pub restart: bool,
    /// The colour attachment's format, if it has one.
    pub color: Option<vk::Format>,
    pub viewport: Option<vk::Viewport>,
    pub scissor: Option<vk::Rect2D>,
    pub cull: Option<(vk::CullModeFlags, vk::FrontFace)>,
}

fn topology(t: vk::PrimitiveTopology) -> Option<(u32, u32)> {
    Some(match t {
        vk::PrimitiveTopology::POINT_LIST => draw::TOPOLOGY_POINTS,
        vk::PrimitiveTopology::LINE_LIST => draw::TOPOLOGY_LINES,
        vk::PrimitiveTopology::LINE_STRIP => draw::TOPOLOGY_LINE_STRIP,
        vk::PrimitiveTopology::TRIANGLE_LIST => draw::TOPOLOGY_TRIANGLES,
        vk::PrimitiveTopology::TRIANGLE_STRIP => draw::TOPOLOGY_TRIANGLE_STRIP,
        vk::PrimitiveTopology::TRIANGLE_FAN => draw::TOPOLOGY_TRIANGLE_FAN,
        _ => return None,
    })
}

/// A stage's specialization map as (SpecId, value) pairs: each entry's
/// bytes read little-endian and zero-extended, as the compiler takes
/// them.
fn specialization(info: Option<&vk::SpecializationInfo<'_>>) -> Vec<(u32, u64)> {
    let mut out = Vec::new();
    let Some(info) = info else { return out };
    for i in 0..info.map_entry_count as usize {
        let e = unsafe { *info.p_map_entries.add(i) };
        if e.offset as usize + e.size > info.data_size || e.size > 8 {
            log!("vulkan: specialization constant {} lies outside its data", e.constant_id);
            continue;
        }
        let mut value = 0u64;
        for b in 0..e.size {
            let byte = unsafe { *(info.p_data as *const u8).add(e.offset as usize + b) };
            value |= (byte as u64) << (8 * b);
        }
        out.push((e.constant_id, value));
    }
    out
}

/// A stage's SPIR-V: its module's, or - as DXVK gives it, with no
/// module at all - from a VkShaderModuleCreateInfo chained on the stage.
fn stage_module(stage: &vk::PipelineShaderStageCreateInfo<'_>) -> Option<ShaderModule> {
    if let Some(m) = unsafe { object::<_, ShaderModule>(stage.module) } {
        return Some(ShaderModule { spirv: m.spirv.clone() });
    }
    let mut next = stage.p_next as *const vk::BaseInStructure<'_>;
    while !next.is_null() {
        unsafe {
            if (*next).s_type == vk::StructureType::SHADER_MODULE_CREATE_INFO {
                let info = &*(next as *const vk::ShaderModuleCreateInfo<'_>);
                let spirv = core::slice::from_raw_parts(info.p_code, info.code_size / 4).to_vec();
                return Some(ShaderModule { spirv });
            }
            next = (*next).p_next;
        }
    }
    None
}

/// The pipeline's colour format, from its VkPipelineRenderingCreateInfo
/// (dynamic rendering - the only kind here). One colour attachment is
/// drawn; more, or a depth or stencil one, the draw cannot do yet, and a
/// format the colour target does not speak is refused.
fn rendering(info: &vk::GraphicsPipelineCreateInfo<'_>) -> Result<Option<vk::Format>, vk::Result> {
    let mut next = info.p_next as *const vk::BaseInStructure<'_>;
    while !next.is_null() {
        unsafe {
            if (*next).s_type == vk::StructureType::PIPELINE_RENDERING_CREATE_INFO {
                let r = &*(next as *const vk::PipelineRenderingCreateInfo<'_>);
                let formats: Vec<vk::Format> = (0..r.color_attachment_count as usize)
                    .map(|i| *r.p_color_attachment_formats.add(i))
                    .collect();
                let used: Vec<(usize, vk::Format)> = formats.iter().copied().enumerate()
                    .filter(|(_, f)| *f != vk::Format::UNDEFINED).collect();
                if used.len() > 1 || used.first().is_some_and(|(i, _)| *i != 0) {
                    log!("vulkan: a pipeline drawing into {} colour attachments (slots {:?}) - \
                          one, the first, is drawn here", used.len(),
                         used.iter().map(|u| u.0).collect::<Vec<_>>());
                    return Err(vk::Result::ERROR_FEATURE_NOT_PRESENT);
                }
                if r.depth_attachment_format != vk::Format::UNDEFINED
                    || r.stencil_attachment_format != vk::Format::UNDEFINED
                {
                    crate::once(crate::Once::Depth,
                                "vulkan: a pipeline with a depth or stencil attachment - depth and \
                                 stencil are not done yet, draws ignore them");
                }
                let color = used.first().map(|u| u.1);
                if let Some(f) = color {
                    if format::info(f).and_then(|i| i.target).is_none() {
                        log!("vulkan: a pipeline drawing format {} - not a colour target here yet",
                             f.as_raw());
                        return Err(vk::Result::ERROR_FORMAT_NOT_SUPPORTED);
                    }
                }
                return Ok(color);
            }
            next = (*next).p_next;
        }
    }
    Ok(None)
}

/// Fixed-function state the draw does not do yet, said once each, so a
/// picture that is wrong is never wrong in silence.
fn unsupported_state(info: &vk::GraphicsPipelineCreateInfo<'_>) {
    use crate::{once, Once};
    unsafe {
        if let Some(cb) = info.p_color_blend_state.as_ref() {
            let blends = (0..cb.attachment_count as usize).any(|i| (*cb.p_attachments.add(i)).blend_enable == vk::TRUE);
            if blends {
                once(Once::Blend, "vulkan: a pipeline that blends - blending is not done yet, \
                                   draws overwrite");
            }
            if cb.logic_op_enable == vk::TRUE {
                once(Once::LogicOp, "vulkan: a pipeline with a logic op - not done yet");
            }
        }
        if let Some(ds) = info.p_depth_stencil_state.as_ref() {
            if ds.depth_test_enable == vk::TRUE || ds.stencil_test_enable == vk::TRUE
                || ds.depth_write_enable == vk::TRUE
            {
                once(Once::Depth, "vulkan: a pipeline with depth or stencil tests - not done yet, \
                                   draws ignore them");
            }
        }
        if let Some(rs) = info.p_rasterization_state.as_ref() {
            if rs.polygon_mode != vk::PolygonMode::FILL {
                once(Once::PolygonMode, "vulkan: a pipeline drawing lines or points of polygons - \
                                         not done yet, they fill");
            }
            if rs.depth_clamp_enable == vk::TRUE || rs.depth_bias_enable == vk::TRUE {
                once(Once::Depth, "vulkan: a pipeline with depth clamp or bias - depth is not done yet");
            }
            let mut next = rs.p_next as *const vk::BaseInStructure<'_>;
            while !next.is_null() {
                if (*next).s_type == vk::StructureType::PIPELINE_RASTERIZATION_DEPTH_CLIP_STATE_CREATE_INFO_EXT
                    && (*(next as *const vk::PipelineRasterizationDepthClipStateCreateInfoEXT<'_>)).depth_clip_enable == vk::FALSE
                {
                    once(Once::DepthClip, "vulkan: a pipeline with depth clipping off - not done yet, \
                                           depth is clipped");
                }
                next = (*next).p_next;
            }
        }
        if let Some(ms) = info.p_multisample_state.as_ref() {
            if ms.sample_shading_enable == vk::TRUE || ms.alpha_to_coverage_enable == vk::TRUE {
                once(Once::SampleShading, "vulkan: a pipeline with sample shading or alpha to \
                                           coverage - one sample is drawn, not done yet");
            }
        }
    }
}

unsafe fn create_one(dev: &mut crate::device::Device, info: &vk::GraphicsPipelineCreateInfo<'_>)
                     -> Result<Pipeline, vk::Result> {
    let empty = PipelineLayout { sets: Vec::new(), buffers: Vec::new() };
    let layout = match unsafe { object::<_, PipelineLayout>(info.layout) } {
        Some(l) => &*l,
        None => &empty,
    };
    let mut vs = None;
    let mut fs = None;
    for s in 0..info.stage_count as usize {
        let stage = unsafe { &*info.p_stages.add(s) };
        if stage.stage != vk::ShaderStageFlags::VERTEX && stage.stage != vk::ShaderStageFlags::FRAGMENT {
            log!("vulkan: a pipeline with a {:#x} stage - vertex and fragment shaders are \
                  drawn here yet", stage.stage.as_raw());
            return Err(vk::Result::ERROR_FEATURE_NOT_PRESENT);
        }
        let Some(module) = stage_module(stage) else {
            log!("vulkan: a pipeline stage with no module and no SPIR-V chained");
            return Err(vk::Result::ERROR_INVALID_SHADER_NV);
        };
        let spec = specialization(unsafe { stage.p_specialization_info.as_ref() });
        let (code, registers) = compile(&module, layout, &spec)?;
        let Some(va) = dev.place_code(&code) else { return Err(vk::Result::ERROR_OUT_OF_DEVICE_MEMORY) };
        let shader = (va, registers, shaders::prefetch(code.len()));
        if stage.stage == vk::ShaderStageFlags::VERTEX {
            vs = Some(shader);
        } else {
            fs = Some(shader);
        }
    }
    let (Some(vs), Some(fs)) = (vs, fs) else {
        log!("vulkan: a pipeline needs a vertex and a fragment shader");
        return Err(vk::Result::ERROR_INITIALIZATION_FAILED);
    };

    let mut dynamic: Vec<vk::DynamicState> = Vec::new();
    if let Some(d) = unsafe { info.p_dynamic_state.as_ref() } {
        for i in 0..d.dynamic_state_count as usize {
            dynamic.push(unsafe { *d.p_dynamic_states.add(i) });
        }
    }
    let is_dynamic = |s: vk::DynamicState| dynamic.contains(&s);

    let mut attributes = [draw::ATTRIBUTE_INACTIVE; draw::ATTRIBUTES];
    let mut bindings = [None; draw::STREAMS];
    if let Some(vi) = unsafe { info.p_vertex_input_state.as_ref() } {
        for b in 0..vi.vertex_binding_description_count as usize {
            let desc = unsafe { &*vi.p_vertex_binding_descriptions.add(b) };
            if desc.binding as usize >= draw::STREAMS {
                log!("vulkan: vertex binding {} - {} streams here", desc.binding, draw::STREAMS);
                return Err(vk::Result::ERROR_FEATURE_NOT_PRESENT);
            }
            let stride = (!is_dynamic(vk::DynamicState::VERTEX_INPUT_BINDING_STRIDE)).then_some(desc.stride);
            let divisor = if desc.input_rate == vk::VertexInputRate::INSTANCE { 1 } else { 0 };
            bindings[desc.binding as usize] = Some((stride, divisor));
        }
        for a in 0..vi.vertex_attribute_description_count as usize {
            let desc = unsafe { &*vi.p_vertex_attribute_descriptions.add(a) };
            let loc = desc.location as usize;
            match format::vertex(desc.format) {
                Some((widths, numerical)) if loc < draw::ATTRIBUTES && desc.offset <= 2047 => {
                    attributes[loc] = draw::attribute_on(desc.binding, desc.offset, widths, numerical);
                }
                _ => {
                    log!("vulkan: vertex format {} at location {}, offset {} is not spoken yet",
                         desc.format.as_raw(), loc, desc.offset);
                    return Err(vk::Result::ERROR_FORMAT_NOT_SUPPORTED);
                }
            }
        }
    }
    let ia = unsafe { info.p_input_assembly_state.as_ref() };
    let shape = ia.map(|ia| ia.topology).unwrap_or(vk::PrimitiveTopology::TRIANGLE_LIST);
    let Some(topology) = topology(shape) else {
        log!("vulkan: topology {} is not drawn yet", shape.as_raw());
        return Err(vk::Result::ERROR_FEATURE_NOT_PRESENT);
    };
    let restart = ia.is_some_and(|ia| ia.primitive_restart_enable == vk::TRUE);

    let color = rendering(info)?;
    unsupported_state(info);

    // Static viewport and scissor, where not left to the commands.
    let vp = unsafe { info.p_viewport_state.as_ref() };
    let viewport = vp.filter(|_| !is_dynamic(vk::DynamicState::VIEWPORT)
                                 && !is_dynamic(vk::DynamicState::VIEWPORT_WITH_COUNT))
        .and_then(|v| unsafe { v.p_viewports.as_ref() }).copied();
    let scissor = vp.filter(|_| !is_dynamic(vk::DynamicState::SCISSOR)
                                && !is_dynamic(vk::DynamicState::SCISSOR_WITH_COUNT))
        .and_then(|v| unsafe { v.p_scissors.as_ref() }).copied();
    let cull = if is_dynamic(vk::DynamicState::CULL_MODE) || is_dynamic(vk::DynamicState::FRONT_FACE) {
        None
    } else {
        let rs = unsafe { info.p_rasterization_state.as_ref() };
        Some(rs.map(|r| (r.cull_mode, r.front_face))
             .unwrap_or((vk::CullModeFlags::NONE, vk::FrontFace::COUNTER_CLOCKWISE)))
    };
    Ok(Pipeline { vs, fs, bindings, attributes, topology, restart, color, viewport, scissor, cull })
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCreateGraphicsPipelines(
    d: vk::Device, _cache: vk::PipelineCache, count: u32,
    infos: *const vk::GraphicsPipelineCreateInfo<'_>, _: *const Callbacks,
    out: *mut vk::Pipeline,
) -> vk::Result {
    let Some(dev) = (unsafe { device(d) }) else { return vk::Result::ERROR_DEVICE_LOST };
    let mut result = vk::Result::SUCCESS;
    for n in 0..count as usize {
        // Every pipeline is tried; a failed one is a null handle.
        match unsafe { create_one(dev, &*infos.add(n)) } {
            Ok(p) => unsafe { *out.add(n) = handle(p) },
            Err(e) => {
                unsafe { *out.add(n) = vk::Pipeline::null() };
                result = e;
            }
        }
    }
    result
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkDestroyPipeline(_d: vk::Device, p: vk::Pipeline, _: *const Callbacks) {
    unsafe { release::<_, Pipeline>(p) };
}
