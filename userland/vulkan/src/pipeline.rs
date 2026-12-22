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
use crate::{handle, log, object, release};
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

/// A module's SPIR-V compiled against a pipeline layout: the code and
/// its register count, or why not.
fn compile(module: &ShaderModule, layout: &PipelineLayout) -> Result<(Vec<u8>, u32), vk::Result> {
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
    let why = match shader::compile_with(&module.spirv, &bind) {
        Ok(c) => {
            log!("vulkan: compiled a {:?} shader: {} instructions, {} registers",
                 c.stage, c.code.len() / 4, c.registers);
            return Ok((c.bytes(), c.registers));
        }
        Err(why) => why,
    };
    let bytes: Vec<u8> = module.spirv.iter().flat_map(|w| w.to_le_bytes()).collect();
    match KNOWN.iter().find(|k| k.0 == bytes.as_slice()) {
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
/// fetches them, the vertex layout as the 3D class encodes it, and the
/// shape.
pub struct Pipeline {
    pub vs: (u64, u32, u32),
    pub fs: (u64, u32, u32),
    pub stride: u32,
    pub attributes: [u32; draw::ATTRIBUTES],
    pub topology: (u32, u32),
}

/// The 3D class's attribute word for a Vulkan vertex format at an offset,
/// or None for a format not yet spoken.
fn attribute(format: vk::Format, offset: u32) -> Option<u32> {
    let (widths, numerical) = match format {
        vk::Format::R32G32B32A32_SFLOAT => (draw::WIDTHS_R32_G32_B32_A32, draw::NUM_FLOAT),
        vk::Format::R32G32B32_SFLOAT => (draw::WIDTHS_R32_G32_B32, draw::NUM_FLOAT),
        vk::Format::R32G32_SFLOAT => (draw::WIDTHS_R32_G32, draw::NUM_FLOAT),
        vk::Format::R32_SFLOAT => (draw::WIDTHS_R32, draw::NUM_FLOAT),
        vk::Format::R8G8B8A8_UNORM => (draw::WIDTHS_A8B8G8R8, draw::NUM_UNORM),
        _ => return None,
    };
    Some(draw::attribute(offset, widths, numerical))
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

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCreateGraphicsPipelines(
    d: vk::Device, _cache: vk::PipelineCache, count: u32,
    infos: *const vk::GraphicsPipelineCreateInfo<'_>, _: *const Callbacks,
    out: *mut vk::Pipeline,
) -> vk::Result {
    let Some(dev) = (unsafe { device(d) }) else { return vk::Result::ERROR_DEVICE_LOST };
    for n in 0..count as usize {
        let info = unsafe { &*infos.add(n) };
        let empty = PipelineLayout { sets: Vec::new(), buffers: Vec::new() };
        let layout = match unsafe { object::<_, PipelineLayout>(info.layout) } {
            Some(l) => &*l,
            None => &empty,
        };
        let mut vs = None;
        let mut fs = None;
        for s in 0..info.stage_count as usize {
            let stage = unsafe { &*info.p_stages.add(s) };
            let Some(module) = (unsafe { object::<_, ShaderModule>(stage.module) }) else {
                return vk::Result::ERROR_INVALID_SHADER_NV;
            };
            let (code, registers) = match compile(module, layout) {
                Ok(c) => c,
                Err(e) => return e,
            };
            // The code into the card's memory, 256-aligned, where the
            // pipeline names it.
            let at = dev.code_used.next_multiple_of(256);
            if at + code.len() as u64 > 256 * 1024 {
                return vk::Result::ERROR_OUT_OF_DEVICE_MEMORY;
            }
            for (i, b) in code.iter().enumerate() {
                unsafe { core::ptr::write_volatile((dev.code.0 + at + i as u64) as *mut u8, *b) };
            }
            dev.code_used = at + code.len() as u64;
            let shader = (dev.code.1 + at, registers, shaders::prefetch(code.len()));
            if stage.stage == vk::ShaderStageFlags::VERTEX {
                vs = Some(shader);
            } else if stage.stage == vk::ShaderStageFlags::FRAGMENT {
                fs = Some(shader);
            }
        }
        let (Some(vs), Some(fs)) = (vs, fs) else {
            log!("vulkan: a pipeline needs a vertex and a fragment shader");
            return vk::Result::ERROR_INITIALIZATION_FAILED;
        };
        let mut attributes = [draw::ATTRIBUTE_INACTIVE; draw::ATTRIBUTES];
        let mut stride = 0;
        if let Some(vi) = unsafe { info.p_vertex_input_state.as_ref() } {
            if vi.vertex_binding_description_count > 0 {
                stride = unsafe { (*vi.p_vertex_binding_descriptions).stride };
            }
            for a in 0..vi.vertex_attribute_description_count as usize {
                let desc = unsafe { &*vi.p_vertex_attribute_descriptions.add(a) };
                let loc = desc.location as usize;
                match attribute(desc.format, desc.offset) {
                    Some(word) if loc < draw::ATTRIBUTES => attributes[loc] = word,
                    _ => {
                        log!("vulkan: vertex format {} at location {} is not spoken yet",
                             desc.format.as_raw(), loc);
                        return vk::Result::ERROR_FORMAT_NOT_SUPPORTED;
                    }
                }
            }
        }
        let shape = unsafe { info.p_input_assembly_state.as_ref() }
            .map(|ia| ia.topology)
            .unwrap_or(vk::PrimitiveTopology::TRIANGLE_LIST);
        let Some(topology) = topology(shape) else {
            return vk::Result::ERROR_FEATURE_NOT_PRESENT;
        };
        unsafe { *out.add(n) = handle(Pipeline { vs, fs, stride, attributes, topology }) };
    }
    vk::Result::SUCCESS
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkDestroyPipeline(_d: vk::Device, p: vk::Pipeline, _: *const Callbacks) {
    unsafe { release::<_, Pipeline>(p) };
}
