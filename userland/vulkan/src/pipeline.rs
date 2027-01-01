//! Shader modules, graphics pipelines and compute pipelines.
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
use nvpush::blend::{Blend, Target, MAX_TARGETS};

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
/// A graphics stage's compile: its code, its registers, whether it
/// writes the layer, and a pixel shader's colour outputs (four bits a
/// target, as its header's OMAP_TARGET).
struct Stage {
    code: Vec<u8>,
    registers: u32,
    writes_layer: bool,
    color_outputs: u32,
    dump: u32,
    /// A pixel shader that runs for each sample by what it reads
    /// (`shader::Compiled::per_sample`).
    per_sample: bool,
}

/// What a pipeline says of samples, which its pixel shader is compiled
/// for: how many a pixel has, whether sample shading is asked for
/// (sampleShadingEnable), and how many times a pixel that makes the
/// shader run (`shader::shading_passes` of minSampleShading).
#[derive(Clone, Copy, Default)]
struct Sampling {
    samples: u32,
    forced: bool,
    passes: u32,
}

/// Where a sample is in its pixel is said twice - to the card with every
/// draw (nvpush) and to a shader that asks (the compiler) - and is one
/// thing: Vulkan's standard locations.
const _: () = {
    let mut s = 0;
    while s < 4 {
        let (a, b) = (shader::sample_location(4, s), nvpush::blend::sample_locations(4)[s as usize]);
        assert!(a.0 == b.0 && a.1 == b.1);
        s += 1;
    }
    let (a, b) = (shader::sample_location(1, 0), nvpush::blend::sample_locations(1)[0]);
    assert!(a.0 == b.0 && a.1 == b.1);
};

fn compile(module: &ShaderModule, layout: &PipelineLayout, spec: &[(u32, u64)], sampling: Sampling)
           -> Result<Stage, vk::Result> {
    compile_full(module, layout, spec, false, false, sampling).map(|c| Stage {
        code: c.code, registers: c.registers, writes_layer: c.writes_layer, color_outputs: c.color_outputs,
        dump: c.dump, per_sample: c.per_sample,
    })
}

/// What a compile gives a pipeline.
struct Made {
    code: Vec<u8>,
    registers: u32,
    compute: Option<shader::ComputeInfo>,
    writes_layer: bool,
    color_outputs: u32,
    per_sample: bool,
    /// The dump number the log gave it (u32::MAX for NVK's capture).
    dump: u32,
    /// With the shared memory check, each site's instruction
    /// (shader::Compiled::shared_sites); empty without it.
    sites: Vec<u32>,
}

/// Whether each compiled shader is written to the stick (`dump`). Off:
/// three files a shader on the stick's FAT took 0.6 s each, 79 of
/// HDRPTest's 173 seconds of start (2026-12-27). On when a shader is
/// being hunted; the corpora on the build machine hold what earlier
/// boots wrote.
const DUMP_FILES: bool = false;

/// Shaders compiled so far: each one's dump number.
static DUMPS: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

/// A compiled shader kept whole, so what the card ran can be
/// disassembled and the compile repeated on the build machine: the
/// layout's bindings (set, binding, descriptor type, offset in the set),
/// its uniform and dynamic storage buffers, the specialization
/// constants, the SPIR-V as given and the code as made (header first
/// for a graphics stage). A D3D11 program's shaders are made by DXVK at
/// run time for this driver's features, so no capture from elsewhere is
/// the shader the card ran (2026-12-23: an illegal instruction in
/// D3DTEST that no captured shader reproduced).
///
/// As files on the stick, `\DUMPS\P<process>-<n>.spv`, `.layout` and
/// `.code` - the first two exactly what the shader corpus test reads, so
/// a boot's shaders run on the build machine as they are. They were hex
/// lines in the boot log, and M&M's hundred pipelines made seven of the
/// log's eight megabytes: the middle was dropped, and with it the lines
/// that said which pipeline a fault was in. The log keeps them only when
/// the files cannot be written.
fn dump(n: u32, module: &ShaderModule, layout: &PipelineLayout, spec: &[(u32, u64)], code: &[u8]) {
    let mut sets = alloc::string::String::new();
    for (s, shape) in layout.sets.iter().enumerate() {
        for slot in &shape.slots {
            sets.push_str(&alloc::format!(" {s}.{}:{}x{}@{}", slot.binding, slot.kind.as_raw(), slot.count, slot.offset));
        }
    }
    let ub: Vec<alloc::string::String> = layout.buffers.iter()
        .map(|b| alloc::format!("{}.{}->{}+{}", b.set, b.binding, b.first, b.count)).collect();
    let ds: Vec<alloc::string::String> = layout.dynamic.iter()
        .map(|b| alloc::format!("{}.{}->{}+{}", b.set, b.binding, b.first, b.count)).collect();
    let sp: Vec<alloc::string::String> = spec.iter().map(|(id, v)| alloc::format!("{id}={v:#x}")).collect();
    let layout_line = alloc::format!("{sets} | uniform {} | dynamic {} | spec {}",
                                     ub.join(" "), ds.join(" "), sp.join(" "));
    let spirv: Vec<u8> = module.spirv.iter().flat_map(|w| w.to_le_bytes()).collect();
    let name = alloc::format!("P{}-{n:04}", unsafe { crate::GetCurrentProcessId() });
    if dump_files(&name, &layout_line, &spirv, code) {
        log!("vulkan: dump {n} written: \\DUMPS\\{name}.spv, .layout, .code");
        return;
    }
    log!("vulkan: dump {n} layout:{layout_line}");
    let hex = |tag: &str, bytes: &[u8]| {
        const DIGITS: &[u8; 16] = b"0123456789abcdef";
        for (k, chunk) in bytes.chunks(64).enumerate() {
            let mut line = alloc::string::String::with_capacity(160);
            for b in chunk {
                line.push(DIGITS[(b >> 4) as usize] as char);
                line.push(DIGITS[(b & 15) as usize] as char);
            }
            log!("vulkan: dump {n} {tag} {k:04} {line}");
        }
    };
    hex("spirv", &spirv);
    hex("code", code);
}

/// The three files of a dump; false if any could not be written (no
/// stick, a full one), and the caller says it all in the log instead.
fn dump_files(name: &str, layout: &str, spirv: &[u8], code: &[u8]) -> bool {
    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(core::iter::once(0)).collect()
    }
    fn write(path: &str, bytes: &[u8]) -> bool {
        const GENERIC_WRITE: u32 = 0x4000_0000;
        const CREATE_ALWAYS: u32 = 2;
        const INVALID: *mut core::ffi::c_void = usize::MAX as *mut _;
        let p = wide(path);
        unsafe {
            let h = crate::CreateFileW(p.as_ptr(), GENERIC_WRITE, 0, core::ptr::null_mut(),
                                       CREATE_ALWAYS, 0, core::ptr::null_mut());
            if h.is_null() || h == INVALID {
                return false;
            }
            let mut done = 0u32;
            let ok = crate::WriteFile(h, bytes.as_ptr(), bytes.len() as u32, &mut done,
                                      core::ptr::null_mut()) != 0 && done as usize == bytes.len();
            crate::CloseHandle(h);
            ok
        }
    }
    // Already there is as good as made.
    unsafe { crate::CreateDirectoryW(wide("\\DUMPS").as_ptr(), core::ptr::null_mut()) };
    write(&alloc::format!("\\DUMPS\\{name}.layout"), layout.as_bytes())
        && write(&alloc::format!("\\DUMPS\\{name}.spv"), spirv)
        && write(&alloc::format!("\\DUMPS\\{name}.code"), code)
}

/// The constant buffers a QMD binds.
pub const COMPUTE_SLOTS: usize = 8;

/// Whether shaders are compiled with relief - what a shader holds at
/// its peak made again where it is read, for fewer registers and more
/// instructions (shader's compile/relieve.rs). The switch for a whole
/// boot: false, every shader holds its values as before that pass, and
/// a game's frame profile can be read against one made with it on. (One
/// pipeline alone asks with NO_RELIEF_SPEC_ID.)
const RELIEF: bool = true;

/// The same, with what a compute shader's QMD needs. A uniform buffer
/// is a constant buffer of its own while the stage has one to give it
/// - slots 5 to 15 of a graphics stage, 5 to 7 of a grid (the QMD binds
/// eight) - in the layout's order; one past those is read by address
/// from its sixteen bytes in its set (Kind::UniformMemory), bounds
/// checked against its range as a storage buffer is (NVK reads the
/// uniform buffers it has no constant buffer for from memory the same
/// way).
///
/// `check`: a compute shader compiled with the shared memory check
/// (shared_check.rs). Should the checked compile fail where the plain
/// one would not, the plain one is used and the log says so: the check
/// is a diagnostic, never a reason a pipeline cannot be made.
fn compile_full(module: &ShaderModule, layout: &PipelineLayout, spec: &[(u32, u64)], compute: bool, check: bool,
                sampling: Sampling) -> Result<Made, vk::Result> {
    let bind = |set: u32, binding: u32, kind: shader::Kind| -> Option<(u8, u16)> {
        match kind {
            shader::Kind::Texture => {
                let slot = layout.sets.get(set as usize)?.find(binding)?;
                (is_texture_word(slot.kind) && set < 4).then_some(((1 + set) as u8, slot.offset as u16))
            }
            shader::Kind::Push => Some((0, 0)),
            // A storage buffer's sixteen bytes (address, range) in its
            // set's memory, the set's constant buffer.
            shader::Kind::Storage => {
                let slot = layout.sets.get(set as usize)?.find(binding)?;
                let storage = slot.kind == vk::DescriptorType::STORAGE_BUFFER
                    || slot.kind == vk::DescriptorType::STORAGE_BUFFER_DYNAMIC;
                (storage && set < 4).then_some(((1 + set) as u8, slot.offset as u16))
            }
            // A uniform buffer's sixteen bytes, the same way, for one
            // read by address.
            shader::Kind::UniformMemory => {
                let slot = layout.sets.get(set as usize)?.find(binding)?;
                (is_uniform_buffer(slot.kind) && set < 4).then_some(((1 + set) as u8, slot.offset as u16))
            }
            // A dynamic buffer's offset (storage or uniform): a word of
            // slot 0, past the push constants, which binding the set
            // writes.
            shader::Kind::DynamicOffset => {
                let d = layout.dynamic.iter().find(|d| d.set == set && d.binding == binding)?;
                Some((0, (draw::DYNAMIC_AT as usize + 4 * d.first) as u16))
            }
            shader::Kind::Uniform => {
                // An inline uniform block: its bytes in its set's memory,
                // the set's constant buffer, from the binding's offset.
                if let Some(slot) = layout.sets.get(set as usize).and_then(|s| s.find(binding)) {
                    if slot.kind == vk::DescriptorType::INLINE_UNIFORM_BLOCK {
                        return (set < 4).then_some(((1 + set) as u8, slot.offset as u16));
                    }
                }
                let b = layout.buffers.iter().find(|b| b.set == set && b.binding == binding)?;
                // Every element in a constant buffer slot, or none: a
                // grid has the QMD's eight, a graphics stage sixteen.
                let slots = if compute { COMPUTE_SLOTS - draw::BUFFER_SLOT as usize } else { draw::BUFFERS };
                if b.first + b.count as usize > slots {
                    return None;
                }
                Some(((draw::BUFFER_SLOT as usize + b.first) as u8, 0))
            }
        }
    };
    // VKCOMPUTE step 12's experiment (shader::Options::bar_bit80), asked
    // for by a specialization constant no shader declares - as are the
    // others: the shared memory form, a compile that holds its values
    // instead of making them again where they are read, and a register
    // count declared higher than the code needs.
    let plain = shader::Options {
        bar_bit80: spec.iter().any(|&(id, v)| id == shader::BAR_BIT80_SPEC_ID && v != 0),
        shared_plain: spec.iter().any(|&(id, v)| id == shader::SHARED_PLAIN_SPEC_ID && v != 0),
        hold: !RELIEF || spec.iter().any(|&(id, v)| id == shader::NO_RELIEF_SPEC_ID && v != 0),
        registers: spec.iter().find(|s| s.0 == shader::REGISTERS_SPEC_ID).map_or(0, |s| s.1.min(255) as u8),
        samples: sampling.samples as u8,
        force_sample_shading: sampling.forced,
        passes: sampling.passes as u8,
        ..shader::Options::default()
    };
    let checked = shader::Options { shared_check: check, ..plain };
    let began = unsafe { crate::device::GetTickCount() };
    let compiled = match shader::compile_options(&module.spirv, &bind, spec, checked) {
        Err(why) if check => {
            log!("vulkan: a compute shader not compiled with the shared memory check ({why}); compiled without it");
            shader::compile_options(&module.spirv, &bind, spec, plain)
        }
        other => other,
    };
    let why = match compiled {
        Ok(c) => {
            let n = DUMPS.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
            let compiled_ms = unsafe { crate::device::GetTickCount() }.wrapping_sub(began);
            let bytes = c.bytes();
            if DUMP_FILES {
                dump(n, module, layout, spec, &bytes);
            }
            // What a pipeline's start costs, split: the compile, and the
            // dump's three files on the stick (a game's startup is
            // hundreds of these, 2026-12-27).
            let dumped_ms = unsafe { crate::device::GetTickCount() }.wrapping_sub(began).wrapping_sub(compiled_ms);
            log!("vulkan: compiled a {:?} shader: {} instructions, {} registers (dump {n}) in {compiled_ms} ms, \
                  dumped in {dumped_ms} ms", c.stage, c.code.len() / 4, c.registers);
            return Ok(Made { code: bytes, registers: c.registers, compute: c.compute, writes_layer: c.writes_layer,
                             color_outputs: c.color_outputs, per_sample: c.per_sample, dump: n,
                             sites: c.shared_sites });
        }
        Err(why) => why,
    };
    let bytes: Vec<u8> = module.spirv.iter().flat_map(|w| w.to_le_bytes()).collect();
    match KNOWN.iter().find(|k| k.0 == bytes.as_slice() && spec.is_empty()) {
        Some(&(_, code, registers)) => {
            log!("vulkan: the compiler refused a shader ({why}); using NVK's capture of it");
            // The captured pixel shader writes location 0's four
            // components (tri.frag); the header says so (OMAP_TARGET).
            let omap = if code.len() >= 76 { u32::from_le_bytes([code[72], code[73], code[74], code[75]]) } else { 0 };
            Ok(Made { code: code.to_vec(), registers, compute: None, writes_layer: false, color_outputs: omap,
                      per_sample: false, dump: u32::MAX, sites: Vec::new() })
        }
        None => {
            log!("vulkan: a shader of {} words of SPIR-V not compiled: {why}", module.spirv.len());
            Err(vk::Result::ERROR_INVALID_SHADER_NV)
        }
    }
}

/// One of the driver's own shaders - a resolve's (cmd's `resolve`) -
/// compiled as a pipeline's are, with the bindings the driver gives it,
/// and placed: where its code is, its registers, its prefetch. Said in
/// the log like any other compile; None, and why, if it cannot be made.
pub(crate) fn compile_own(dev: &mut crate::device::Device, spirv: &[u8], bind: shader::Bindings<'_>,
                          stage: vk::ShaderStageFlags) -> Option<(u64, u32, u32)> {
    let words: Vec<u32> = spirv.chunks_exact(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
    match shader::compile_options(&words, bind, &[], shader::Options::default()) {
        Ok(c) => {
            let n = DUMPS.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
            let bytes = c.bytes();
            let va = dev.place_code(&bytes)?;
            log!("vulkan: compiled one of the driver's own shaders (stage {:#x}): {} instructions, {} registers \
                  (dump {n}), its code at {va:#x}", stage.as_raw(), c.code.len() / 4, c.registers);
            crate::note_code(va, bytes.len(), 128, n, stage.as_raw());
            Some((va, c.registers, shaders::prefetch(bytes.len())))
        }
        Err(why) => {
            log!("vulkan: one of the driver's own shaders (stage {:#x}) not compiled: {why}", stage.as_raw());
            None
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkDestroyShaderModule(_d: vk::Device, m: vk::ShaderModule, _: *const Callbacks) {
    unsafe { release::<_, ShaderModule>(m) };
}

/// The sets' shapes, copied: a layout outlives nothing it was made of.
/// And where each uniform buffer binding goes: the constant buffer
/// slots, in order of set, binding and element - as many as a stage
/// has (`draw::BUFFERS`; a grid fewer), the rest read by address.
pub struct PipelineLayout {
    pub sets: Vec<Shape>,
    pub buffers: Vec<UniformBinding>,
    /// Dynamic buffers, storage and uniform, in order of set, binding
    /// and element: element `e` of one takes word `first + e` of the
    /// offsets in slot 0 (draw::DYNAMIC_AT), which a shader that reads
    /// the buffer by address adds to its address. (A uniform buffer in
    /// a constant buffer slot has its offset applied where it is bound
    /// instead, and does not read the word.)
    pub dynamic: Vec<UniformBinding>,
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
    let mut dynamic = Vec::new();
    let mut next = 0usize;
    let mut next_dynamic = 0usize;
    for (s, shape) in sets.iter().enumerate() {
        for slot in &shape.slots {
            if is_uniform_buffer(slot.kind) {
                buffers.push(UniformBinding {
                    set: s as u32, binding: slot.binding, first: next, count: slot.count,
                });
                next += slot.count as usize;
            }
            if slot.kind == vk::DescriptorType::STORAGE_BUFFER_DYNAMIC
                || slot.kind == vk::DescriptorType::UNIFORM_BUFFER_DYNAMIC
            {
                dynamic.push(UniformBinding {
                    set: s as u32, binding: slot.binding, first: next_dynamic, count: slot.count,
                });
                next_dynamic += slot.count as usize;
            }
        }
    }
    // The limits say 30 of each (maxDescriptorSet*BuffersDynamic): the
    // words slot 0 holds for them.
    if next_dynamic > draw::DYNAMIC_WORDS {
        log!("vulkan: a pipeline layout of {next_dynamic} dynamic buffers - {} are held here",
             draw::DYNAMIC_WORDS);
        return vk::Result::ERROR_INITIALIZATION_FAILED;
    }
    unsafe { *out = handle(PipelineLayout { sets, buffers, dynamic }) };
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
    /// The vertex, geometry and fragment shaders' dump numbers (u32::MAX
    /// for none, or NVK's capture): how the frame capture's trace names
    /// a draw's shaders.
    pub dumps: [u32; 3],
    /// The geometry shader, if the pipeline has one.
    pub gs: Option<(u64, u32, u32)>,
    /// The last stage before the rasterizer (the geometry shader, or
    /// else the vertex shader) writes the layer: SET_RT_LAYER takes it
    /// from the shader.
    pub writes_layer: bool,
    /// The vertex shader reads a draw parameter (InstanceIndex, the
    /// base vertex or instance, the draw index): each draw writes them.
    pub draw_params: bool,
    pub fs: (u64, u32, u32),
    /// Each vertex binding's stride and instance divisor (zero: per
    /// vertex), by binding number; None for a binding not described.
    /// A stride of None in a described binding: dynamic, from
    /// vkCmdBindVertexBuffers2.
    pub bindings: [Option<(Option<u32>, u32)>; draw::STREAMS],
    pub attributes: [u32; draw::ATTRIBUTES],
    pub topology: (u32, u32),
    pub restart: bool,
    /// The pixel shader asked for early depth and stencil tests
    /// (`early_fragment_tests`): SET_API_MANDATED_EARLY_Z.
    pub early_z: bool,
    /// Each colour attachment's format (UNDEFINED: none), as the
    /// pipeline was made for.
    pub colors: [vk::Format; MAX_TARGETS],
    /// How its pixels meet the colour targets; the blend constant is the
    /// command buffer's where `dynamic_constants`.
    pub blend: Blend,
    /// rasterizationSamples: one or four - what the attachments it draws
    /// into must have (a draw into others says so and draws with theirs).
    pub samples: u32,
    pub dynamic_constants: bool,
    pub viewport: Option<vk::Viewport>,
    pub scissor: Option<vk::Rect2D>,
    pub cull: Option<(vk::CullModeFlags, vk::FrontFace)>,
    /// The depth and stencil state it fixes, and which of it (`dynamic::*`
    /// bits) the command buffer sets instead.
    pub depth: DepthStencil,
    pub depth_dynamic: u32,
    /// Depth clamped to the viewport's range, and clipped by the
    /// geometry clipper - VK_EXT_depth_clip_enable's state, or clipping
    /// wherever clamping is off.
    pub clamp: bool,
    pub clip: bool,
}

/// The depth and stencil tests and depth bias, as a pipeline or a
/// command buffer holds them, in Vulkan's own values.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct DepthStencil {
    pub test: bool,
    pub write: bool,
    pub compare: u32,
    pub bounds_test: bool,
    pub bounds: (f32, f32),
    pub stencil_test: bool,
    pub front: Face,
    pub back: Face,
    pub bias: bool,
    /// Constant, clamp, slope.
    pub bias_factors: [f32; 3],
}

impl DepthStencil {
    /// Everything off: a pipeline with no depth-stencil state.
    pub const OFF: DepthStencil = DepthStencil {
        test: false, write: false, compare: vk::CompareOp::ALWAYS.as_raw() as u32, bounds_test: false,
        bounds: (0.0, 1.0), stencil_test: false, front: Face::KEEP, back: Face::KEEP, bias: false,
        bias_factors: [0.0; 3],
    };

    /// The pipeline's values, with what it leaves dynamic taken from the
    /// command buffer's.
    pub fn with_dynamic(&self, mask: u32, cb: &DepthStencil) -> DepthStencil {
        use dynamic::*;
        let pick = |bit: u32| mask & bit != 0;
        let mut d = *self;
        if pick(TEST) { d.test = cb.test; }
        if pick(WRITE) { d.write = cb.write; }
        if pick(COMPARE) { d.compare = cb.compare; }
        if pick(BOUNDS_TEST) { d.bounds_test = cb.bounds_test; }
        if pick(BOUNDS) { d.bounds = cb.bounds; }
        if pick(STENCIL_TEST) { d.stencil_test = cb.stencil_test; }
        for (face, from) in [(&mut d.front, &cb.front), (&mut d.back, &cb.back)] {
            if pick(STENCIL_OP) {
                face.fail = from.fail;
                face.pass = from.pass;
                face.depth_fail = from.depth_fail;
                face.compare = from.compare;
            }
            if pick(COMPARE_MASK) { face.compare_mask = from.compare_mask; }
            if pick(WRITE_MASK) { face.write_mask = from.write_mask; }
            if pick(REFERENCE) { face.reference = from.reference; }
        }
        if pick(BIAS_ENABLE) { d.bias = cb.bias; }
        if pick(BIAS) { d.bias_factors = cb.bias_factors; }
        d
    }
}

pub use nvpush::depth::Face;

/// Which depth and stencil state a pipeline leaves to the command
/// buffer: one bit for each piece the Vulkan dynamic states name.
pub mod dynamic {
    pub const TEST: u32 = 1 << 0;
    pub const WRITE: u32 = 1 << 1;
    pub const COMPARE: u32 = 1 << 2;
    pub const BOUNDS_TEST: u32 = 1 << 3;
    pub const BOUNDS: u32 = 1 << 4;
    pub const STENCIL_TEST: u32 = 1 << 5;
    pub const STENCIL_OP: u32 = 1 << 6;
    pub const COMPARE_MASK: u32 = 1 << 7;
    pub const WRITE_MASK: u32 = 1 << 8;
    pub const REFERENCE: u32 = 1 << 9;
    pub const BIAS_ENABLE: u32 = 1 << 10;
    pub const BIAS: u32 = 1 << 11;
}

/// A face's stencil state from the pipeline's.
fn face(s: &vk::StencilOpState) -> Face {
    Face {
        fail: s.fail_op.as_raw() as u32, pass: s.pass_op.as_raw() as u32,
        depth_fail: s.depth_fail_op.as_raw() as u32, compare: s.compare_op.as_raw() as u32,
        compare_mask: s.compare_mask, write_mask: s.write_mask, reference: s.reference,
    }
}

/// The pipeline's depth and stencil state, and which of it is dynamic.
fn depth_stencil(info: &vk::GraphicsPipelineCreateInfo<'_>, dynamic: &[vk::DynamicState])
                 -> (DepthStencil, u32) {
    use vk::DynamicState as D;
    let mut mask = 0;
    for (state, bit) in [
        (D::DEPTH_TEST_ENABLE, dynamic::TEST), (D::DEPTH_WRITE_ENABLE, dynamic::WRITE),
        (D::DEPTH_COMPARE_OP, dynamic::COMPARE), (D::DEPTH_BOUNDS_TEST_ENABLE, dynamic::BOUNDS_TEST),
        (D::DEPTH_BOUNDS, dynamic::BOUNDS), (D::STENCIL_TEST_ENABLE, dynamic::STENCIL_TEST),
        (D::STENCIL_OP, dynamic::STENCIL_OP), (D::STENCIL_COMPARE_MASK, dynamic::COMPARE_MASK),
        (D::STENCIL_WRITE_MASK, dynamic::WRITE_MASK), (D::STENCIL_REFERENCE, dynamic::REFERENCE),
        (D::DEPTH_BIAS_ENABLE, dynamic::BIAS_ENABLE), (D::DEPTH_BIAS, dynamic::BIAS),
    ] {
        if dynamic.contains(&state) {
            mask |= bit;
        }
    }
    let mut d = DepthStencil::OFF;
    if let Some(ds) = unsafe { info.p_depth_stencil_state.as_ref() } {
        d.test = ds.depth_test_enable == vk::TRUE;
        d.write = ds.depth_write_enable == vk::TRUE;
        d.compare = ds.depth_compare_op.as_raw() as u32;
        d.bounds_test = ds.depth_bounds_test_enable == vk::TRUE;
        d.bounds = (ds.min_depth_bounds, ds.max_depth_bounds);
        d.stencil_test = ds.stencil_test_enable == vk::TRUE;
        d.front = face(&ds.front);
        d.back = face(&ds.back);
    }
    if let Some(rs) = unsafe { info.p_rasterization_state.as_ref() } {
        d.bias = rs.depth_bias_enable == vk::TRUE;
        d.bias_factors = [rs.depth_bias_constant_factor, rs.depth_bias_clamp, rs.depth_bias_slope_factor];
    }
    (d, mask)
}

/// Depth clamp, and depth clip: VK_EXT_depth_clip_enable's state when
/// chained, else clipping exactly when not clamping (Vulkan's rule).
fn clamp_and_clip(info: &vk::GraphicsPipelineCreateInfo<'_>) -> (bool, bool) {
    let Some(rs) = (unsafe { info.p_rasterization_state.as_ref() }) else { return (false, true) };
    let clamp = rs.depth_clamp_enable == vk::TRUE;
    let mut clip = !clamp;
    let mut next = rs.p_next as *const vk::BaseInStructure<'_>;
    while !next.is_null() {
        unsafe {
            if (*next).s_type == vk::StructureType::PIPELINE_RASTERIZATION_DEPTH_CLIP_STATE_CREATE_INFO_EXT {
                clip = (*(next as *const vk::PipelineRasterizationDepthClipStateCreateInfoEXT<'_>))
                    .depth_clip_enable == vk::TRUE;
            }
            next = (*next).p_next;
        }
    }
    (clamp, clip)
}

fn topology(t: vk::PrimitiveTopology) -> Option<(u32, u32)> {
    Some(match t {
        vk::PrimitiveTopology::POINT_LIST => draw::TOPOLOGY_POINTS,
        vk::PrimitiveTopology::LINE_LIST => draw::TOPOLOGY_LINES,
        vk::PrimitiveTopology::LINE_STRIP => draw::TOPOLOGY_LINE_STRIP,
        vk::PrimitiveTopology::TRIANGLE_LIST => draw::TOPOLOGY_TRIANGLES,
        vk::PrimitiveTopology::TRIANGLE_STRIP => draw::TOPOLOGY_TRIANGLE_STRIP,
        vk::PrimitiveTopology::TRIANGLE_FAN => draw::TOPOLOGY_TRIANGLE_FAN,
        vk::PrimitiveTopology::LINE_LIST_WITH_ADJACENCY => draw::TOPOLOGY_LINES_ADJACENCY,
        vk::PrimitiveTopology::LINE_STRIP_WITH_ADJACENCY => draw::TOPOLOGY_LINE_STRIP_ADJACENCY,
        vk::PrimitiveTopology::TRIANGLE_LIST_WITH_ADJACENCY => draw::TOPOLOGY_TRIANGLES_ADJACENCY,
        vk::PrimitiveTopology::TRIANGLE_STRIP_WITH_ADJACENCY => draw::TOPOLOGY_TRIANGLE_STRIP_ADJACENCY,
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

/// The pipeline's colour formats, from its VkPipelineRenderingCreateInfo
/// (dynamic rendering - the only kind here): up to eight, each one the
/// colour target speaks or UNDEFINED; a depth or stencil format the zeta
/// target does not speak is refused.
fn rendering(info: &vk::GraphicsPipelineCreateInfo<'_>) -> Result<[vk::Format; MAX_TARGETS], vk::Result> {
    let mut formats = [vk::Format::UNDEFINED; MAX_TARGETS];
    let mut next = info.p_next as *const vk::BaseInStructure<'_>;
    while !next.is_null() {
        unsafe {
            if (*next).s_type == vk::StructureType::PIPELINE_RENDERING_CREATE_INFO {
                let r = &*(next as *const vk::PipelineRenderingCreateInfo<'_>);
                if r.color_attachment_count as usize > MAX_TARGETS {
                    log!("vulkan: a pipeline drawing into {} colour attachments - {MAX_TARGETS} here",
                         r.color_attachment_count);
                    return Err(vk::Result::ERROR_FEATURE_NOT_PRESENT);
                }
                for (i, f) in formats.iter_mut().enumerate().take(r.color_attachment_count as usize) {
                    *f = *r.p_color_attachment_formats.add(i);
                    if *f != vk::Format::UNDEFINED && format::info(*f).and_then(|i| i.target).is_none() {
                        log!("vulkan: a pipeline drawing format {} - not a colour target here", f.as_raw());
                        return Err(vk::Result::ERROR_FORMAT_NOT_SUPPORTED);
                    }
                }
                for f in [r.depth_attachment_format, r.stencil_attachment_format] {
                    if f != vk::Format::UNDEFINED && format::info(f).and_then(|i| i.zeta).is_none() {
                        log!("vulkan: a pipeline with depth or stencil format {} - not a depth target here",
                             f.as_raw());
                        return Err(vk::Result::ERROR_FORMAT_NOT_SUPPORTED);
                    }
                }
                return Ok(formats);
            }
            next = (*next).p_next;
        }
    }
    Ok(formats)
}

/// The pipeline's colour blend and multisample state as the draw sends
/// it (nvpush's `blend`), Vulkan's rules applied here:
///
/// - each attachment's equation and write mask, attachment by attachment
///   (independentBlend); a write mask is also narrowed to the components
///   the pixel shader writes - Vulkan leaves the rest undefined, and
///   unwritten is the definite answer;
/// - an attachment of no format writes nothing; blending is off for a
///   format that cannot blend (integer - `format::features` does not
///   report COLOR_ATTACHMENT_BLEND for it, so asking is invalid usage);
/// - a logic op turns blending off for every attachment, as Vulkan says
///   ("blending of all attachments is treated as if it were disabled");
/// - the blend constant, from the pipeline unless dynamic;
/// - alpha to coverage, and the sample mask's first word: bit s for
///   sample s of every pixel (maxSampleMaskWords is one; a pipeline with
///   no mask writes every sample). Alpha to one is not reported
///   (alphaToOne) and not done;
/// - how many times the pixel shader runs for a pixel is `create_one`'s
///   to add, once the shader is compiled.
fn blend_state(info: &vk::GraphicsPipelineCreateInfo<'_>, formats: &[vk::Format; MAX_TARGETS], outputs: u32,
               dynamic: &[vk::DynamicState]) -> Blend {
    use crate::{once, Once};
    let mut b = Blend::OPAQUE;
    for (i, t) in b.targets.iter_mut().enumerate() {
        if formats[i] == vk::Format::UNDEFINED {
            t.write = 0;
        }
    }
    // Both pointers are ignored - may be anything - when rasterization is
    // discarded, and the blend state also when there is no colour
    // attachment: read only when they mean something.
    let discard = unsafe { info.p_rasterization_state.as_ref() }
        .is_some_and(|r| r.rasterizer_discard_enable == vk::TRUE)
        && !dynamic.contains(&vk::DynamicState::RASTERIZER_DISCARD_ENABLE);
    let colour = formats.iter().any(|f| *f != vk::Format::UNDEFINED);
    let cb = if discard || !colour { None } else { unsafe { info.p_color_blend_state.as_ref() } };
    if let Some(cb) = cb {
        b.logic = cb.logic_op_enable == vk::TRUE;
        b.logic_op = cb.logic_op.as_raw() as u32;
        if !dynamic.contains(&vk::DynamicState::BLEND_CONSTANTS) {
            b.constants = cb.blend_constants.map(f32::to_bits);
        }
        let n = (cb.attachment_count as usize).min(MAX_TARGETS);
        for i in 0..n {
            let a = unsafe { &*cb.p_attachments.add(i) };
            let blendable = format::features(formats[i]).1.contains(vk::FormatFeatureFlags2::COLOR_ATTACHMENT_BLEND);
            let mut enable = a.blend_enable == vk::TRUE && !b.logic && formats[i] != vk::Format::UNDEFINED;
            if enable && !blendable {
                once(Once::BlendFormat, "vulkan: a pipeline blending into a format that cannot blend - drawn \
                                         without blending");
                enable = false;
            }
            b.targets[i] = Target {
                enable,
                src_color: a.src_color_blend_factor.as_raw() as u32,
                dst_color: a.dst_color_blend_factor.as_raw() as u32,
                color_op: a.color_blend_op.as_raw() as u32,
                src_alpha: a.src_alpha_blend_factor.as_raw() as u32,
                dst_alpha: a.dst_alpha_blend_factor.as_raw() as u32,
                alpha_op: a.alpha_blend_op.as_raw() as u32,
                write: if formats[i] == vk::Format::UNDEFINED { 0 } else { a.color_write_mask.as_raw() & 0xf },
            };
            let src1 = [a.src_color_blend_factor, a.dst_color_blend_factor, a.src_alpha_blend_factor,
                        a.dst_alpha_blend_factor].iter().any(|f| nvpush::blend::is_src1(f.as_raw() as u32));
            if enable && src1 && (i != 0 || outputs & 0xf0 == 0 || formats[1..].iter().any(|f| *f != vk::Format::UNDEFINED)) {
                once(Once::DualSource, "vulkan: a dual-source blend that is not attachment 0 alone with a pixel \
                                        shader writing location 0 index 1 - its second colour is undefined");
            }
        }
        for i in n..MAX_TARGETS {
            b.targets[i].write = 0;
        }
    }
    // Only what the pixel shader writes (target i's four bits).
    for (i, t) in b.targets.iter_mut().enumerate() {
        t.write &= (outputs >> (4 * i)) & 0xf;
    }
    let ms = if discard { None } else { unsafe { info.p_multisample_state.as_ref() } };
    if let Some(ms) = ms {
        b.alpha_to_coverage = ms.alpha_to_coverage_enable == vk::TRUE;
        if ms.alpha_to_one_enable == vk::TRUE {
            once(Once::AlphaToOne, "vulkan: a pipeline with alpha to one - not reported, not done");
        }
        if let Some(mask) = unsafe { ms.p_sample_mask.as_ref() } {
            b.sample_mask = *mask & 0xffff;
        }
    }
    b
}

/// What the pipeline's multisample state says of samples: its
/// rasterizationSamples - one or four, the counts images are made with
/// (`format::sample_counts`) - and its sample shading: whether asked for,
/// and how many runs of the pixel shader a pixel minSampleShading comes
/// to. A pipeline that discards rasterization has none to say (the
/// pointer is ignored): one sample, no sample shading.
fn sampling(info: &vk::GraphicsPipelineCreateInfo<'_>, dynamic: &[vk::DynamicState]) -> Result<Sampling, vk::Result> {
    let discard = unsafe { info.p_rasterization_state.as_ref() }
        .is_some_and(|r| r.rasterizer_discard_enable == vk::TRUE)
        && !dynamic.contains(&vk::DynamicState::RASTERIZER_DISCARD_ENABLE);
    let Some(ms) = (if discard { None } else { unsafe { info.p_multisample_state.as_ref() } }) else {
        return Ok(Sampling { samples: 1, forced: false, passes: 1 });
    };
    let samples = match ms.rasterization_samples {
        vk::SampleCountFlags::TYPE_1 => 1,
        vk::SampleCountFlags::TYPE_4 => 4,
        other => {
            log!("vulkan: a pipeline of {} samples - one and four are drawn here", other.as_raw());
            return Err(vk::Result::ERROR_FEATURE_NOT_PRESENT);
        }
    };
    let forced = ms.sample_shading_enable == vk::TRUE;
    let passes = if forced { shader::shading_passes(samples, ms.min_sample_shading) } else { 1 };
    Ok(Sampling { samples, forced, passes })
}

/// Fixed-function state the draw does not do yet, said once each, so a
/// picture that is wrong is never wrong in silence.
fn unsupported_state(info: &vk::GraphicsPipelineCreateInfo<'_>) {
    use crate::{once, Once};
    unsafe {
        if let Some(rs) = info.p_rasterization_state.as_ref() {
            if rs.polygon_mode != vk::PolygonMode::FILL {
                once(Once::PolygonMode, "vulkan: a pipeline drawing lines or points of polygons - \
                                         not done yet, they fill");
            }
        }
    }
}

/// Whether SPIR-V declares a built-in that is a draw parameter:
/// InstanceIndex (43), BaseVertex (4424), BaseInstance (4425),
/// DrawIndex (4426) - OpDecorate x BuiltIn n.
fn reads_draw_params(spirv: &[u32]) -> bool {
    let mut i = 5;
    while i < spirv.len() {
        let (op, n) = (spirv[i] & 0xffff, (spirv[i] >> 16) as usize);
        if n == 0 {
            break;
        }
        if op == 71 && n >= 4 && spirv[i + 2] == 11 && matches!(spirv[i + 3], 43 | 4424 | 4425 | 4426) {
            return true;
        }
        i += n;
    }
    false
}

/// Whether a module asks for the depth and stencil tests before its
/// pixel shader runs: OpExecutionMode EarlyFragmentTests (9) - D3D's
/// [earlydepthstencil], which a pixel shader writing UAVs relies on so
/// that fragments the depth test kills write nothing.
fn early_fragment_tests(spirv: &[u32]) -> bool {
    let mut i = 5;
    while i < spirv.len() {
        let (op, n) = (spirv[i] & 0xffff, (spirv[i] >> 16) as usize);
        if n == 0 {
            break;
        }
        if op == 16 && n >= 3 && spirv[i + 2] == 9 {
            return true;
        }
        i += n;
    }
    false
}

unsafe fn create_one(dev: &mut crate::device::Device, info: &vk::GraphicsPipelineCreateInfo<'_>)
                     -> Result<Pipeline, vk::Result> {
    let empty = PipelineLayout { sets: Vec::new(), buffers: Vec::new(), dynamic: Vec::new() };
    let layout = match unsafe { object::<_, PipelineLayout>(info.layout) } {
        Some(l) => &*l,
        None => &empty,
    };
    let mut vs = None;
    let mut fs = None;
    let mut gs = None;
    let mut dumps = [u32::MAX; 3];
    let (mut vs_layer, mut gs_layer) = (false, false);
    let mut draw_params = false;
    let mut early_z = false;
    let mut outputs = 0u32;
    let mut per_sample = false;
    let mut dynamic: Vec<vk::DynamicState> = Vec::new();
    if let Some(d) = unsafe { info.p_dynamic_state.as_ref() } {
        for i in 0..d.dynamic_state_count as usize {
            dynamic.push(unsafe { *d.p_dynamic_states.add(i) });
        }
    }
    // What the pixel shader is compiled for: the samples, and the sample
    // shading the pipeline asks for.
    let sampling = sampling(info, &dynamic)?;
    for s in 0..info.stage_count as usize {
        let stage = unsafe { &*info.p_stages.add(s) };
        if ![vk::ShaderStageFlags::VERTEX, vk::ShaderStageFlags::GEOMETRY, vk::ShaderStageFlags::FRAGMENT]
            .contains(&stage.stage)
        {
            log!("vulkan: a pipeline with a {:#x} stage - vertex, geometry and fragment shaders are \
                  drawn here, tessellation not yet", stage.stage.as_raw());
            return Err(vk::Result::ERROR_FEATURE_NOT_PRESENT);
        }
        let Some(module) = stage_module(stage) else {
            log!("vulkan: a pipeline stage with no module and no SPIR-V chained");
            return Err(vk::Result::ERROR_INVALID_SHADER_NV);
        };
        let spec = specialization(unsafe { stage.p_specialization_info.as_ref() });
        let c = compile(&module, layout, &spec, sampling)?;
        let Some(va) = dev.place_code(&c.code) else { return Err(vk::Result::ERROR_OUT_OF_DEVICE_MEMORY) };
        log!("vulkan: stage {:#x}'s code ({} bytes) at {:#x}", stage.stage.as_raw(), c.code.len(), va);
        // A graphics stage's blob is its 128-byte program header, then
        // the instructions.
        crate::note_code(va, c.code.len(), 128, c.dump, stage.stage.as_raw());
        let shader = (va, c.registers, shaders::prefetch(c.code.len()));
        let k = [vk::ShaderStageFlags::VERTEX, vk::ShaderStageFlags::GEOMETRY].iter()
            .position(|s| *s == stage.stage).unwrap_or(2);
        dumps[k] = c.dump;
        if stage.stage == vk::ShaderStageFlags::VERTEX {
            draw_params = reads_draw_params(&module.spirv);
            vs_layer = c.writes_layer;
            vs = Some(shader);
        } else if stage.stage == vk::ShaderStageFlags::GEOMETRY {
            gs_layer = c.writes_layer;
            gs = Some(shader);
        } else {
            early_z = early_fragment_tests(&module.spirv);
            outputs = c.color_outputs;
            per_sample = c.per_sample;
            fs = Some(shader);
        }
    }
    let (Some(vs), Some(fs)) = (vs, fs) else {
        log!("vulkan: a pipeline needs a vertex and a fragment shader");
        return Err(vk::Result::ERROR_INITIALIZATION_FAILED);
    };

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
                Some(v) if loc < draw::ATTRIBUTES && desc.offset <= 2047 => {
                    attributes[loc] = v.attribute(desc.binding, desc.offset);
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

    let colors = rendering(info)?;
    let mut blend = blend_state(info, &colors, outputs, &dynamic);
    let samples = sampling.samples;
    // How many times the pixel shader runs for a pixel: once a sample
    // for one that reads which sample it is or where, or has an input
    // interpolated at the sample, whatever the pipeline says (Vulkan:
    // such a shader is shaded per sample); else as often as the
    // pipeline's sample shading asks; else once. NVK's rule for its
    // SET_ANTI_ALIAS macro (nvk_shader.c: mss 1 for uses_sample_shading,
    // minSampleShading for sample_shading_enable, 0 otherwise).
    blend.passes = if per_sample { samples } else if sampling.forced { sampling.passes } else { 1 };
    if blend.passes > 1 {
        log!("vulkan: a pipeline whose pixel shader runs {} times a pixel of {samples} samples ({})", blend.passes,
             if per_sample { "it reads its sample" } else { "sample shading asked for" });
    }
    let dynamic_constants = is_dynamic(vk::DynamicState::BLEND_CONSTANTS);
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
    let (depth, depth_dynamic) = depth_stencil(info, &dynamic);
    let (clamp, clip) = clamp_and_clip(info);
    // The layer comes from the last stage before the rasterizer: with a
    // geometry shader, a layer the vertex shader writes is its input.
    let writes_layer = if gs.is_some() { gs_layer } else { vs_layer };
    Ok(Pipeline { vs, dumps, gs, writes_layer, draw_params, fs, bindings, attributes, topology, restart, early_z, colors,
                  blend, samples, dynamic_constants, viewport, scissor, cull, depth, depth_dynamic, clamp, clip })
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
            Ok(p) => unsafe { *out.add(n) = handle(AnyPipeline::Graphics(p)) },
            Err(e) => {
                // Why is the line above this one. This one is the same
                // words every time, to be looked for: DXVK goes on
                // without the pipeline and leaves out every draw that
                // would have used it, which is how Chrome came to draw
                // everything but its text.
                log!("vulkan: a graphics pipeline was refused (result {}) - whatever the program would have \
                      drawn with it is not drawn", e.as_raw());
                unsafe { *out.add(n) = vk::Pipeline::null() };
                result = e;
            }
        }
    }
    result
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkDestroyPipeline(_d: vk::Device, p: vk::Pipeline, _: *const Callbacks) {
    unsafe { release::<_, AnyPipeline>(p) };
}

/// What a pipeline handle names: graphics or compute.
pub enum AnyPipeline {
    Graphics(Pipeline),
    Compute(ComputePipeline),
}

/// What a dispatch needs from its pipeline: the code (no header in
/// front - the QMD names it), the registers a thread takes, and the
/// workgroup's size, shared memory and barrier use; and its dump
/// number, which a dispatch hands the shared memory check as its tag.
pub struct ComputePipeline {
    pub code: u64,
    pub registers: u32,
    pub info: shader::ComputeInfo,
    pub dump: u32,
}

unsafe fn create_compute(dev: &mut crate::device::Device, info: &vk::ComputePipelineCreateInfo<'_>)
                         -> Result<ComputePipeline, vk::Result> {
    if dev.compute == 0 {
        log!("vulkan: a compute pipeline, and the kernel gave this channel no compute object");
        return Err(vk::Result::ERROR_FEATURE_NOT_PRESENT);
    }
    let empty = PipelineLayout { sets: Vec::new(), buffers: Vec::new(), dynamic: Vec::new() };
    let layout = match unsafe { object::<_, PipelineLayout>(info.layout) } {
        Some(l) => &*l,
        None => &empty,
    };
    let Some(module) = stage_module(&info.stage) else {
        log!("vulkan: a compute pipeline stage with no module and no SPIR-V chained");
        return Err(vk::Result::ERROR_INVALID_SHADER_NV);
    };
    let spec = specialization(unsafe { info.stage.p_specialization_info.as_ref() });
    let check = dev.shared_check.1 != 0
        && !spec.iter().any(|&(id, v)| id == shader::NO_SHARED_CHECK_SPEC_ID && v != 0);
    let Made { code, registers, compute, dump, sites, .. } =
        compile_full(&module, layout, &spec, true, check, Sampling::default())?;
    let Some(info) = compute else {
        log!("vulkan: a compute pipeline whose shader is not a compute shader");
        return Err(vk::Result::ERROR_INVALID_SHADER_NV);
    };
    if info.shared_bytes > 48 * 1024 {
        log!("vulkan: a compute shader of {} bytes of shared memory - 48 KiB are offered", info.shared_bytes);
        return Err(vk::Result::ERROR_FEATURE_NOT_PRESENT);
    }
    let Some(va) = dev.place_code(&code) else { return Err(vk::Result::ERROR_OUT_OF_DEVICE_MEMORY) };
    log!("vulkan: a compute pipeline: workgroup {:?}, {} bytes shared, barriers {}, {} registers, code at {:#x}",
         info.local_size, info.shared_bytes, info.barriers, registers, va);
    // No header in front of a grid's code: the QMD names it.
    crate::note_code(va, code.len(), 0, dump, vk::ShaderStageFlags::COMPUTE.as_raw());
    // Where each shared memory access is, so a record's site is an
    // instruction of the dump's code: site:instruction, sixteen to a line.
    if !sites.is_empty() {
        log!("vulkan: dump {dump} has {} shared memory access sites (instruction k at byte 16k of its code); \
              site:instruction follows", sites.len());
        for (k, chunk) in sites.chunks(16).enumerate() {
            let mut line = alloc::string::String::new();
            for (j, at) in chunk.iter().enumerate() {
                line.push_str(&alloc::format!(" {}:{at}", 16 * k + j));
            }
            log!("vulkan: dump {dump} sites{line}");
        }
    }
    Ok(ComputePipeline { code: va, registers, info, dump })
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCreateComputePipelines(
    d: vk::Device, _cache: vk::PipelineCache, count: u32,
    infos: *const vk::ComputePipelineCreateInfo<'_>, _: *const Callbacks,
    out: *mut vk::Pipeline,
) -> vk::Result {
    let Some(dev) = (unsafe { device(d) }) else { return vk::Result::ERROR_DEVICE_LOST };
    let mut result = vk::Result::SUCCESS;
    for n in 0..count as usize {
        match unsafe { create_compute(dev, &*infos.add(n)) } {
            Ok(p) => unsafe { *out.add(n) = handle(AnyPipeline::Compute(p)) },
            Err(e) => {
                log!("vulkan: a compute pipeline was refused (result {}) - whatever the program would have \
                      computed with it is not computed", e.as_raw());
                unsafe { *out.add(n) = vk::Pipeline::null() };
                result = e;
            }
        }
    }
    result
}
