//! Command pools and buffers: recording is building pushbuffer words.
//!
//! A command buffer is the words the card will run, built as the program
//! records - nvpush's encodings, the same the desktop uses - and copied
//! into a slot the card can read when the queue submits it. Where each
//! recorded command ends is kept too: a submission larger than a
//! pushbuffer slot is cut only there.
//!
//! The state a draw takes from the command buffer - vertex and index
//! buffers, viewport, scissor, cull mode, descriptor sets, push
//! constants - is held here as recorded, and each draw describes all of
//! it to nvpush. What reaches the card is only what changed: every word
//! for the 3D engine goes through the command buffer's shadow of the
//! engine's state (`nvpush::state`), which drops a run of methods that
//! already hold those values. The shadow forgets everything when the
//! command buffer begins, so a command buffer never depends on what ran
//! before it. `MUNINN_VK_STATE=full` sends everything with every draw
//! instead, as before the shadow; `check` recomputes what the shadow
//! skipped and counts any word it should have sent.
//!
//! A dispatch is a QMD - the grid, the code, the constant buffers -
//! written into card memory the command buffer keeps for the purpose
//! (`Uploads`), with a constant buffer of its own beside it: the push
//! constants as they stand at the dispatch, the group counts, the
//! dynamic storage buffers' offsets. The launch is compute's words on
//! subchannel 1 (nvpush's `compute`). A barrier waits for compute as
//! well as for the 3D engine once the command buffer has dispatched.
//!
//! A pass draws into its attachments' views: the level and layer each
//! view starts at, block-linear for an image of optimal tiling. A linear
//! colour image drawn beside a depth attachment goes through its
//! block-linear shadow (`image::Shadow`): copied in when the pass begins
//! with LOAD, back out when it ends with STORE, by the copy engine - the
//! hardware binds a depth target beside a block-linear colour target
//! only (nvpush's `depth`).
//!
//! Copies are the copy engine's, a rectangle of elements per layer or
//! slice (a compressed format's element is its block); clears are the 3D
//! engine's, a level bound as a layered target and each layer or slice
//! cleared by index, or for a format it cannot draw, the copy engine
//! writing the packed value.
//!
//! A pass into attachments of four samples binds them as nil lays them
//! out - each target's height its rows of samples, its width its row
//! stride in samples - and says the sample layout with the targets
//! (nvpush's `depth::Targets`); the render area, viewports and scissors
//! stay pixels. Every attachment of a pass has the same count, which is
//! the pipeline's rasterizationSamples. A copy between two images of four
//! samples is a rectangle of their samples. A resolve - vkCmdResolveImage,
//! or a pass's resolve attachments when it ends - is `resolve`'s.

use crate::descriptor::{uniform_buffer, DescriptorSet};
use crate::device::{Buffer, Device, Piece, State, COPY_AT, DRAW_AT, PUSH_AT, REPORT_AT, ZERO_AT};
use crate::query::{Event, QueryPool, QueryType, EVENT_RESET, EVENT_SET};
use crate::image::{Image, ImageView, POOL_ENTRIES, SAMPLER_ENTRIES};
use crate::instance::Callbacks;
use crate::pipeline::{AnyPipeline, ComputePipeline, DepthStencil, Pipeline, PipelineLayout, COMPUTE_SLOTS};
use crate::{format, handle, log, object, once, release, Once};
use alloc::vec::Vec;
use ash::vk;
use core::ffi::c_void;
use alloc::boxed::Box;
use core::sync::atomic::Ordering::Relaxed;
use nvpush::blend::MAX_TARGETS;
use nvpush::depth::{self as zdepth, Color, Side, Targets, Zeta};
use nvpush::image::Dim;
use nvpush::gpfifo::{draw, ClearTarget};
use nvpush::report;
use nvpush::state::{Recorder, Shadow};

mod resolve;
pub use resolve::Programs as ResolvePrograms;

pub struct CommandPool {
    device: *mut Device,
}

/// Card memory a command buffer writes as it records - each dispatch's
/// QMD and constant buffer - in chunks, handed out in order and reused
/// when the command buffer begins again (it is not pending then); given
/// back when the command buffer goes.
#[derive(Default)]
pub struct Uploads {
    /// (program address, card address, whether VRAM) - `device_memory`'s.
    chunks: Vec<(u64, u64, bool)>,
    /// The chunk being used, and how much of it is.
    at: (usize, u64),
}

impl Uploads {
    const CHUNK: u64 = 64 * 1024;

    /// `bytes`, 256-aligned: (program address, card address).
    fn take(&mut self, bytes: u64) -> Option<(u64, u64)> {
        loop {
            if let Some(&(cpu, gpu, _)) = self.chunks.get(self.at.0) {
                let off = self.at.1.next_multiple_of(256);
                if off + bytes <= Self::CHUNK {
                    self.at.1 = off + bytes;
                    return Some((cpu + off, gpu + off));
                }
                self.at = (self.at.0 + 1, 0);
                continue;
            }
            let c = crate::device::device_memory(Self::CHUNK)?;
            self.chunks.push(c);
        }
    }

    fn rewind(&mut self) {
        self.at = (0, 0);
    }
}

impl Drop for Uploads {
    fn drop(&mut self) {
        for (cpu, gpu, vram) in self.chunks.drain(..) {
            crate::device::free_device_memory(cpu, gpu, vram);
        }
    }
}

/// What a dispatch takes from the command buffer: the bound compute
/// pipeline, the sets and uniform buffers bound at the compute point
/// (their own, as Vulkan keeps a binding point's), and the dynamic
/// storage buffers' offsets.
struct Compute {
    pipeline: *const ComputePipeline,
    sets: [(u64, u32); draw::SETS],
    buffers: [(u64, u32); draw::BUFFERS],
    null_buffers: u16,
    dynamic: [u32; draw::DYNAMIC_WORDS],
}

pub struct CommandBuffer {
    device: *mut Device,
    pub words: Vec<u32>,
    /// Where each recorded command's words end.
    marks: Vec<usize>,
    pipeline: *const Pipeline,
    /// The pass being recorded, between vkCmdBeginRendering and its end.
    pass: Option<Pass>,
    /// Each vertex binding: (card address, bytes left, stride given at
    /// bind time - used where the pipeline's stride is dynamic).
    streams: [(u64, u32, u32); draw::STREAMS],
    /// The index buffer: (card address, bytes left, INDEX_SIZE_*).
    index: Option<(u64, u32, u32)>,
    viewport: Option<vk::Viewport>,
    scissor: Option<vk::Rect2D>,
    /// Viewports and scissors 1 to 15, and how many of each are set:
    /// for a shader that picks its viewport (shaderOutputViewportIndex).
    more_viewports: [vk::Viewport; draw::VIEWPORTS - 1],
    more_scissors: [vk::Rect2D; draw::VIEWPORTS - 1],
    viewport_count: u32,
    scissor_count: u32,
    /// Dynamic rasterisation state, and the blend constant a pipeline
    /// that leaves it dynamic draws with.
    cull: (vk::CullModeFlags, vk::FrontFace),
    blend_constants: [f32; 4],
    /// The depth and stencil state the vkCmdSet* calls set: what a
    /// pipeline leaves dynamic is taken from here.
    ds: DepthStencil,
    /// (card address, bytes) of each bound descriptor set.
    sets: [(u64, u32); draw::SETS],
    /// (card address, bytes) of each bound uniform buffer, and which of
    /// the layout's are bound null.
    buffers: [(u64, u32); draw::BUFFERS],
    null_buffers: u16,
    /// Whether anything was pushed: slot 0 is bound only then.
    pushed: bool,
    /// The push constants as last pushed: a dispatch's copy of them.
    push_data: [u32; 64],
    compute: Compute,
    uploads: Uploads,
    /// Whether this command buffer has dispatched: barriers then wait
    /// for compute too, and its end waits for every grid.
    dispatched: bool,
    /// What the 3D engine holds as these words leave it: made on first
    /// use, kept (and forgotten) across vkBeginCommandBuffer for its room.
    shadow: Option<Box<Shadow>>,
    state: State,
    /// Segments of card memory the card fetches between the words, as
    /// (word index, card address, words): indirect draws' fragments
    /// (see `draw_indirect`). The index is always at a mark.
    inserts: Vec<(usize, u64, u32)>,
    /// The 64-bit count of compute invocations of the pipeline
    /// statistics query active now, if it asks for that statistic.
    stats_cs: Option<u64>,
    /// The sets bound at each binding point (graphics, compute), for the
    /// frame capture's trace to find the storage images a draw or a
    /// dispatch may write (`storage_written`).
    bound: [[*const DescriptorSet; draw::SETS]; 2],
    /// The frame capture's record of what this command buffer was asked,
    /// kept only when it began close to the frame captured (capture.rs).
    trace: Option<Box<crate::capture::Trace>>,
    /// Whether this command buffer carries the frame profile's marks,
    /// and the last dispatch's groups (zero for an indirect one).
    profile: bool,
    grid: u32,
    /// Card memory a depth resolve copies through (`resolve`): given
    /// back when the command buffer begins again or goes.
    scratch: resolve::Scratch,
}

/// What a pass renders into.
#[derive(Clone, Copy)]
struct Pass {
    /// The colour attachments, by index (VkRenderingInfo's), None where
    /// the slot names no view or one the colour target cannot draw.
    colors: [Option<Attach>; MAX_TARGETS],
    /// colorAttachmentCount: the colour targets bound (SET_CT_SELECT),
    /// at least one - a pass with none binds one unused target.
    count: u32,
    /// Bit i: attachment i is drawn through its tiled shadow (a linear
    /// image in a pass that cannot be all pitch-linear), and copied back
    /// when the pass ends if bit i of `store` is set (its store op
    /// stores).
    shadowed: u8,
    store: u8,
    /// The depth or stencil attachment, and which of the two aspects
    /// are attached.
    depth: Option<Attach>,
    has_depth: bool,
    has_stencil: bool,
    area: vk::Rect2D,
    /// The layers it draws into (VkRenderingInfo's layerCount, no more
    /// than every attachment's view has): a shader that writes the layer
    /// picks one of them, and a CLEAR load clears them all.
    layers: u32,
    /// Samples a pixel of every attachment has: one or four.
    samples: u32,
    /// Where each colour attachment is resolved to when the pass ends,
    /// and whether as the mean of its samples (else sample zero).
    resolves: [Option<(Attach, bool)>; MAX_TARGETS],
    /// Where the depth and stencil attachment is resolved to, and which
    /// of the two aspects (sample zero of each).
    zs_resolve: Option<(Attach, bool, bool)>,
}

impl CommandBuffer {
    fn new(device: *mut Device) -> CommandBuffer {
        CommandBuffer {
            device, words: Vec::new(), marks: Vec::new(), pipeline: core::ptr::null(), pass: None,
            streams: [(0, 0, 0); draw::STREAMS], index: None, viewport: None, scissor: None,
            more_viewports: [vk::Viewport::default(); draw::VIEWPORTS - 1],
            more_scissors: [vk::Rect2D::default(); draw::VIEWPORTS - 1], viewport_count: 0, scissor_count: 0,
            cull: (vk::CullModeFlags::NONE, vk::FrontFace::COUNTER_CLOCKWISE),
            blend_constants: [0.0; 4], ds: DepthStencil::OFF,
            sets: [(0, 0); draw::SETS], buffers: [(0, 0); draw::BUFFERS], null_buffers: 0,
            pushed: false, push_data: [0; 64],
            compute: Compute {
                pipeline: core::ptr::null(), sets: [(0, 0); draw::SETS], buffers: [(0, 0); draw::BUFFERS],
                null_buffers: 0, dynamic: [0; draw::DYNAMIC_WORDS],
            },
            uploads: Uploads::default(), dispatched: false,
            shadow: None, state: unsafe { (*device).state },
            inserts: Vec::new(), stats_cs: None,
            bound: [[core::ptr::null(); draw::SETS]; 2], trace: None, profile: false, grid: 0,
            scratch: resolve::Scratch::default(),
        }
    }

    /// The frame capture's trace of this command buffer, if it keeps one.
    pub fn trace(&self) -> Option<&crate::capture::Trace> {
        self.trace.as_deref()
    }

    /// A line of the trace, if there is one: made only then.
    fn note(&mut self, line: impl FnOnce() -> alloc::string::String) {
        if let Some(t) = self.trace.as_deref_mut() {
            t.line(line());
        }
    }

    /// An image the trace names; `written` if the command writes it.
    fn note_image(&mut self, image: *const Image, written: bool) {
        if let Some(t) = self.trace.as_deref_mut() {
            t.image(image, written);
        }
    }

    /// Every word through the shadow.
    fn shadowed(&self) -> bool {
        self.state != State::Full
    }

    /// Words written through the shadow, into this command buffer.
    fn recorder(&mut self) -> Recorder<'_> {
        let shadow = self.shadow.get_or_insert_with(|| {
            let mut s = Shadow::boxed();
            s.forget();
            s
        });
        shadow.check = self.state == State::Check;
        Recorder { shadow, out: &mut self.words }
    }

    /// The end of a command recorded through the shadow (it may have
    /// sent nothing at all).
    fn mark(&mut self) {
        let at = self.words.len();
        if self.marks.last().copied().unwrap_or(0) != at {
            self.marks.push(at);
        }
    }

    /// One command's words, recorded.
    fn emit(&mut self, words: &[u32]) {
        self.words.extend_from_slice(words);
        self.marks.push(self.words.len());
    }

    /// A segment the card fetches here, after the words so far.
    fn fetch(&mut self, gpu: u64, words: u32) {
        self.mark();
        self.inserts.push((self.words.len(), gpu, words));
    }

    /// The recorded words, command by command - the pieces a submission
    /// may be cut between - with each fetched segment where it was
    /// recorded.
    pub fn pieces<'a>(&'a self, out: &mut Vec<Piece<'a>>) {
        let mut next = 0;
        let mut inserts = |at: usize, out: &mut Vec<Piece<'a>>| {
            while let Some(&(w, gpu, n)) = self.inserts.get(next) {
                if w > at {
                    break;
                }
                out.push(Piece::Fetch(gpu, n));
                next += 1;
            }
        };
        let mut at = 0;
        inserts(0, out);
        for &m in &self.marks {
            out.push(Piece::Words(&self.words[at..m]));
            at = m;
            inserts(at, out);
        }
        if at < self.words.len() {
            out.push(Piece::Words(&self.words[at..]));
        }
        inserts(usize::MAX, out);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCreateCommandPool(
    d: vk::Device, _info: *const vk::CommandPoolCreateInfo<'_>, _: *const Callbacks,
    out: *mut vk::CommandPool,
) -> vk::Result {
    unsafe { *out = handle(CommandPool { device: vk::Handle::as_raw(d) as *mut Device }) };
    vk::Result::SUCCESS
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkDestroyCommandPool(_d: vk::Device, p: vk::CommandPool, _: *const Callbacks) {
    unsafe { release::<_, CommandPool>(p) };
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkResetCommandPool(
    _d: vk::Device, _p: vk::CommandPool, _f: vk::CommandPoolResetFlags,
) -> vk::Result {
    vk::Result::SUCCESS
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkAllocateCommandBuffers(
    _d: vk::Device, info: *const vk::CommandBufferAllocateInfo<'_>, out: *mut vk::CommandBuffer,
) -> vk::Result {
    let info = unsafe { &*info };
    let Some(pool) = (unsafe { object::<_, CommandPool>(info.command_pool) }) else {
        return vk::Result::ERROR_INITIALIZATION_FAILED;
    };
    for i in 0..info.command_buffer_count as usize {
        unsafe { *out.add(i) = handle(CommandBuffer::new(pool.device)) };
    }
    vk::Result::SUCCESS
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkFreeCommandBuffers(
    _d: vk::Device, _p: vk::CommandPool, count: u32, buffers: *const vk::CommandBuffer,
) {
    for i in 0..count as usize {
        unsafe { release::<_, CommandBuffer>(*buffers.add(i)) };
    }
}

unsafe fn buffer<'a>(cb: vk::CommandBuffer) -> Option<&'a mut CommandBuffer> {
    unsafe { object::<_, CommandBuffer>(cb) }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkBeginCommandBuffer(
    cb: vk::CommandBuffer, _info: *const vk::CommandBufferBeginInfo<'_>,
) -> vk::Result {
    match unsafe { buffer(cb) } {
        Some(b) => {
            // Everything recorded forgotten; the word vectors kept for
            // their room.
            // The shadow too, and forgotten: the card may run anything
            // between this command buffer and the last.
            let mut words = core::mem::take(&mut b.words);
            let mut marks = core::mem::take(&mut b.marks);
            let mut inserts = core::mem::take(&mut b.inserts);
            let mut shadow = b.shadow.take();
            let mut uploads = core::mem::take(&mut b.uploads);
            words.clear();
            marks.clear();
            inserts.clear();
            uploads.rewind();
            // What a depth resolve copied through (`scratch`) goes back
            // with the old command buffer below: it is not pending
            // either, when the command buffer begins again.
            if let Some(s) = &mut shadow {
                s.forget();
            }
            *b = CommandBuffer { words, marks, inserts, shadow, uploads, ..CommandBuffer::new(b.device) };
            if crate::capture::recording() {
                b.trace = Some(Box::default());
            }
            if crate::profile::recording() {
                b.profile = true;
                profile_mark(b, crate::profile::What::Begin, 0, 0, 0);
            }
            vk::Result::SUCCESS
        }
        None => vk::Result::ERROR_INITIALIZATION_FAILED,
    }
}

/// The end: after a dispatch, every grid waited for - the fence the
/// kernel puts after the submission then means compute is done too.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkEndCommandBuffer(cb: vk::CommandBuffer) -> vk::Result {
    if let Some(b) = unsafe { buffer(cb) } {
        if b.dispatched {
            let compute = unsafe { (*b.device).compute };
            b.emit(&nvpush::gpfifo::compute::barrier(compute));
        }
    }
    vk::Result::SUCCESS
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkResetCommandBuffer(
    cb: vk::CommandBuffer, _f: vk::CommandBufferResetFlags,
) -> vk::Result {
    if let Some(b) = unsafe { buffer(cb) } {
        b.words.clear();
        b.marks.clear();
        b.inserts.clear();
        b.stats_cs = None;
        b.trace = None;
        b.uploads.rewind();
        if let Some(s) = &mut b.shadow {
            s.forget();
        }
    }
    vk::Result::SUCCESS
}

// ---- rendering --------------------------------------------------------------

/// What a pass draws into, one attachment of it: the image, the format
/// its view sees, and the level and layer the view starts at.
#[derive(Clone, Copy)]
struct Attach {
    image: *mut Image,
    format: vk::Format,
    level: u32,
    layer: u32,
    /// The view's layers from `layer`.
    layers: u32,
}

impl Attach {
    fn image(&self) -> &Image {
        unsafe { &*self.image }
    }
}

/// Where level `level`, layer `layer` of a block-linear image starts -
/// for a 3D image, slice `layer` of the level, which is a plain 2D
/// surface only when its tiles are one slice deep (`Layout::tiled`'s
/// view_2d, which a 2D view of a 3D image requires).
fn surface_va(image: &Image, level: u32, layer: u32) -> Option<u64> {
    let l = &image.layout;
    if l.dim == Dim::Three {
        if l.level[level as usize].tiling.z_log2 != 0 {
            return None;
        }
        return Some(image.gpu + l.level[level as usize].offset + layer as u64 * l.depth_stride(level));
    }
    Some(image.gpu + l.level_layer_offset(level, layer))
}

/// One level and layer of a colour image as the colour target, in
/// `format` (a view's): a linear image pitched, a tiled one block-linear
/// - width in elements, its row stride over the element size, since the
/// target has no tile width (NVK), and its height the level's rows of
/// samples (NVK's `level_extent_sa.height`): the level's height, or
/// twice it for an image of four samples. And its size in pixels.
fn color_target(image: &Image, format: vk::Format, level: u32, layer: u32) -> Option<(ClearTarget, u32, u32, u32, u32)> {
    let target = format::info(format).and_then(|i| i.target)?;
    let l = &image.layout;
    let (w, h, _) = l.level_extent(level);
    if l.linear {
        let surface = ClearTarget { va: image.gpu, pitch: image.pitch(), height: h };
        return Some((surface, target, nvpush::gpfifo::GR_LAYOUT_PITCH, w, h));
    }
    let lv = l.level[level as usize];
    let (_, rows, _) = l.level_extent_sa(level);
    let surface = ClearTarget { va: surface_va(image, level, layer)?, pitch: lv.row_stride / l.el.bytes, height: rows };
    Some((surface, target, lv.tiling.block_size(), w, h))
}

/// One level and layer of a depth image as the zeta target: the layer
/// is its address, as for colour, and its height its rows of samples.
fn zeta_of(image: &Image, level: u32, layer: u32) -> Option<Zeta> {
    let z = image.info.zeta?;
    let (_, h, _) = image.layout.level_extent_sa(level);
    Some(Zeta {
        va: image.gpu + image.layout.level_layer_offset(level, layer), format: z.zt,
        layout: zdepth::BlockLinear::of_level(&image.layout, level), texel: z.texel, height: h, layer: 0,
        layers: 1, compressed: image.squeezed,
    })
}

/// What a pass's draws and clears bind - each colour target (the
/// view's level and layer, a linear image's tiled shadow when the pass
/// cannot be all pitch-linear, or NVK's unused target) and the zeta
/// target - and the size they share.
#[inline(never)]
fn pass_targets(pass: &Pass) -> Option<(Targets, u32, u32)> {
    let mut size = (u32::MAX, u32::MAX);
    let mut targets = Targets::new(ClearTarget { va: 0, pitch: 64, height: 0 }, 0, 0, None);
    targets.samples = pass.samples;
    targets.count = pass.count.clamp(1, MAX_TARGETS as u32);
    for i in 0..targets.count as usize {
        targets.colors[i] = match pass.colors[i] {
            Some(a) => {
                let (color, w, h) = color_of(&a, pass.shadowed & (1 << i) != 0, pass.layers)?;
                size = (size.0.min(w), size.1.min(h));
                color
            }
            None => Color::none(pass.layers),
        };
    }
    targets.zeta = match pass.depth {
        Some(a) => {
            let (w, h, _) = a.image().layout.level_extent(a.level);
            size = (size.0.min(w), size.1.min(h));
            Some(Zeta { layers: pass.layers, ..zeta_of(a.image(), a.level, a.layer)? })
        }
        None => None,
    };
    if size.0 == u32::MAX {
        return None;
    }
    Some((targets, size.0, size.1))
}

/// One colour attachment as a colour target, and its size. Its layers:
/// from the view's first layer, the pass's count of them at the image's
/// layer stride - or a 3D level's slices from the view's first, the third
/// dimension its depth - as NVK's begin rendering binds them
/// (THIRD_DIMENSION the layer count, ARRAY_PITCH the array stride, LAYER
/// 0). A linear image, or one drawn through its shadow, is one surface.
fn color_of(a: &Attach, shadowed: bool, layers: u32) -> Option<(Color, u32, u32)> {
    let image = a.image();
    let (surface, format, memory, w, h) = color_target(image, a.format, a.level, a.layer)?;
    let color = match (shadowed, image.shadow) {
        (true, Some(s)) => Color::new(ClearTarget { va: s.gpu, pitch: s.layout.row_stride / image.info.el.bytes,
                                                    height: image.height() },
                                      format, zdepth::block_linear_memory(&s.layout)),
        (true, None) => return None,
        _ if image.layout.linear => Color::new(surface, format, memory),
        _ => {
            let l = &image.layout;
            let memory = if l.dim == Dim::Three { memory | TARGET_3D } else { memory };
            Color { third: layers, array_pitch: l.array_stride as u32, compressed: image.squeezed,
                    ..Color::new(surface, format, memory) }
        }
    };
    Some((color, w, h))
}

/// A rectangle, inside a surface `width` x `height`: x, y, width, height.
fn clip_of(area: vk::Rect2D, width: u32, height: u32) -> (u32, u32, u32, u32) {
    let x = (area.offset.x.max(0) as u32).min(width);
    let y = (area.offset.y.max(0) as u32).min(height);
    (x, y, area.extent.width.min(width - x), area.extent.height.min(height - y))
}

/// A clear of any of a pass's targets, inside `area`, in each of its
/// layers `layers` (counted from the attachments' first): CLEAR_SURFACE's
/// RT_ARRAY_INDEX names the layer of the layered targets the pass binds.
fn clear_pass(b: &mut CommandBuffer, area: vk::Rect2D, layers: core::ops::Range<u32>, c: &zdepth::Clear) {
    let Some(pass) = b.pass else { return };
    let Some((targets, width, height)) = pass_targets(&pass) else { return };
    for layer in layers.start..layers.end.min(pass.layers) {
        clear_targets(b, &targets, clip_of(area, width, height), &zdepth::Clear { layer, ..*c });
    }
}

fn clear_targets(b: &mut CommandBuffer, targets: &Targets, clip: (u32, u32, u32, u32), c: &zdepth::Clear) {
    let dev = unsafe { &*b.device };
    let (gr, report) = (dev.gr, dev.scratch.1 + REPORT_AT);
    if b.shadowed() {
        b.recorder().clear_targets(gr, targets, clip, c, report, 0);
        b.mark();
    } else {
        b.emit(&zdepth::gr_clear_targets(gr, targets, clip, c, report, 0));
    }
}

/// The 3D engine idle before the copy engine reads or writes what its
/// draws use.
fn wait_for_idle(b: &mut CommandBuffer) {
    let gr = unsafe { (*b.device).gr };
    if b.shadowed() {
        b.recorder().wait_for_idle(gr);
        b.mark();
    } else {
        use nvpush::gpfifo::{header, wait_for_engine, GR_SUBCHANNEL, SET_OBJECT};
        b.emit(&[header(SET_OBJECT, 1, GR_SUBCHANNEL), gr, header(draw::WAIT_FOR_IDLE, 1, GR_SUBCHANNEL), 0]);
        b.emit(&wait_for_engine(GR_SUBCHANNEL));
    }
}

/// A linear colour image's render area between the image and its
/// shadow: in when the pass begins, out when it ends.
fn shadow_copy(b: &mut CommandBuffer, image: &Image, area: vk::Rect2D, into_shadow: bool) {
    let Some(s) = image.shadow else { return };
    let texel = image.info.el.bytes;
    let (x, y, w, h) = clip_of(area, image.width(), image.height());
    if w == 0 || h == 0 {
        return;
    }
    let linear = Side::Pitch { va: image.gpu + y as u64 * image.pitch() as u64 + (x * texel) as u64,
                               pitch: image.pitch() };
    let tiled = Side::Block { va: s.gpu, layout: s.layout, height: image.height(), depth: 1, x_bytes: x * texel,
                              y, z: 0 };
    wait_for_idle(b);
    if into_shadow {
        copy_sides(b, linear, tiled, w * texel, h);
    } else {
        copy_sides(b, tiled, linear, w * texel, h);
    }
}

/// The attachment behind a rendering attachment, if it names a view.
unsafe fn attached(a: Option<&vk::RenderingAttachmentInfo<'_>>) -> Option<(Attach, vk::AttachmentLoadOp)> {
    let a = a?;
    if a.image_view == vk::ImageView::null() {
        return None;
    }
    let view = unsafe { object::<_, ImageView>(a.image_view) }?;
    if view.image.is_null() {
        return None;
    }
    Some((Attach { image: view.image, format: view.format, level: view.level, layer: view.layer, layers: view.layers },
          a.load_op))
}

/// Rendering begins. Each colour attachment (up to eight) and the depth
/// and stencil attachments are the targets, each at its view's level and
/// layer; a CLEAR load clears its attachment's part of the render area,
/// one CLEAR_SURFACE per colour attachment naming it (MRT_SELECT), as
/// NVK's begin rendering clears them. LOAD, DONT_CARE and NONE load
/// nothing - the target is the memory the draws write - except that a
/// linear colour image drawn through its shadow is copied into it for
/// LOAD and NONE (NONE keeps what is there, which is the image's). Every
/// colour store op but DONT_CARE and NONE stores; through a shadow, that
/// is the copy back.
///
/// A pass is pitch-linear when it has no depth and every colour
/// attachment is linear; otherwise each linear one is drawn through its
/// tiled shadow - NVK's rule (nvk_rendering_linear), since the hardware
/// binds a zeta target only beside block-linear colour targets and the
/// targets of one pass share a layout.
///
/// Every attachment has the same number of samples, one or four (Vulkan
/// requires it, and the 3D engine has one sample layout for all its
/// targets): a pass whose attachments disagree is said and not begun. An
/// attachment of four samples may name a view of one sample to be
/// resolved into when the pass ends (`vkCmdEndRendering`): a colour
/// attachment as the mean of its samples (AVERAGE) or as sample zero
/// (SAMPLE_ZERO, and whatever is asked of an integer format), the depth
/// and the stencil each as sample zero - the modes the device reports.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdBeginRendering(
    cb: vk::CommandBuffer, info: *const vk::RenderingInfo<'_>,
) {
    let _profiled = Profiled::new(cb, crate::profile::What::PassBegin);
    let (Some(b), Some(info)) = (unsafe { buffer(cb) }, unsafe { info.as_ref() }) else { return };
    b.pass = None;
    if info.color_attachment_count as usize > MAX_TARGETS {
        log!("vulkan: rendering into {} colour attachments - {MAX_TARGETS} here", info.color_attachment_count);
    }
    if info.view_mask != 0 {
        log!("vulkan: rendering with a view mask ({:#x}) - multiview is not reported here", info.view_mask);
    }
    let count = (info.color_attachment_count as usize).min(MAX_TARGETS);
    let infos: Vec<&vk::RenderingAttachmentInfo<'_>> = (0..count)
        .map(|i| unsafe { &*info.p_color_attachments.add(i) })
        .collect();
    let mut colors: [Option<(Attach, vk::AttachmentLoadOp)>; MAX_TARGETS] = [None; MAX_TARGETS];
    for (i, a) in infos.iter().enumerate() {
        let mut c = unsafe { attached(Some(a)) };
        if let Some((at, _)) = c {
            if format::info(at.format).and_then(|i| i.target).is_none() {
                log!("vulkan: rendering into format {} - not a colour target here", at.format.as_raw());
                c = None;
            } else if !at.image().layout.linear && surface_va(at.image(), at.level, at.layer).is_none() {
                log!("vulkan: rendering into a slice of a 3D image made without 2D_ARRAY_COMPATIBLE");
                c = None;
            }
        }
        colors[i] = c;
    }
    let depth_at = unsafe { attached(info.p_depth_attachment.as_ref()) };
    let stencil_at = unsafe { attached(info.p_stencil_attachment.as_ref()) };
    let mut depth = depth_at.or(stencil_at).map(|d| d.0);
    if let Some(a) = depth {
        if !a.image().is_depth() {
            log!("vulkan: rendering with depth format {} - not a depth target here", a.image().format.as_raw());
            depth = None;
        }
    }
    let has_stencil = stencil_at.is_some() && depth.is_some_and(|d| d.image().info.zeta.is_some_and(|z| z.stencil));
    if colors.iter().all(|c| c.is_none()) && depth.is_none() {
        b.note(|| alloc::string::String::from("begin - no attachment drawn here, nothing bound"));
        return;
    }
    // One sample count for every attachment.
    let mut samples = 0;
    for a in colors.iter().flatten().map(|c| c.0).chain(depth) {
        let n = a.image().samples();
        if samples != 0 && samples != n {
            log!("vulkan: rendering into attachments of {samples} and of {n} samples in one pass - every \
                  attachment of a pass has the same count; the pass is not begun and its draws draw nothing");
            b.note(|| alloc::string::String::from("begin - attachments of different sample counts, nothing bound"));
            return;
        }
        samples = n;
    }
    // What is resolved when the pass ends, unless it is suspended - the
    // pass that resumes it names the same attachments, and ends it.
    let ends = !info.flags.contains(vk::RenderingFlags::SUSPENDING);
    let mut resolves: [Option<(Attach, bool)>; MAX_TARGETS] = [None; MAX_TARGETS];
    for (i, a) in infos.iter().enumerate() {
        if let (Some((from, _)), true) = (colors[i], ends) {
            resolves[i] = unsafe { resolve::colour_target(a, &from, samples) };
        }
    }
    let zs_resolve = match (depth, ends) {
        (Some(from), true) => unsafe {
            resolve::depth_target(info.p_depth_attachment.as_ref().filter(|_| depth_at.is_some()),
                                  info.p_stencil_attachment.as_ref().filter(|_| has_stencil), &from, samples)
        },
        _ => None,
    };
    let dev = unsafe { &*b.device };
    // Pitch-linear only if every colour attachment is and there is no
    // depth; otherwise the linear ones through their shadows, and if one
    // cannot have a shadow, the pass draws without it.
    let linear = |c: &Option<(Attach, vk::AttachmentLoadOp)>| c.is_some_and(|(a, _)| a.image().layout.linear);
    let all_linear = depth.is_none() && colors.iter().filter(|c| c.is_some()).all(linear);
    let mut shadowed = 0u8;
    if !all_linear {
        for (i, c) in colors.iter_mut().enumerate() {
            if !linear(c) {
                continue;
            }
            let image = unsafe { &mut *c.unwrap().0.image };
            if image.shadow(dev).is_none() {
                log!("vulkan: no memory for a colour image's tiled shadow - attachment {i} is not drawn");
                *c = None;
            } else {
                shadowed |= 1 << i;
            }
        }
    }
    // The layers drawn: the pass's count, no more than any attachment's
    // view has. A linear colour image is one surface.
    let mut layers = info.layer_count.max(1);
    for a in colors.iter().flatten().map(|c| c.0).chain(depth.iter().copied()) {
        layers = layers.min(a.layers.max(1));
    }
    if layers > 1 && colors.iter().any(linear) {
        once(Once::Layered, "vulkan: layered rendering into a linear colour image - its first layer is \
                             drawn, it has no others here");
        layers = 1;
    }
    let mut store = 0u8;
    for (i, a) in infos.iter().enumerate() {
        if a.store_op != vk::AttachmentStoreOp::DONT_CARE && a.store_op != vk::AttachmentStoreOp::NONE {
            store |= 1 << i;
        }
    }
    let pass = Pass {
        colors: colors.map(|c| c.map(|c| c.0)),
        count: count.max(1) as u32,
        shadowed,
        store,
        depth,
        has_depth: depth.is_some() && depth_at.is_some(),
        has_stencil: depth.is_some() && has_stencil,
        area: info.render_area,
        layers,
        samples,
        resolves,
        zs_resolve,
    };
    b.pass = Some(pass);
    if b.trace.is_some() {
        let line = trace_begin(info, &infos, &colors, depth.as_ref(), &pass);
        b.note(|| line);
        for a in colors.iter().flatten().map(|c| c.0).chain(depth) {
            b.note_image(a.image, true);
        }
    }
    for (i, c) in colors.iter().enumerate() {
        if let (Some((a, load)), true) = (c, shadowed & (1 << i) != 0) {
            if *load == vk::AttachmentLoadOp::LOAD || *load == vk::AttachmentLoadOp::NONE_EXT {
                shadow_copy(b, a.image(), info.render_area, true);
            }
        }
    }
    // Depth and stencil go with the first colour clear, or alone.
    let mut zs = zdepth::Clear::default();
    if let (Some((_, vk::AttachmentLoadOp::CLEAR)), Some(a), true) =
        (depth_at, unsafe { info.p_depth_attachment.as_ref() }, pass.has_depth)
    {
        zs.depth = Some(unsafe { a.clear_value.depth_stencil.depth });
    }
    if let (Some((_, vk::AttachmentLoadOp::CLEAR)), Some(a), true) =
        (stencil_at, unsafe { info.p_stencil_attachment.as_ref() }, pass.has_stencil)
    {
        zs.stencil = Some(unsafe { a.clear_value.depth_stencil.stencil });
    }
    for (i, c) in colors.iter().enumerate() {
        if let Some((_, vk::AttachmentLoadOp::CLEAR)) = c {
            let rgba = unsafe { infos[i].clear_value.color.uint32 };
            let clear = zdepth::Clear { rgba: Some(rgba), target: i as u32, ..zs };
            clear_pass(b, info.render_area, 0..layers, &clear);
            zs = zdepth::Clear::default();
        }
    }
    if zs.word() != 0 {
        clear_pass(b, info.render_area, 0..layers, &zs);
    }
}

/// A pass's line in the frame capture's trace: the render area and
/// layers, then each colour attachment - its image, the format seen, the
/// level's extent, level, layers, load and store ops and clear value -
/// and the depth and stencil attachment the same way.
#[inline(never)]
fn trace_begin(info: &vk::RenderingInfo<'_>, infos: &[&vk::RenderingAttachmentInfo<'_>],
               colors: &[Option<(Attach, vk::AttachmentLoadOp)>; MAX_TARGETS], depth: Option<&Attach>,
               pass: &Pass) -> alloc::string::String {
    use crate::capture::{color_value, float, load_name, store_name, subresource};
    let a = info.render_area;
    let mut line = alloc::format!("begin {}x{}+{}+{} layers {}", a.extent.width, a.extent.height, a.offset.x,
                                  a.offset.y, pass.layers);
    for (i, ai) in infos.iter().enumerate() {
        let Some((at, _)) = colors[i] else {
            if ai.image_view != vk::ImageView::null() {
                line.push_str(&alloc::format!("; c{i} not drawn here"));
            }
            continue;
        };
        line.push_str(&alloc::format!("; c{i} {} {}/{}", subresource(at.image(), at.format, at.level, at.layer, at.layers),
                                      load_name(ai.load_op), store_name(ai.store_op)));
        if ai.load_op == vk::AttachmentLoadOp::CLEAR {
            line.push(' ');
            line.push_str(&color_value(at.format, unsafe { &ai.clear_value.color.uint32 }));
        }
        if pass.shadowed & (1 << i) != 0 {
            line.push_str(" via its tiled shadow");
        }
    }
    if let Some(d) = depth {
        line.push_str(&alloc::format!("; ds {}", subresource(d.image(), d.format, d.level, d.layer, d.layers)));
        let sides = [("depth", unsafe { info.p_depth_attachment.as_ref() }, pass.has_depth),
                     ("stencil", unsafe { info.p_stencil_attachment.as_ref() }, pass.has_stencil)];
        for (what, ai, on) in sides {
            let Some(ai) = ai.filter(|ai| on && ai.image_view != vk::ImageView::null()) else { continue };
            line.push_str(&alloc::format!(" {what} {}/{}", load_name(ai.load_op), store_name(ai.store_op)));
            if ai.load_op == vk::AttachmentLoadOp::CLEAR {
                let v = unsafe { ai.clear_value.depth_stencil };
                line.push_str(&if what == "depth" { alloc::format!(" {}", float(v.depth)) }
                               else { alloc::format!(" {}", v.stencil) });
            }
        }
    }
    line
}

/// Rendering ends: each colour image drawn through its shadow gets the
/// render area back, if its store op stores; and each attachment of four
/// samples that named a resolve view is resolved into it - the render
/// area, in each layer the pass drew (`resolve`).
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdEndRendering(cb: vk::CommandBuffer) {
    let _profiled = Profiled::new(cb, crate::profile::What::PassEnd);
    let Some(b) = (unsafe { buffer(cb) }) else { return };
    b.note(|| alloc::string::String::from("end"));
    if let Some(pass) = b.pass.take() {
        for (i, c) in pass.colors.iter().enumerate() {
            if let (Some(a), true) = (c, pass.shadowed & pass.store & (1 << i) != 0) {
                shadow_copy(b, a.image(), pass.area, false);
            }
        }
        resolve::pass(b, &pass);
    }
}

/// The levels and layers a range names, against an image's.
fn range_of(image: &Image, r: &vk::ImageSubresourceRange) -> (core::ops::Range<u32>, core::ops::Range<u32>) {
    let l = &image.layout;
    let levels = if r.level_count == vk::REMAINING_MIP_LEVELS { l.levels.saturating_sub(r.base_mip_level) }
                 else { r.level_count };
    let layers = if r.layer_count == vk::REMAINING_ARRAY_LAYERS { l.layers.saturating_sub(r.base_array_layer) }
                 else { r.layer_count };
    (r.base_mip_level..(r.base_mip_level + levels).min(l.levels),
     r.base_array_layer..(r.base_array_layer + layers).min(l.layers))
}

/// A colour image cleared outside rendering: every level and layer the
/// ranges name, whole. A format the colour target speaks is cleared by
/// the 3D engine, which converts the value - each level bound as the
/// target, each layer of it (each slice of a 3D level, as the target's
/// third dimension) cleared by RT_ARRAY_INDEX. A format it does not
/// speak (twelve-byte RGB, shared-exponent, 4-bit) is written by the copy
/// engine with the value packed here. A compressed format cannot be
/// cleared (Vulkan forbids it). An image of four samples is cleared with
/// the engine told so: every sample of every pixel.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdClearColorImage(
    cb: vk::CommandBuffer, image: vk::Image, _layout: vk::ImageLayout, color: *const vk::ClearColorValue,
    count: u32, ranges: *const vk::ImageSubresourceRange,
) {
    let _profiled = Profiled::new(cb, crate::profile::What::Clear);
    let (Some(b), Some(image)) = (unsafe { buffer(cb) }, unsafe { object::<_, Image>(image) }) else { return };
    let value = unsafe { *color };
    if b.trace.is_some() {
        for r in unsafe { slice(ranges, count) } {
            let (levels, layers) = range_of(image, r);
            b.note(|| alloc::format!("clear I{} {} levels {}..{} layers {}..{} {}", image.id,
                                     crate::pixels::name_of(image.format), levels.start, levels.end, layers.start,
                                     layers.end, crate::capture::color_value(image.format, unsafe { &value.uint32 })));
        }
        b.note_image(image, true);
    }
    if image.info.target.is_none() {
        let Some(packed) = pack_clear(image.format, &value) else {
            log!("vulkan: a clear of format {} - neither a colour target nor packed here", image.format.as_raw());
            return;
        };
        for r in unsafe { slice(ranges, count) } {
            let (levels, layers) = range_of(image, r);
            for level in levels {
                fill_level(b, image, level, layers.clone(), &packed);
            }
        }
        return;
    }
    let rgba = unsafe { value.uint32 };
    let format = image.info.target.unwrap_or(0);
    for r in unsafe { slice(ranges, count) } {
        let (levels, layers) = range_of(image, r);
        for level in levels {
            let l = &image.layout;
            let (w, h, d) = l.level_extent(level);
            let lv = l.level[level as usize];
            if l.linear {
                let surface = ClearTarget { va: image.gpu, pitch: image.pitch(), height: h };
                let targets = Targets::new(surface, format, nvpush::gpfifo::GR_LAYOUT_PITCH, None);
                let c = zdepth::Clear { rgba: Some(rgba), ..Default::default() };
                clear_targets(b, &targets, (0, 0, w, h), &c);
                continue;
            }
            let (_, rows, _) = l.level_extent_sa(level);
            let surface = ClearTarget { va: image.gpu + lv.offset, pitch: lv.row_stride / l.el.bytes, height: rows };
            // The level as a layered target: its layers at the layer
            // stride, or a 3D level's slices as its depth.
            // ARRAY_PITCH the layer stride either way, as NVK binds it.
            let (memory, third, slices) = if l.dim == Dim::Three {
                (lv.tiling.block_size() | TARGET_3D, d, 0..d)
            } else {
                (lv.tiling.block_size(), l.layers, layers.clone())
            };
            let pitch = l.array_stride as u32;
            let mut targets = Targets::new(surface, format, memory, None);
            targets.colors[0].third = third;
            targets.colors[0].array_pitch = pitch;
            targets.colors[0].compressed = image.squeezed;
            targets.samples = image.samples();
            for layer in slices {
                let c = zdepth::Clear { rgba: Some(rgba), layer, ..Default::default() };
                clear_targets(b, &targets, (0, 0, w, h), &c);
            }
        }
    }
}

/// SET_COLOR_TARGET_MEMORY's THIRD_DIMENSION_CONTROL (bit 16): the third
/// dimension is a 3D level's depth, not a layer count (clc797.h).
const TARGET_3D: u32 = 1 << 16;

/// A clear value as the bytes of an element, for the formats the colour
/// target does not speak and so cannot convert: twelve-byte RGB (the
/// value's words as they are), R9G9B9E5 (packed as the format defines
/// it), and B4G4R4A4 (four-bit UNORMs).
fn pack_clear(format: vk::Format, v: &vk::ClearColorValue) -> Option<[u32; 4]> {
    let (f, u) = unsafe { (v.float32, v.uint32) };
    Some(match format {
        vk::Format::R32G32B32_SFLOAT | vk::Format::R32G32B32_UINT | vk::Format::R32G32B32_SINT => {
            [u[0], u[1], u[2], 0]
        }
        vk::Format::E5B9G9R9_UFLOAT_PACK32 => [pack_rgb9e5(f[0], f[1], f[2]), 0, 0, 0],
        vk::Format::A4R4G4B4_UNORM_PACK16 => {
            let n = |x: f32| ((x.clamp(0.0, 1.0) * 15.0 + 0.5) as u32) & 0xf;
            [n(f[2]) | (n(f[1]) << 4) | (n(f[0]) << 8) | (n(f[3]) << 12), 0, 0, 0]
        }
        _ => return None,
    })
}

/// R9G9B9E5 as Vulkan's "Shared Exponent Format" section packs it: a
/// shared exponent from the largest component, nine-bit mantissas.
fn pack_rgb9e5(r: f32, g: f32, b: f32) -> u32 {
    const MAX: f32 = 65408.0; // (2^9 - 1) / 2^9 * 2^(31 - 15)
    let c = |x: f32| if x > 0.0 { x.min(MAX) } else { 0.0 };
    let (r, g, b) = (c(r), c(g), c(b));
    let max = r.max(g).max(b);
    // floor(log2(max)), from the float's exponent: at least -16.
    let exp_floor = if max > 0.0 { ((max.to_bits() >> 23) & 0xff) as i32 - 127 } else { -16 };
    let mut e = exp_floor.max(-16) + 1 + 15;
    let scale = |e: i32| f32::from_bits(((e - 15 - 9 + 127) as u32) << 23); // 2^(e - 24)
    let m = |x: f32, e: i32| (x / scale(e) + 0.5) as u32;
    if m(max, e) == 512 {
        e += 1;
    }
    m(r, e) | (m(g, e) << 9) | (m(b, e) << 18) | ((e as u32) << 27)
}

/// Every element of one level's layers (or slices) set to `packed`, by
/// the copy engine: the whole level a rectangle per layer.
fn fill_level(b: &mut CommandBuffer, image: &Image, level: u32, layers: core::ops::Range<u32>, packed: &[u32; 4]) {
    let l = &image.layout;
    let (w, h, d) = l.level_extent_el(level);
    let el = l.el.bytes;
    let dev = unsafe { &*b.device };
    let word = dev.scratch.1 + COPY_AT;
    let slices: Vec<(Side, u32)> = if l.linear {
        alloc::vec![(Side::Pitch { va: image.gpu, pitch: image.pitch() }, 0)]
    } else {
        let lv = zdepth::BlockLinear::of_level(l, level);
        let base = image.gpu + l.level[level as usize].offset;
        if l.dim == Dim::Three {
            (0..d).map(|z| (Side::Block { va: base, layout: lv, height: h, depth: d, x_bytes: 0, y: 0, z }, z)).collect()
        } else {
            layers.map(|layer| (Side::Block { va: base + layer as u64 * l.array_stride, layout: lv, height: h,
                                              depth: 1, x_bytes: 0, y: 0, z: 0 }, layer)).collect()
        }
    };
    wait_for_idle(b);
    for (side, _) in slices {
        let mut words = Vec::with_capacity(64);
        words.extend_from_slice(&nvpush::gpfifo::release(word, 0));
        words.extend_from_slice(&zdepth::ce_fill(dev.ce, side, w, h, el, packed, word, 1));
        words.extend_from_slice(&nvpush::gpfifo::acquire(word, 1));
        b.emit(&words);
    }
}

/// A depth image cleared outside rendering: each level and layer the
/// ranges name as the zeta target alone, the aspects the ranges name.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdClearDepthStencilImage(
    cb: vk::CommandBuffer, image: vk::Image, _layout: vk::ImageLayout, value: *const vk::ClearDepthStencilValue,
    count: u32, ranges: *const vk::ImageSubresourceRange,
) {
    let _profiled = Profiled::new(cb, crate::profile::What::Clear);
    let (Some(b), Some(image)) = (unsafe { buffer(cb) }, unsafe { object::<_, Image>(image) }) else { return };
    let Some(zf) = image.info.zeta else {
        log!("vulkan: a depth clear of format {} - not a depth image here", image.format.as_raw());
        return;
    };
    let v = unsafe { *value };
    if b.trace.is_some() {
        for r in unsafe { slice(ranges, count) } {
            let (levels, layers) = range_of(image, r);
            b.note(|| alloc::format!("clear I{} {} levels {}..{} layers {}..{} aspects {:#x} depth {} stencil {}",
                                     image.id, crate::pixels::name_of(image.format), levels.start, levels.end,
                                     layers.start, layers.end, r.aspect_mask.as_raw(),
                                     crate::capture::float(v.depth), v.stencil));
        }
        b.note_image(image, true);
    }
    for r in unsafe { slice(ranges, count) } {
        let c = zdepth::Clear {
            rgba: None,
            depth: r.aspect_mask.contains(vk::ImageAspectFlags::DEPTH).then_some(v.depth),
            stencil: (zf.stencil && r.aspect_mask.contains(vk::ImageAspectFlags::STENCIL)).then_some(v.stencil),
            layer: 0,
            target: 0,
        };
        let (levels, layers) = range_of(image, r);
        for level in levels {
            let (w, h, _) = image.layout.level_extent(level);
            for layer in layers.clone() {
                let Some(zeta) = zeta_of(image, level, layer) else { continue };
                let mut targets = Targets::new(ClearTarget { va: 0, pitch: 64, height: 0 }, 0, 0, Some(zeta));
                targets.colors[0] = Color::none(1);
                targets.samples = image.samples();
                clear_targets(b, &targets, (0, 0, w, h), &c);
            }
        }
    }
}

/// Clears inside rendering: each rectangle of each colour attachment
/// named - one CLEAR_SURFACE per attachment, MRT_SELECT naming it, its
/// own value - and of the depth and the stencil, which go with the first
/// colour clear or alone (NVK's vkCmdClearAttachments). The write masks
/// do not apply (see `depth::Clear::word`).
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdClearAttachments(
    cb: vk::CommandBuffer, count: u32, attachments: *const vk::ClearAttachment,
    rects: u32, rect: *const vk::ClearRect,
) {
    let _profiled = Profiled::new(cb, crate::profile::What::Clear);
    let Some(b) = (unsafe { buffer(cb) }) else { return };
    let Some(pass) = b.pass else { return };
    let mut zs = zdepth::Clear::default();
    let mut colors: Vec<zdepth::Clear> = Vec::new();
    for a in unsafe { slice(attachments, count) } {
        if a.aspect_mask.contains(vk::ImageAspectFlags::COLOR) {
            let i = a.color_attachment as usize;
            if i < MAX_TARGETS && pass.colors[i].is_some() {
                colors.push(zdepth::Clear { rgba: Some(unsafe { a.clear_value.color.uint32 }), target: i as u32,
                                            ..Default::default() });
            }
        }
        if a.aspect_mask.contains(vk::ImageAspectFlags::DEPTH) && pass.has_depth {
            zs.depth = Some(unsafe { a.clear_value.depth_stencil.depth });
        }
        if a.aspect_mask.contains(vk::ImageAspectFlags::STENCIL) && pass.has_stencil {
            zs.stencil = Some(unsafe { a.clear_value.depth_stencil.stencil });
        }
    }
    if b.trace.is_some() {
        let mut line = alloc::format!("clear attachments, {rects} rects");
        for c in &colors {
            if let (Some(rgba), Some(a)) = (c.rgba, pass.colors.get(c.target as usize).copied().flatten()) {
                line.push_str(&alloc::format!("; c{} I{} {}", c.target, a.image().id,
                                              crate::capture::color_value(a.format, &rgba)));
                b.note_image(a.image, true);
            }
        }
        if let (Some(d), true) = (pass.depth, zs.depth.is_some() || zs.stencil.is_some()) {
            let depth = zs.depth.map(crate::capture::float).unwrap_or_else(|| "-".into());
            let stencil = zs.stencil.map(|v| alloc::format!("{v}")).unwrap_or_else(|| "-".into());
            line.push_str(&alloc::format!("; ds I{} depth {depth} stencil {stencil}", d.image().id));
            b.note_image(d.image, true);
        }
        b.note(|| line);
    }
    if let Some(first) = colors.first_mut() {
        first.depth = zs.depth;
        first.stencil = zs.stencil;
    } else if zs.word() != 0 {
        colors.push(zs);
    }
    for r in unsafe { slice(rect, rects) } {
        let first = r.base_array_layer;
        for c in &colors {
            clear_pass(b, r.rect, first..first.saturating_add(r.layer_count), c);
        }
    }
}

// ---- state ---------------------------------------------------------------

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdBindPipeline(
    cb: vk::CommandBuffer, point: vk::PipelineBindPoint, p: vk::Pipeline,
) {
    let Some(b) = (unsafe { buffer(cb) }) else { return };
    match (point, unsafe { object::<_, AnyPipeline>(p) }) {
        (vk::PipelineBindPoint::GRAPHICS, Some(AnyPipeline::Graphics(g))) => b.pipeline = g,
        (vk::PipelineBindPoint::COMPUTE, Some(AnyPipeline::Compute(c))) => b.compute.pipeline = c,
        (vk::PipelineBindPoint::GRAPHICS, None) => b.pipeline = core::ptr::null(),
        (vk::PipelineBindPoint::COMPUTE, None) => b.compute.pipeline = core::ptr::null(),
        _ => log!("vulkan: a pipeline bound at point {} that is not of that kind", point.as_raw()),
    }
}

fn bind_vertex_buffers(b: &mut CommandBuffer, first: u32, count: u32, buffers: *const vk::Buffer,
                       offsets: *const u64, sizes: *const u64, strides: *const u64) {
    for i in 0..count as usize {
        let n = first as usize + i;
        if n >= draw::STREAMS {
            log!("vulkan: vertex binding {n} - {} streams here", draw::STREAMS);
            return;
        }
        let offset = unsafe { *offsets.add(i) };
        // A null buffer (robustness 2) binds nothing: its reads are zeros.
        let (va, left) = match unsafe { object::<_, Buffer>(*buffers.add(i)) } {
            Some(buf) => (buf.gpu + offset, buf.size.saturating_sub(offset)),
            None => (0, 0),
        };
        let size = if sizes.is_null() { vk::WHOLE_SIZE } else { unsafe { *sizes.add(i) } };
        let bytes = if size == vk::WHOLE_SIZE { left } else { size.min(left) };
        let stride = if strides.is_null() { b.streams[n].2 } else { unsafe { *strides.add(i) as u32 } };
        b.streams[n] = (va, bytes.min(u32::MAX as u64) as u32, stride);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdBindVertexBuffers(
    cb: vk::CommandBuffer, first: u32, count: u32, buffers: *const vk::Buffer,
    offsets: *const u64,
) {
    if let Some(b) = unsafe { buffer(cb) } {
        bind_vertex_buffers(b, first, count, buffers, offsets, core::ptr::null(), core::ptr::null());
    }
}

/// With sizes, and with strides for a pipeline whose binding strides
/// are dynamic state.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdBindVertexBuffers2(
    cb: vk::CommandBuffer, first: u32, count: u32, buffers: *const vk::Buffer,
    offsets: *const u64, sizes: *const u64, strides: *const u64,
) {
    if let Some(b) = unsafe { buffer(cb) } {
        bind_vertex_buffers(b, first, count, buffers, offsets, sizes, strides);
    }
}

fn bind_index_buffer(b: &mut CommandBuffer, buf: vk::Buffer, offset: u64, size: u64, ty: vk::IndexType) {
    let code = match ty {
        vk::IndexType::UINT16 => draw::INDEX_SIZE_TWO_BYTES,
        vk::IndexType::UINT32 => draw::INDEX_SIZE_FOUR_BYTES,
        vk::IndexType::UINT8_EXT => draw::INDEX_SIZE_ONE_BYTE,
        _ => {
            log!("vulkan: index type {} is not drawn", ty.as_raw());
            b.index = None;
            return;
        }
    };
    let (va, left) = match unsafe { object::<_, Buffer>(buf) } {
        Some(buf) => (buf.gpu + offset, buf.size.saturating_sub(offset)),
        None => (0, 0),
    };
    let bytes = if size == vk::WHOLE_SIZE { left } else { size.min(left) };
    b.index = Some((va, bytes.min(u32::MAX as u64) as u32, code));
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdBindIndexBuffer(
    cb: vk::CommandBuffer, buf: vk::Buffer, offset: u64, ty: vk::IndexType,
) {
    if let Some(b) = unsafe { buffer(cb) } {
        bind_index_buffer(b, buf, offset, vk::WHOLE_SIZE, ty);
    }
}

/// Maintenance 5's: the same with the range's size.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdBindIndexBuffer2KHR(
    cb: vk::CommandBuffer, buf: vk::Buffer, offset: u64, size: u64, ty: vk::IndexType,
) {
    if let Some(b) = unsafe { buffer(cb) } {
        bind_index_buffer(b, buf, offset, size, ty);
    }
}

/// Viewports `first..first + count`; with `exact` (the WithCount call)
/// the count in use is `count`, otherwise as many as have been set.
fn set_viewports(cb: vk::CommandBuffer, first: u32, count: u32, viewports: *const vk::Viewport, exact: bool) {
    let Some(b) = (unsafe { buffer(cb) }) else { return };
    for k in 0..count {
        let v = unsafe { *viewports.add(k as usize) };
        match (first + k) as usize {
            0 => b.viewport = Some(v),
            i if i < draw::VIEWPORTS => b.more_viewports[i - 1] = v,
            _ => {}
        }
    }
    let end = (first + count).min(draw::VIEWPORTS as u32);
    b.viewport_count = if exact { end } else { b.viewport_count.max(end) };
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdSetViewport(
    cb: vk::CommandBuffer, first: u32, count: u32, viewports: *const vk::Viewport,
) {
    set_viewports(cb, first, count, viewports, false);
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdSetViewportWithCount(
    cb: vk::CommandBuffer, count: u32, viewports: *const vk::Viewport,
) {
    set_viewports(cb, 0, count, viewports, true);
}

/// Scissors as `set_viewports` sets viewports.
fn set_scissors(cb: vk::CommandBuffer, first: u32, count: u32, rects: *const vk::Rect2D, exact: bool) {
    let Some(b) = (unsafe { buffer(cb) }) else { return };
    for k in 0..count {
        let r = unsafe { *rects.add(k as usize) };
        match (first + k) as usize {
            0 => b.scissor = Some(r),
            i if i < draw::VIEWPORTS => b.more_scissors[i - 1] = r,
            _ => {}
        }
    }
    let end = (first + count).min(draw::VIEWPORTS as u32);
    b.scissor_count = if exact { end } else { b.scissor_count.max(end) };
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdSetScissor(
    cb: vk::CommandBuffer, first: u32, count: u32, rects: *const vk::Rect2D,
) {
    set_scissors(cb, first, count, rects, false);
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdSetScissorWithCount(
    cb: vk::CommandBuffer, count: u32, rects: *const vk::Rect2D,
) {
    set_scissors(cb, 0, count, rects, true);
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdSetCullMode(cb: vk::CommandBuffer, mode: vk::CullModeFlags) {
    if let Some(b) = unsafe { buffer(cb) } {
        b.cull.0 = mode;
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdSetFrontFace(cb: vk::CommandBuffer, face: vk::FrontFace) {
    if let Some(b) = unsafe { buffer(cb) } {
        b.cull.1 = face;
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdSetDepthBias(
    cb: vk::CommandBuffer, constant: f32, clamp: f32, slope: f32,
) {
    if let Some(b) = unsafe { buffer(cb) } {
        b.ds.bias_factors = [constant, clamp, slope];
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdSetBlendConstants(cb: vk::CommandBuffer, constants: *const [f32; 4]) {
    if let Some(b) = unsafe { buffer(cb) } {
        b.blend_constants = unsafe { *constants };
    }
}

/// The depth and stencil state a pipeline may leave dynamic, recorded
/// here and taken by each draw whose pipeline does.
fn set_ds(cb: vk::CommandBuffer, f: impl FnOnce(&mut DepthStencil)) {
    if let Some(b) = unsafe { buffer(cb) } {
        f(&mut b.ds);
    }
}

/// The faces a stencil call names.
fn faces(ds: &mut DepthStencil, which: vk::StencilFaceFlags, f: impl Fn(&mut crate::pipeline::Face)) {
    if which.contains(vk::StencilFaceFlags::FRONT) {
        f(&mut ds.front);
    }
    if which.contains(vk::StencilFaceFlags::BACK) {
        f(&mut ds.back);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdSetDepthBiasEnable(cb: vk::CommandBuffer, on: vk::Bool32) {
    set_ds(cb, |d| d.bias = on == vk::TRUE);
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdSetDepthTestEnable(cb: vk::CommandBuffer, on: vk::Bool32) {
    set_ds(cb, |d| d.test = on == vk::TRUE);
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdSetDepthWriteEnable(cb: vk::CommandBuffer, on: vk::Bool32) {
    set_ds(cb, |d| d.write = on == vk::TRUE);
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdSetDepthCompareOp(cb: vk::CommandBuffer, op: vk::CompareOp) {
    set_ds(cb, |d| d.compare = op.as_raw() as u32);
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdSetDepthBoundsTestEnable(cb: vk::CommandBuffer, on: vk::Bool32) {
    set_ds(cb, |d| d.bounds_test = on == vk::TRUE);
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdSetDepthBounds(cb: vk::CommandBuffer, min: f32, max: f32) {
    set_ds(cb, |d| d.bounds = (min, max));
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdSetStencilTestEnable(cb: vk::CommandBuffer, on: vk::Bool32) {
    set_ds(cb, |d| d.stencil_test = on == vk::TRUE);
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdSetStencilOp(
    cb: vk::CommandBuffer, which: vk::StencilFaceFlags, fail: vk::StencilOp, pass: vk::StencilOp,
    depth_fail: vk::StencilOp, compare: vk::CompareOp,
) {
    set_ds(cb, |d| faces(d, which, |f| {
        f.fail = fail.as_raw() as u32;
        f.pass = pass.as_raw() as u32;
        f.depth_fail = depth_fail.as_raw() as u32;
        f.compare = compare.as_raw() as u32;
    }));
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdSetStencilCompareMask(cb: vk::CommandBuffer, which: vk::StencilFaceFlags, m: u32) {
    set_ds(cb, |d| faces(d, which, |f| f.compare_mask = m));
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdSetStencilWriteMask(cb: vk::CommandBuffer, which: vk::StencilFaceFlags, m: u32) {
    set_ds(cb, |d| faces(d, which, |f| f.write_mask = m));
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdSetStencilReference(cb: vk::CommandBuffer, which: vk::StencilFaceFlags, r: u32) {
    set_ds(cb, |d| faces(d, which, |f| f.reference = r));
}

// ---- drawing ---------------------------------------------------------------

/// An indirect draw's arguments: the card address of the first
/// Vk*IndirectCommand, how many draws, the bytes from one to the next.
#[derive(Clone, Copy)]
struct Indirect {
    va: u64,
    count: u32,
    stride: u32,
}

/// One draw, everything it needs from the pipeline and the command
/// buffer written out with it - or, with `indirect`, everything but the
/// arguments, which the card reads from the program's buffer.
fn record_draw(b: &mut CommandBuffer, first_vertex: u32, vertex_count: u32, instances: (u32, u32),
               index: Option<(u32, u32, i32)>, indirect: Option<Indirect>) {
    let (Some(pass), Some(pipeline)) = (b.pass, unsafe { b.pipeline.as_ref() }) else {
        log!("vulkan: a draw outside rendering, or with no pipeline bound");
        return;
    };
    let Some((targets, width, height)) = pass_targets(&pass) else { return };
    for (i, c) in pass.colors.iter().enumerate() {
        if let Some(a) = c {
            if pipeline.colors[i] != a.format && pipeline.colors[i] != vk::Format::UNDEFINED {
                log!("vulkan: a pipeline made for format {} drawing into {} at attachment {i}",
                     pipeline.colors[i].as_raw(), a.format.as_raw());
            }
        }
    }
    if pipeline.samples != pass.samples {
        once(Once::Samples, "vulkan: a pipeline made for one sample count drawing into attachments of \
                             another - drawn with the attachments' count; rasterizationSamples must be theirs");
    }
    let dev = unsafe { &*b.device };
    // How the pixels meet the targets: the pipeline's, the blend constant
    // from the command buffer where the pipeline leaves it dynamic, and
    // nothing at all written to a slot the pass has no attachment in.
    let mut blend = pipeline.blend;
    if pipeline.dynamic_constants {
        blend.constants = b.blend_constants.map(f32::to_bits);
    }
    for (t, c) in blend.targets.iter_mut().zip(pass.colors.iter()) {
        if c.is_none() {
            *t = nvpush::blend::Target { write: 0, ..nvpush::blend::Target::OPAQUE };
        }
    }
    let v = b.viewport.or(pipeline.viewport).unwrap_or(vk::Viewport {
        x: 0.0, y: 0.0, width: width as f32, height: height as f32,
        min_depth: 0.0, max_depth: 1.0,
    });
    // The depth state: the pipeline's, what it leaves dynamic from the
    // command buffer, and the tests only where their aspect is attached
    // (as NVK: a test with nothing to test against is off).
    let ds = pipeline.depth.with_dynamic(pipeline.depth_dynamic, &b.ds);
    let zf = pass.depth.and_then(|a| a.image().info.zeta);
    let depth = zdepth::Depth {
        test: ds.test && pass.has_depth,
        write: ds.write && pass.has_depth,
        compare: ds.compare,
        bounds_test: ds.bounds_test && pass.has_depth,
        bounds: ds.bounds,
        stencil_test: ds.stencil_test && pass.has_stencil,
        front: ds.front,
        back: ds.back,
        bias: ds.bias,
        bias_factors: ds.bias_factors,
        clamp: pipeline.clamp,
        clip: pipeline.clip,
        float_depth: zf.is_some_and(|z| z.float),
    };
    let rect = |s: vk::Rect2D| [s.offset.x.max(0) as u32, s.offset.y.max(0) as u32, s.extent.width, s.extent.height];
    let scissor = b.scissor.or(pipeline.scissor).map(rect);
    // Viewports past the first, with their scissors (none past the
    // scissors set): what a shader writing its viewport index draws to.
    let more_viewports: Vec<([f32; 6], Option<[u32; 4]>)> = (1..b.viewport_count as usize)
        .map(|i| {
            let v = b.more_viewports[i - 1];
            ([v.x, v.y, v.width, v.height, v.min_depth, v.max_depth],
             (i < b.scissor_count as usize).then(|| rect(b.more_scissors[i - 1])))
        })
        .collect();
    // The streams the pipeline describes, up to the last of them.
    // On the heap: a frame past a page would need __chkstk, which the
    // driver has not got, and eight colour targets' state is already in
    // this one.
    let used = pipeline.bindings.iter().rposition(|b| b.is_some()).map(|i| i + 1).unwrap_or(0);
    let mut streams = alloc::vec![draw::Stream::default(); used];
    for (s, st) in streams.iter_mut().enumerate() {
        if let Some((stride, divisor)) = pipeline.bindings[s] {
            *st = draw::Stream {
                va: b.streams[s].0, bytes: b.streams[s].1,
                stride: stride.unwrap_or(b.streams[s].2), divisor,
            };
        }
    }
    let (cull_mode, front) = pipeline.cull.unwrap_or(b.cull);
    let cull = match cull_mode {
        vk::CullModeFlags::NONE => None,
        vk::CullModeFlags::FRONT => Some(draw::CULL_FRONT),
        vk::CullModeFlags::BACK => Some(draw::CULL_BACK),
        _ => Some(draw::CULL_FRONT_AND_BACK),
    };
    let index = match (index, b.index) {
        (Some((first, count, base)), Some((va, bytes, size))) => Some(draw::Index {
            va, bytes, size, first, count, base_vertex: base,
        }),
        (Some(_), None) => {
            log!("vulkan: an indexed draw with no index buffer bound");
            return;
        }
        _ => None,
    };
    let textures = b.pushed || b.null_buffers != 0
        || b.sets.iter().chain(b.buffers.iter()).any(|s| s.1 != 0);
    let d = draw::Draw {
        class_engine: dev.gr,
        targets,
        blend,
        width,
        height,
        viewport: [v.x, v.y, v.width, v.height, v.min_depth, v.max_depth],
        depth,
        scissor,
        more_viewports: &more_viewports,
        zero_va: dev.scratch.1 + ZERO_AT,
        streams: &streams,
        attributes: pipeline.attributes,
        vs_va: pipeline.vs.0,
        vs_registers: pipeline.vs.1,
        vs_prefetch: pipeline.vs.2,
        fs_va: pipeline.fs.0,
        fs_registers: pipeline.fs.1,
        fs_prefetch: pipeline.fs.2,
        gs: pipeline.gs,
        layer_from_shader: pipeline.writes_layer,
        topology: pipeline.topology.0,
        draw_topology: pipeline.topology.1,
        first_vertex,
        vertex_count,
        instances,
        index,
        restart: pipeline.restart,
        early_z: pipeline.early_z,
        cull,
        front_face: if front == vk::FrontFace::CLOCKWISE { draw::FRONT_FACE_CW } else { draw::FRONT_FACE_CCW },
        semaphore_va: dev.scratch.1 + REPORT_AT + 16,
        payload: 0,
        textures: textures.then(|| draw::Textures {
            tic_va: dev.tic.mem.1, tic_limit: POOL_ENTRIES - 1,
            tsc_va: dev.tsc.mem.1, tsc_limit: SAMPLER_ENTRIES - 1,
            sets: b.sets,
            buffers: b.buffers,
            push: if b.pushed { dev.scratch.1 + PUSH_AT } else { 0 },
            null_buffers: b.null_buffers,
        }),
    };
    if b.trace.is_some() {
        trace_draw(b, pipeline, &d, indirect.as_ref());
    }
    if let Some(ind) = indirect {
        draw_indirect(b, &d, pipeline.draw_params, ind);
        dev.draws.fetch_add(ind.count as u64, Relaxed);
        return;
    }
    // The draw parameters, for a vertex shader that reads them: the
    // base vertex (the first vertex, or the indexed draw's vertex
    // offset), the base instance, and the draw index (0: a direct draw
    // is never one of several).
    if pipeline.draw_params {
        let base_vertex = match &d.index { Some(i) => i.base_vertex as u32, None => first_vertex };
        let data = [base_vertex, instances.1, 0];
        let va = dev.scratch.1 + DRAW_AT;
        if b.shadowed() {
            b.recorder().draw_params(dev.gr, va, &data);
            b.mark();
        } else {
            b.emit(&draw::draw_params(dev.gr, va, &data));
        }
    }
    if matches!(dev.draws.load(Relaxed), 0 | 1 | 120 | 121) {
        describe_draw(dev.draws.load(Relaxed), &d, pipeline);
    }
    let before = b.words.len();
    if b.shadowed() {
        let mut r = b.recorder();
        r.draw(&d);
        let missed = core::mem::take(&mut r.shadow.violations);
        if missed > 0 {
            log!("vulkan: STATE CHECK - a skipped state group would have sent {missed} runs at draw {}",
                 dev.draws.load(Relaxed));
            dev.violations.fetch_add(missed as u64, Relaxed);
        }
        b.mark();
    } else {
        b.emit(&draw::draw_stream(&d));
    }
    dev.draws.fetch_add(1, Relaxed);
    dev.draw_words.fetch_add((b.words.len() - before) as u64, Relaxed);
}

/// A draw's line in the frame capture's trace: its shaders by dump
/// number (vertex/fragment, or vertex/geometry/fragment), what it draws,
/// and the storage images its sets name.
#[inline(never)]
fn trace_draw(b: &mut CommandBuffer, pipeline: &Pipeline, d: &draw::Draw<'_>, indirect: Option<&Indirect>) {
    let n = |k: usize| match pipeline.dumps[k] {
        u32::MAX => alloc::string::String::from("-"),
        v => alloc::format!("{v}"),
    };
    let shaders = if pipeline.gs.is_some() { alloc::format!("{}/{}/{}", n(0), n(1), n(2)) }
                  else { alloc::format!("{}/{}", n(0), n(2)) };
    let instances = alloc::format!("{} instances from {}", d.instances.0, d.instances.1);
    let what = match (indirect, &d.index) {
        (Some(ind), i) => alloc::format!("indirect{}, {} draws, stride {}", if i.is_some() { " indexed" } else { "" },
                                         ind.count, ind.stride),
        (None, Some(i)) => alloc::format!("{} indices from {} base vertex {}, {instances}", i.count, i.first,
                                          i.base_vertex),
        (None, None) => alloc::format!("{} vertices from {}, {instances}", d.vertex_count, d.first_vertex),
    };
    let storage = storage_written(b, false);
    let mut line = alloc::format!("draw p{shaders} {what}");
    for &img in &storage {
        line.push_str(&alloc::format!(" storage I{}", unsafe { (*img).id }));
        b.note_image(img, true);
    }
    b.note(|| line);
}

/// The storage images the sets bound at a binding point name: what a
/// draw or dispatch may write. Read as the command is recorded, which is
/// when DXVK has written its sets.
fn storage_written(b: &CommandBuffer, compute: bool) -> Vec<*mut Image> {
    let mut out = Vec::new();
    for &set in &b.bound[compute as usize] {
        let Some(set) = (unsafe { set.as_ref() }) else { continue };
        for slot in set.shape.slots.iter().filter(|s| s.kind == vk::DescriptorType::STORAGE_IMAGE) {
            for e in 0..slot.count.min(256) {
                let at = slot.offset as u64 + 4 * e as u64;
                if at + 4 > set.shape.bytes as u64 {
                    break;
                }
                let tic = unsafe { core::ptr::read_volatile((set.cpu + at) as *const u32) };
                if let Some(img) = crate::capture::storage_image(tic) {
                    if !out.contains(&img) {
                        out.push(img);
                    }
                }
            }
        }
    }
    out
}

/// A draw, said in full in the log: everything the card is told, and
/// what the vertex and constant buffers hold as it is recorded (the
/// values the previous frames left - a buffer this command buffer
/// updates first is shown as it was before). For a window that stays
/// empty while its clear shows, this is where the draw went.
#[inline(never)]
fn describe_draw(n: u64, d: &draw::Draw<'_>, pipeline: &Pipeline) {
    let floats = |w: &[u32]| -> alloc::string::String {
        let mut out = alloc::string::String::new();
        for (i, x) in w.iter().enumerate() {
            if i > 0 { out.push(' '); }
            let f = f32::from_bits(*x);
            // Two decimals by hand: no float formatting in the DLL.
            let neg = f < 0.0;
            let a = if neg { -f } else { f };
            if !(a < 1.0e9) {
                out.push_str(&alloc::format!("{:#x}", x));
                continue;
            }
            let h = (a * 100.0 + 0.5) as u64;
            out.push_str(&alloc::format!("{}{}.{:02}", if neg { "-" } else { "" }, h / 100, h % 100));
        }
        out
    };
    let vp: alloc::vec::Vec<u32> = d.viewport.iter().map(|f| f.to_bits()).collect();
    log!("vulkan: draw {n}: {} vertices from {}, instances {:?}, indexed {}, topology {:#x}/{:#x}, \
          viewport {}, scissor {:?}, cull {:?} front {:#x}, target {:#x} {}x{} format {:#x}",
         d.vertex_count, d.first_vertex, d.instances, d.index.is_some(), d.topology, d.draw_topology,
         floats(&vp), d.scissor, d.cull, d.front_face, d.targets.colors[0].surface.va, d.width, d.height,
         d.targets.colors[0].format);
    for (i, c) in d.targets.colors.iter().enumerate().take(d.targets.count as usize).skip(1) {
        log!("vulkan: draw {n}: colour target {i} {:#x} format {:#x} memory {:#x}", c.surface.va, c.format, c.memory);
    }
    for (i, t) in d.blend.targets.iter().enumerate().take(d.targets.count as usize) {
        log!("vulkan: draw {n}: target {i} blend {} colour {}/{} op {} alpha {}/{} op {} write {:#x}",
             t.enable, t.src_color, t.dst_color, t.color_op, t.src_alpha, t.dst_alpha, t.alpha_op, t.write);
    }
    if let Some(z) = &d.targets.zeta {
        let dd = &d.depth;
        log!("vulkan: draw {n}: zeta target {:#x} format {:#x} {}x{} (block height {} GOBs), colour memory {:#x}; \
              depth test {} write {} compare {} stencil {} bias {} clamp {} clip {}",
             z.va, z.format, z.layout.row_stride / z.texel, z.height, 1u32 << z.layout.y_log2, d.targets.colors[0].memory,
             dd.test, dd.write, dd.compare, dd.stencil_test, dd.bias, dd.clamp, dd.clip);
    }
    for (s, st) in d.streams.iter().enumerate() {
        let first = crate::device::card_words(st.va, 8).map(|w| floats(&w)).unwrap_or_default();
        log!("vulkan: draw {n}: stream {s} at {:#x}, {} bytes, stride {}, divisor {}; first vertex {first}",
             st.va, st.bytes, st.stride, st.divisor);
    }
    let attrs: alloc::vec::Vec<alloc::string::String> = pipeline.attributes.iter().enumerate()
        .filter(|(_, a)| **a != 0).map(|(i, a)| alloc::format!("{i}:{a:#x}")).collect();
    log!("vulkan: draw {n}: attributes {}; shaders vs {:#x} ({} regs) fs {:#x} ({} regs)",
         attrs.join(" "), d.vs_va, d.vs_registers, d.fs_va, d.fs_registers);
    if let Some(x) = &d.textures {
        for (k, (va, bytes)) in x.buffers.iter().enumerate() {
            if *bytes == 0 {
                continue;
            }
            let w = crate::device::card_words(*va, 16).map(|w| floats(&w)).unwrap_or_default();
            log!("vulkan: draw {n}: constant buffer {k} at {:#x}, {} bytes: {w}", va, bytes);
        }
        let sets: alloc::vec::Vec<alloc::string::String> = x.sets.iter().enumerate()
            .filter(|(_, s)| s.1 != 0).map(|(i, s)| alloc::format!("{i}:{:#x}+{}", s.0, s.1)).collect();
        log!("vulkan: draw {n}: sets {}, push {:#x}, null buffers {:#x}", sets.join(" "), x.push, x.null_buffers);
    } else {
        log!("vulkan: draw {n}: no descriptors bound");
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdDraw(
    cb: vk::CommandBuffer, vertex_count: u32, instances: u32, first_vertex: u32, first_instance: u32,
) {
    let _profiled = Profiled::new(cb, crate::profile::What::Draw);
    if let Some(b) = unsafe { buffer(cb) } {
        if vertex_count > 0 && instances > 0 {
            record_draw(b, first_vertex, vertex_count, (instances, first_instance), None, None);
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdDrawIndexed(
    cb: vk::CommandBuffer, index_count: u32, instances: u32, first_index: u32, vertex_offset: i32,
    first_instance: u32,
) {
    let _profiled = Profiled::new(cb, crate::profile::What::Draw);
    if let Some(b) = unsafe { buffer(cb) } {
        if index_count > 0 && instances > 0 {
            record_draw(b, 0, 0, (instances, first_instance), Some((first_index, index_count, vertex_offset)), None);
        }
    }
}

/// The draws of an indirect draw, after the state they share: each a copy
/// of `report::indirect_fragment` in the command buffer's upload memory,
/// whose argument words the copy engine fills from the program's buffer -
/// one copy per run of arguments for all the draws at once, a line a
/// draw - and which the card then fetches as a segment of its own, with
/// SYNC_WAIT, so only after the copies are done. The 3D engine is idle
/// before the copies (as before any copy here), so arguments written by
/// draws before - behind the barrier Vulkan asks for - are there to read.
/// It is NVK's indirect draw with the copy engine and the method
/// processor where NVK has its MME: the arguments become methods by being
/// fetched as a pushbuffer.
#[inline(never)]
fn draw_indirect(b: &mut CommandBuffer, d: &draw::Draw<'_>, params: bool, ind: Indirect) {
    let dev = unsafe { &*b.device };
    let (ce, word) = (dev.ce, dev.scratch.1 + COPY_AT);
    let params_va = params.then_some(dev.scratch.1 + DRAW_AT);
    if b.shadowed() {
        let mut r = b.recorder();
        r.draw_state(d);
        if let Some(va) = params_va {
            r.bind_draw_params(va);
        }
        let missed = core::mem::take(&mut r.shadow.violations);
        if missed > 0 {
            log!("vulkan: STATE CHECK - a skipped state group would have sent {missed} runs at an indirect draw");
            dev.violations.fetch_add(missed as u64, Relaxed);
        }
        b.mark();
    } else {
        let mut w = draw::draw_stream_state(d);
        if let Some(va) = params_va {
            use nvpush::gpfifo::{header, GR_SUBCHANNEL};
            w.extend_from_slice(&[header(draw::SET_CONSTANT_BUFFER_SELECTOR_A, 3, GR_SUBCHANNEL), 256,
                                  (va >> 32) as u32, va as u32,
                                  header(draw::BIND_GROUP_CONSTANT_BUFFER + draw::VERTEX_BINDING * draw::BIND_GROUP_STRIDE,
                                         1, GR_SUBCHANNEL),
                                  1 | (draw::DRAW_PARAMS_SLOT << 4)]);
        }
        b.emit(&w);
    }
    let control = d.draw_topology | draw::INSTANCE_ITERATE;
    let frag = report::indirect_fragment(d.index.is_some(), control, params_va);
    let per = frag.words.len();
    // As many draws a fragment as fit in an upload chunk.
    let batch = ((Uploads::CHUNK as usize / 4) / per).max(1) as u32;
    let mut first = 0u32;
    while first < ind.count {
        let n = batch.min(ind.count - first);
        let Some((cpu, gpu)) = b.uploads.take(n as u64 * per as u64 * 4) else {
            log!("vulkan: no card memory for an indirect draw's fragment - {} draws dropped", ind.count - first);
            break;
        };
        for i in 0..n {
            let at = cpu + i as u64 * per as u64 * 4;
            for (k, w) in frag.words.iter().enumerate() {
                let w = if Some(k) == frag.index_word { first + i } else { *w };
                unsafe { core::ptr::write_volatile((at as *mut u32).add(k), w) };
            }
        }
        LAST_FRAGMENT.0.store(cpu + (n as u64 - 1) * per as u64 * 4, Relaxed);
        LAST_FRAGMENT.1.store(per as u32, Relaxed);
        wait_for_idle(b);
        let src = ind.va + first as u64 * ind.stride as u64;
        let mut w = Vec::with_capacity(8 + 17 * frag.patches.len());
        w.extend_from_slice(&nvpush::gpfifo::release(word, 0));
        for (k, &(offset, bytes, at)) in frag.patches.iter().enumerate() {
            w.extend_from_slice(&nvpush::gpfifo::ce_copy_rect(
                ce, src + offset as u64, ind.stride.max(bytes), gpu + at as u64 * 4, per as u32 * 4, bytes, n,
                word, k as u32 + 1));
        }
        w.extend_from_slice(&nvpush::gpfifo::acquire(word, frag.patches.len() as u32));
        b.emit(&w);
        b.fetch(gpu, n * per as u32);
        first += n;
    }
    if b.shadowed() {
        b.recorder().forget(&report::fragment_methods(params));
    }
}

/// Where the last indirect draw recorded has its fragment, and its words.
static LAST_FRAGMENT: (core::sync::atomic::AtomicU64, core::sync::atomic::AtomicU32) =
    (core::sync::atomic::AtomicU64::new(0), core::sync::atomic::AtomicU32::new(0));

/// This driver's own, for VKSYNC: the last indirect draw's fragment as it
/// stands in memory - after the draw has run, the methods and arguments
/// the card fetched. The command buffer must still be there. Returns the
/// words written to `out`, `max` at most.
pub unsafe extern "system" fn vkGetIndirectFragmentMUNINN(out: *mut u32, max: u32) -> u32 {
    let (at, n) = (LAST_FRAGMENT.0.load(Relaxed), LAST_FRAGMENT.1.load(Relaxed).min(max));
    if at == 0 {
        return 0;
    }
    for i in 0..n as usize {
        unsafe { *out.add(i) = core::ptr::read_volatile((at as *const u32).add(i)) };
    }
    n
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdDrawIndirect(
    cb: vk::CommandBuffer, buf: vk::Buffer, offset: u64, count: u32, stride: u32,
) {
    let _profiled = Profiled::new(cb, crate::profile::What::Draw);
    let (Some(b), Some(buf)) = (unsafe { buffer(cb) }, unsafe { object::<_, Buffer>(buf) }) else { return };
    if count > 0 && buf.gpu != 0 {
        let stride = if count > 1 { stride } else { 16 };
        record_draw(b, 0, 0, (1, 0), None, Some(Indirect { va: buf.gpu + offset, count, stride }));
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdDrawIndexedIndirect(
    cb: vk::CommandBuffer, buf: vk::Buffer, offset: u64, count: u32, stride: u32,
) {
    let _profiled = Profiled::new(cb, crate::profile::What::Draw);
    let (Some(b), Some(buf)) = (unsafe { buffer(cb) }, unsafe { object::<_, Buffer>(buf) }) else { return };
    if count > 0 && buf.gpu != 0 {
        let stride = if count > 1 { stride } else { 20 };
        record_draw(b, 0, 0, (1, 0), Some((0, 0, 0)), Some(Indirect { va: buf.gpu + offset, count, stride }));
    }
}

// ---- push constants and descriptor sets -----------------------------------

/// Push constants go into the stream where they are recorded, so each
/// draw reads the values pushed before it (see nvpush's push_constants).
fn push(b: &mut CommandBuffer, offset: u32, size: u32, values: *const c_void) {
    if offset % 4 != 0 || size % 4 != 0 || offset + size > 256 {
        log!("vulkan: push constants at {offset}+{size} - 256 bytes in whole words are held");
        return;
    }
    let data = unsafe { core::slice::from_raw_parts(values as *const u32, size as usize / 4) };
    b.push_data[offset as usize / 4..(offset + size) as usize / 4].copy_from_slice(data);
    let dev = unsafe { &*b.device };
    let (gr, va) = (dev.gr, dev.scratch.1 + PUSH_AT);
    if b.shadowed() {
        b.recorder().push_constants(gr, va, offset, data);
        b.mark();
    } else {
        b.emit(&draw::push_constants(gr, va, offset, data));
    }
    b.pushed = true;
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdPushConstants(
    cb: vk::CommandBuffer, _layout: vk::PipelineLayout, _stages: vk::ShaderStageFlags,
    offset: u32, size: u32, values: *const c_void,
) {
    if let Some(b) = unsafe { buffer(cb) } {
        push(b, offset, size, values);
    }
}

/// Maintenance 6's: the same, described by a structure.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdPushConstants2KHR(
    cb: vk::CommandBuffer, info: *const vk::PushConstantsInfoKHR<'_>,
) {
    if let Some(b) = unsafe { buffer(cb) } {
        let i = unsafe { &*info };
        push(b, i.offset, i.size, i.p_values);
    }
}

/// Sets bound: each set's memory as its constant buffer, and each of
/// its uniform buffers - read out of the set now, which Vulkan allows
/// since a bound set may not change until the commands are done (and
/// update-after-bind is refused for uniform buffers) - as constant
/// buffers of their own, at the slots the layout gave them. Dynamic
/// offsets are taken in order of set, binding and element: a uniform
/// buffer's moves its constant buffer; every dynamic buffer's is also a
/// word of slot 0 (draw::DYNAMIC_AT) that a shader reading the buffer by
/// address adds - a storage buffer, or a uniform buffer with no
/// constant buffer slot - written into the stream for draws, kept for
/// each dispatch's own copy. `compute`: the compute
/// binding point, which has bindings of its own.
fn bind_sets(b: &mut CommandBuffer, layout: vk::PipelineLayout, first: u32, sets: &[vk::DescriptorSet],
             offsets: &[u32], compute: bool) {
    let layout = unsafe { object::<_, PipelineLayout>(layout) };
    let mut next_dynamic = 0usize;
    // Dynamic storage offsets for draws, written once the sets are read.
    let mut storage_words: Vec<(usize, u32)> = Vec::new();
    for (i, s) in sets.iter().enumerate() {
        let n = first as usize + i;
        if n >= draw::SETS {
            log!("vulkan: descriptor set {n} - {} are bound here", draw::SETS);
            break;
        }
        let (bound_sets, _, _) = targets(b, compute);
        let Some(set) = (unsafe { object::<_, DescriptorSet>(*s) }) else {
            bound_sets[n] = (0, 0);
            b.bound[compute as usize][n] = core::ptr::null();
            continue;
        };
        bound_sets[n] = (set.gpu, set.shape.bytes);
        b.bound[compute as usize][n] = set;
        // Every dynamic descriptor of the set takes the next offset, in
        // binding order - storage buffers too, so a uniform buffer after
        // one gets its own.
        let mut taken: Vec<(u32, u32)> = Vec::new();
        for slot in &set.shape.slots {
            if slot.kind == vk::DescriptorType::UNIFORM_BUFFER_DYNAMIC
                || slot.kind == vk::DescriptorType::STORAGE_BUFFER_DYNAMIC
            {
                for e in 0..slot.count {
                    let o = offsets.get(next_dynamic).copied().unwrap_or(0);
                    next_dynamic += 1;
                    if slot.kind == vk::DescriptorType::UNIFORM_BUFFER_DYNAMIC {
                        taken.push((slot.binding * 0x1_0000 + e, o));
                    }
                    // Every dynamic buffer's word, for a shader that
                    // reads it by address: a storage buffer, or a
                    // uniform buffer past the constant buffer slots.
                    if let Some(d) = layout.as_ref().and_then(|l| {
                        l.dynamic.iter().find(|d| d.set == n as u32 && d.binding == slot.binding)
                    }) {
                        if e < d.count && d.first + (e as usize) < draw::DYNAMIC_WORDS {
                            storage_words.push((d.first + e as usize, o));
                        }
                    }
                }
            }
        }
        let Some(layout) = layout.as_ref() else { continue };
        for ub in layout.buffers.iter().filter(|u| u.set == n as u32) {
            let Some(slot) = set.shape.find(ub.binding) else { continue };
            for e in 0..ub.count {
                let (mut va, range) = uniform_buffer(set, slot, e);
                let k = ub.first + e as usize;
                let (_, buffers, null_buffers) = targets(b, compute);
                if k >= buffers.len() {
                    continue;
                }
                if va == 0 {
                    // A null descriptor: bound invalid, read as zeros.
                    buffers[k] = (0, 0);
                    *null_buffers |= 1 << k;
                    continue;
                }
                if let Some((_, o)) = taken.iter().find(|t| t.0 == ub.binding * 0x1_0000 + e) {
                    va += *o as u64;
                }
                // A constant buffer is at most 64 KiB; bound in 256-byte
                // steps, the alignment its address already keeps.
                let bytes = range.min(65536).next_multiple_of(256).min(65536) as u32;
                buffers[k] = (va, bytes);
                *null_buffers &= !(1 << k);
            }
        }
    }
    if compute {
        for (k, o) in storage_words {
            b.compute.dynamic[k] = o;
        }
    } else if !storage_words.is_empty() {
        let dev = unsafe { &*b.device };
        let (gr, va) = (dev.gr, dev.scratch.1 + PUSH_AT);
        for (k, o) in storage_words {
            let at = draw::DYNAMIC_AT + 4 * k as u32;
            if b.shadowed() {
                b.recorder().push_constants(gr, va, at, &[o]);
                b.mark();
            } else {
                b.emit(&draw::push_constants(gr, va, at, &[o]));
            }
        }
        b.pushed = true;
    }
}

/// A binding point's sets, uniform buffers and null-buffer mask.
#[allow(clippy::type_complexity)]
fn targets(b: &mut CommandBuffer, compute: bool)
           -> (&mut [(u64, u32); draw::SETS], &mut [(u64, u32); draw::BUFFERS], &mut u16) {
    if compute {
        (&mut b.compute.sets, &mut b.compute.buffers, &mut b.compute.null_buffers)
    } else {
        (&mut b.sets, &mut b.buffers, &mut b.null_buffers)
    }
}

unsafe fn slice<'a, T>(at: *const T, n: u32) -> &'a [T] {
    if at.is_null() || n == 0 { &[] } else { unsafe { core::slice::from_raw_parts(at, n as usize) } }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdBindDescriptorSets(
    cb: vk::CommandBuffer, point: vk::PipelineBindPoint, layout: vk::PipelineLayout,
    first: u32, count: u32, sets: *const vk::DescriptorSet, dynamic: u32, offsets: *const u32,
) {
    let Some(b) = (unsafe { buffer(cb) }) else { return };
    let compute = match point {
        vk::PipelineBindPoint::GRAPHICS => false,
        vk::PipelineBindPoint::COMPUTE => true,
        _ => return,
    };
    let (sets, offsets) = unsafe { (slice(sets, count), slice(offsets, dynamic)) };
    bind_sets(b, layout, first, sets, offsets, compute);
}

/// Maintenance 6's: the stages say which bind points - graphics,
/// compute, or both.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdBindDescriptorSets2KHR(
    cb: vk::CommandBuffer, info: *const vk::BindDescriptorSetsInfoKHR<'_>,
) {
    let Some(b) = (unsafe { buffer(cb) }) else { return };
    let i = unsafe { &*info };
    let (sets, offsets) = unsafe {
        (slice(i.p_descriptor_sets, i.descriptor_set_count), slice(i.p_dynamic_offsets, i.dynamic_offset_count))
    };
    if i.stage_flags.intersects(vk::ShaderStageFlags::ALL_GRAPHICS) {
        bind_sets(b, i.layout, i.first_set, sets, offsets, false);
    }
    if i.stage_flags.contains(vk::ShaderStageFlags::COMPUTE) {
        bind_sets(b, i.layout, i.first_set, sets, offsets, true);
    }
}

// ---- dispatches --------------------------------------------------------------

/// A grid's slot 0: a draw's (draw::PUSH_BYTES) and the shared memory
/// check's words after them, at `shader::SHARED_CHECK_AT`.
const GRID_SLOT0_BYTES: u32 = draw::PUSH_BYTES + shader::SHARED_CHECK_BYTES;
const _: () = assert!(shader::SHARED_CHECK_AT as u32 == draw::PUSH_BYTES);

/// A grid: its constant buffer (the push constants as they stand, the
/// group counts at byte 256, the dynamic storage offsets, the shared
/// memory check's words at 512) and its QMD
/// written into the command buffer's upload memory, and the launch.
/// Slot 0 is that buffer, 1-4 the sets, 5-7 the first three uniform
/// buffers; a null uniform buffer is bound to zeros.
///
/// `indirect`: the card address of a VkDispatchIndirectCommand. The
/// group counts are then the copy engine's to write, from that buffer,
/// into the QMD's CTA_RASTER_WIDTH, HEIGHT and DEPTH (words 12 to 14,
/// each its own word; Vulkan's maxComputeWorkGroupCount of 65535 keeps a
/// count inside the 16 bits HEIGHT and DEPTH have, so a whole word copied
/// writes the zeros above them the QMD already holds) and into the
/// constant buffer's group counts, before the launch: the compute engine
/// reads the QMD when the launch reaches it, which is after the copies
/// (the queue waits for them), as NVK's indirect dispatch writes the same
/// words with an inline transfer from the buffer.
fn record_dispatch(b: &mut CommandBuffer, groups: [u32; 3], indirect: Option<u64>) {
    let Some(p) = (unsafe { b.compute.pipeline.as_ref() }) else {
        log!("vulkan: a dispatch with no compute pipeline bound");
        return;
    };
    if groups.contains(&0) {
        return;
    }
    b.grid = if indirect.is_some() { 0 } else { groups.iter().fold(1u32, |n, g| n.saturating_mul(*g)) };
    let dev = unsafe { &*b.device };
    let (Some(root), Some(qmd_at)) = (b.uploads.take(GRID_SLOT0_BYTES as u64), b.uploads.take(256)) else {
        log!("vulkan: no card memory for a dispatch's QMD");
        return;
    };
    let mut words = [0u32; GRID_SLOT0_BYTES as usize / 4];
    words[..64].copy_from_slice(&b.push_data);
    words[64..67].copy_from_slice(&groups);
    let d = draw::DYNAMIC_AT as usize / 4;
    words[d..d + draw::DYNAMIC_WORDS].copy_from_slice(&b.compute.dynamic);
    // The shared memory check's words: where a record goes, and the tag
    // it is written with - the pipeline's dump number (zeros with no
    // buffer; such a device's shaders are compiled without the check).
    let at = shader::SHARED_CHECK_AT as usize / 4;
    let record = dev.shared_check.1;
    words[at..at + 3].copy_from_slice(&[record as u32, (record >> 32) as u32, p.dump]);
    for (k, w) in words.iter().enumerate() {
        unsafe { core::ptr::write_volatile((root.0 as *mut u32).add(k), *w) };
    }
    let mut cbs = [(0u64, 0u32); COMPUTE_SLOTS];
    cbs[0] = (root.1, GRID_SLOT0_BYTES);
    for (s, set) in b.compute.sets.iter().enumerate() {
        cbs[1 + s] = *set;
    }
    for k in 0..COMPUTE_SLOTS - draw::BUFFER_SLOT as usize {
        cbs[draw::BUFFER_SLOT as usize + k] = if b.compute.null_buffers & (1 << k) != 0 {
            (dev.scratch.1 + ZERO_AT, 256)
        } else {
            b.compute.buffers[k]
        };
    }
    let grid = nvpush::gpfifo::compute::Grid {
        code_va: p.code, registers: p.registers, groups, local: p.info.local_size,
        shared_bytes: p.info.shared_bytes, barriers: p.info.barriers, cbs,
    };
    let qmd = nvpush::gpfifo::compute::grid_qmd(&grid);
    for (k, w) in qmd.iter().enumerate() {
        unsafe { core::ptr::write_volatile((qmd_at.0 as *mut u32).add(k), *w) };
    }
    if let Some(va) = indirect {
        wait_for_idle(b);
        let word = dev.scratch.1 + COPY_AT;
        let mut w = Vec::with_capacity(48);
        w.extend_from_slice(&nvpush::gpfifo::release(word, 0));
        w.extend_from_slice(&nvpush::gpfifo::ce_copy_rect(dev.ce, va, 12, qmd_at.1 + 48, 12, 12, 1, word, 1));
        w.extend_from_slice(&nvpush::gpfifo::ce_copy_rect(dev.ce, va, 12, root.1 + 256, 12, 12, 1, word, 2));
        w.extend_from_slice(&nvpush::gpfifo::acquire(word, 2));
        b.emit(&w);
    }
    // Compute invocations for a pipeline statistics query: the groups
    // times the workgroup, added on the card in stream order. An
    // indirect dispatch's groups are not known here.
    if let Some(at) = b.stats_cs {
        if indirect.is_some() {
            once(Once::IndirectInvocations, "vulkan: an indirect dispatch inside a pipeline statistics query - \
                                             its compute invocations are not counted");
        } else {
            let n = groups.iter().map(|g| *g as u64).product::<u64>()
                * p.info.local_size.iter().map(|l| *l as u64).product::<u64>();
            b.emit(&report::host_add_u64(at, n));
        }
    }
    if b.trace.is_some() {
        let storage = storage_written(b, true);
        let grid = if indirect.is_some() { alloc::string::String::from("indirect") }
                   else { alloc::format!("{}x{}x{}", groups[0], groups[1], groups[2]) };
        let dump = if p.dump == u32::MAX { alloc::string::String::from("-") } else { alloc::format!("{}", p.dump) };
        let mut line = alloc::format!("dispatch p{dump} {grid}");
        for &img in &storage {
            line.push_str(&alloc::format!(" storage I{}", unsafe { (*img).id }));
            b.note_image(img, true);
        }
        b.note(|| line);
    }
    let pools = Some((dev.tic.mem.1, POOL_ENTRIES - 1, dev.tsc.mem.1, SAMPLER_ENTRIES - 1));
    b.emit(&nvpush::gpfifo::compute::launch(dev.compute, qmd_at.1, pools));
    b.dispatched = true;
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdDispatch(cb: vk::CommandBuffer, x: u32, y: u32, z: u32) {
    let _profiled = Profiled::new(cb, crate::profile::What::Dispatch);
    if let Some(b) = unsafe { buffer(cb) } {
        record_dispatch(b, [x, y, z], None);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdDispatchIndirect(cb: vk::CommandBuffer, buf: vk::Buffer, offset: u64) {
    let _profiled = Profiled::new(cb, crate::profile::What::Dispatch);
    let (Some(b), Some(buf)) = (unsafe { buffer(cb) }, unsafe { object::<_, Buffer>(buf) }) else { return };
    if buf.gpu != 0 {
        record_dispatch(b, [1, 1, 1], Some(buf.gpu + offset));
    }
}

/// With a base: the ids start at the base, which this driver's
/// compiled shaders cannot add yet - a base of zero only.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdDispatchBase(
    cb: vk::CommandBuffer, bx: u32, by: u32, bz: u32, x: u32, y: u32, z: u32,
) {
    let _profiled = Profiled::new(cb, crate::profile::What::Dispatch);
    if [bx, by, bz] != [0, 0, 0] {
        log!("vulkan: a dispatch with a base workgroup ({bx}, {by}, {bz}) - not done; dropped");
        return;
    }
    if let Some(b) = unsafe { buffer(cb) } {
        record_dispatch(b, [x, y, z], None);
    }
}

// ---- transfers ---------------------------------------------------------------

/// One rectangle by the copy engine, and the queue held until it is
/// done: the word at `COPY_AT` zeroed by the channel itself, released
/// as one by the copy engine when its last line has landed, and waited
/// for before anything after it - the same order the desktop puts its
/// copies before its draws. Zeroing first makes it right however many
/// times a recorded buffer is submitted.
#[allow(clippy::too_many_arguments)]
fn copy(b: &mut CommandBuffer, src: u64, src_pitch: u32, dst: u64, dst_pitch: u32,
        line_bytes: u32, lines: u32) {
    let dev = unsafe { &*b.device };
    let word = dev.scratch.1 + COPY_AT;
    let mut w = Vec::with_capacity(32);
    w.extend_from_slice(&nvpush::gpfifo::release(word, 0));
    w.extend_from_slice(&nvpush::gpfifo::ce_copy_rect(
        dev.ce, src, src_pitch, dst, dst_pitch, line_bytes, lines, word, 1));
    w.extend_from_slice(&nvpush::gpfifo::acquire(word, 1));
    b.emit(&w);
}

/// The same for a rectangle either side of which may be block-linear.
fn copy_sides(b: &mut CommandBuffer, src: Side, dst: Side, line_bytes: u32, lines: u32) {
    let dev = unsafe { &*b.device };
    let word = dev.scratch.1 + COPY_AT;
    let mut w = Vec::with_capacity(48);
    w.extend_from_slice(&nvpush::gpfifo::release(word, 0));
    w.extend_from_slice(&zdepth::ce_copy(dev.ce, src, dst, line_bytes, lines, word, 1));
    w.extend_from_slice(&nvpush::gpfifo::acquire(word, 1));
    b.emit(&w);
}

/// Where element (x, y) of level `level`, layer `layer` (or slice `z`
/// of a 3D level) starts, as one side of a copy: a linear image's byte,
/// or the block-linear level's base, its tiling and extent in elements,
/// and the element - the copy engine's SET_*_BLOCK_SIZE, WIDTH, HEIGHT,
/// DEPTH, LAYER and ORIGIN, as NVK's nouveau_copy_rect fills them: a 2D
/// level's layer is its address, a 3D level's slice is its LAYER.
pub(crate) fn image_side(image: &Image, level: u32, layer: u32, x: u32, y: u32, z: u32) -> Side {
    let l = &image.layout;
    let el = l.el.bytes;
    if l.linear {
        return Side::Pitch { va: image.gpu + y as u64 * image.pitch() as u64 + (x * el) as u64,
                             pitch: image.pitch() };
    }
    let surface = zdepth::BlockLinear::of_level(l, level);
    let (_, h, d) = l.level_extent_el(level);
    let base = image.gpu + l.level[level as usize].offset;
    if l.dim == Dim::Three {
        Side::Block { va: base, layout: surface, height: h, depth: d, x_bytes: x * el, y, z }
    } else {
        Side::Block { va: base + layer as u64 * l.array_stride, layout: surface, height: h, depth: 1,
                      x_bytes: x * el, y, z: 0 }
    }
}

/// The bytes an element of `aspect` of an image takes in a buffer, when
/// a copy of it is a plain copy of the image's elements: colour (a
/// compressed format's blocks), any aspect of a depth format with one,
/// and the depth of D24S8 read out - whose buffer texel is the image's
/// four bytes, the stencil byte above the depth being undefined there.
/// Written in, that byte would land on the stencil, so D24S8's depth
/// copied into the image, the stencil of a depth-stencil format, and the
/// depth of D32S8 (four of its eight bytes) all need the copy engine's
/// component remapping (NVK's nvk_remap_insert_aspect), which is not
/// done yet.
fn buffer_texel(image: &Image, aspect: vk::ImageAspectFlags, to_image: bool) -> Option<u32> {
    match image.info.zeta {
        Some(z) if aspect.contains(vk::ImageAspectFlags::STENCIL) || (z.stencil && (z.texel == 8 || to_image)) => {
            once(Once::DepthCopy, "vulkan: a copy of one aspect of a depth-stencil image (a stencil, \
                                   D32S8's depth, or D24S8's depth into the image) - not done yet, nothing \
                                   is copied");
            None
        }
        _ => Some(image.layout.el.bytes),
    }
}

/// Rows of 128 KiB, as NVK cuts them, then what is left.
const ROW: u64 = 128 * 1024;

fn copy_bytes(b: &mut CommandBuffer, from: u64, to: u64, size: u64) {
    b.note(|| alloc::string::String::from("buffer copy"));
    let (rows, rest) = (size / ROW, size % ROW);
    if rows > 0 {
        copy(b, from, ROW as u32, to, ROW as u32, ROW as u32, rows as u32);
    }
    if rest > 0 {
        let done = rows * ROW;
        copy(b, from + done, rest as u32, to + done, rest as u32, rest as u32, 1);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdCopyBuffer(
    cb: vk::CommandBuffer, src: vk::Buffer, dst: vk::Buffer, count: u32, regions: *const vk::BufferCopy,
) {
    let _profiled = Profiled::new(cb, crate::profile::What::Copy);
    let Some(b) = (unsafe { buffer(cb) }) else { return };
    let (Some(s), Some(d)) = (unsafe { object::<_, Buffer>(src) }, unsafe { object::<_, Buffer>(dst) }) else {
        return;
    };
    let (s, d) = (s.gpu, d.gpu);
    for r in unsafe { slice(regions, count) } {
        copy_bytes(b, s + r.src_offset, d + r.dst_offset, r.size);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdCopyBuffer2(cb: vk::CommandBuffer, info: *const vk::CopyBufferInfo2<'_>) {
    let _profiled = Profiled::new(cb, crate::profile::What::Copy);
    let Some(b) = (unsafe { buffer(cb) }) else { return };
    let i = unsafe { &*info };
    let (Some(s), Some(d)) = (unsafe { object::<_, Buffer>(i.src_buffer) },
                              unsafe { object::<_, Buffer>(i.dst_buffer) }) else { return };
    let (s, d) = (s.gpu, d.gpu);
    for r in unsafe { slice(i.p_regions, i.region_count) } {
        copy_bytes(b, s + r.src_offset, d + r.dst_offset, r.size);
    }
}

/// Words from the command itself into a buffer: written by the 3D
/// engine in stream order (NVK's way for vkCmdUpdateBuffer), so what
/// follows sees them once a barrier has dropped the caches.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdUpdateBuffer(
    cb: vk::CommandBuffer, dst: vk::Buffer, offset: u64, size: u64, data: *const c_void,
) {
    let _profiled = Profiled::new(cb, crate::profile::What::Copy);
    let Some(b) = (unsafe { buffer(cb) }) else { return };
    let Some(buf) = (unsafe { object::<_, Buffer>(dst) }) else { return };
    let words = unsafe { core::slice::from_raw_parts(data as *const u32, size as usize / 4) };
    b.note(|| alloc::string::String::from("buffer update"));
    let gr = unsafe { (*b.device).gr };
    if b.shadowed() {
        b.recorder().inline_write(gr, buf.gpu + offset, words);
        b.mark();
    } else {
        b.emit(&nvpush::gpfifo::gr_inline_write(gr, buf.gpu + offset, words));
    }
}

/// Fill: the copy engine writing its remap constant, a 128 KiB row at a
/// time, held like a copy.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdFillBuffer(
    cb: vk::CommandBuffer, dst: vk::Buffer, offset: u64, size: u64, data: u32,
) {
    let _profiled = Profiled::new(cb, crate::profile::What::Copy);
    let Some(b) = (unsafe { buffer(cb) }) else { return };
    let Some(buf) = (unsafe { object::<_, Buffer>(dst) }) else { return };
    let size = if size == vk::WHOLE_SIZE { buf.size.saturating_sub(offset) & !3 } else { size };
    b.note(|| alloc::string::String::from("buffer fill"));
    fill_words(b, buf.gpu + offset, size, data);
}

fn region1(r: &vk::BufferImageCopy2<'_>) -> vk::BufferImageCopy {
    vk::BufferImageCopy {
        buffer_offset: r.buffer_offset, buffer_row_length: r.buffer_row_length,
        buffer_image_height: r.buffer_image_height, image_subresource: r.image_subresource,
        image_offset: r.image_offset, image_extent: r.image_extent,
    }
}

/// One buffer region to or from an image: its level, and each of its
/// layers - or each slice of a 3D level - as a rectangle of elements.
/// The buffer's rows and images are its row length and image height in
/// texels (zero: the extent's), in elements for a compressed format, as
/// Vulkan's buffer addressing defines them. An image of four samples has
/// no such copy (Vulkan requires one sample of both commands): said, and
/// nothing copied.
fn buffer_image(b: &mut CommandBuffer, buf: &Buffer, image: &Image, r: &vk::BufferImageCopy, to_image: bool) {
    if image.samples() != 1 {
        once(Once::MultisampleCopy, "vulkan: a copy between a buffer and an image of four samples - Vulkan has \
                                     none (the image must have one sample); nothing is copied");
        return;
    }
    let sub = &r.image_subresource;
    let Some(el) = buffer_texel(image, sub.aspect_mask, to_image) else { return };
    let l = &image.layout;
    if sub.mip_level >= l.levels {
        return;
    }
    let (bw, bh) = (l.el.block_w, l.el.block_h);
    let (x, y, z) = (r.image_offset.x.max(0) as u32 / bw, r.image_offset.y.max(0) as u32 / bh,
                     r.image_offset.z.max(0) as u32);
    let (w, h, d) = (r.image_extent.width.div_ceil(bw), r.image_extent.height.div_ceil(bh),
                     r.image_extent.depth.max(1));
    let row_texels = if r.buffer_row_length == 0 { r.image_extent.width } else { r.buffer_row_length };
    let image_rows = if r.buffer_image_height == 0 { r.image_extent.height } else { r.buffer_image_height };
    let row_pitch = row_texels.div_ceil(bw) * el;
    let slice_pitch = image_rows.div_ceil(bh) as u64 * row_pitch as u64;
    let layers = if sub.layer_count == vk::REMAINING_ARRAY_LAYERS { l.layers - sub.base_array_layer }
                 else { sub.layer_count };
    let three = l.dim == Dim::Three;
    let count = if three { d } else { layers };
    if w == 0 || h == 0 {
        return;
    }
    if b.trace.is_some() {
        let side = alloc::format!("{} at ({},{},{}) {}x{}x{}", crate::capture::subresource(image, image.format,
                                  sub.mip_level, sub.base_array_layer, layers), r.image_offset.x, r.image_offset.y,
                                  r.image_offset.z, r.image_extent.width, r.image_extent.height, r.image_extent.depth);
        let at = buf.gpu + r.buffer_offset;
        b.note(|| if to_image { alloc::format!("upload buffer {at:#x} -> {side}") }
                  else { alloc::format!("download {side} -> buffer {at:#x}") });
        b.note_image(image, to_image);
    }
    // Whatever the 3D engine drew into the image lands first: the copy
    // engine does not wait for it by itself.
    wait_for_idle(b);
    for k in 0..count {
        let at = Side::Pitch { va: buf.gpu + r.buffer_offset + k as u64 * slice_pitch, pitch: row_pitch };
        let side = if three { image_side(image, sub.mip_level, 0, x, y, z + k) }
                   else { image_side(image, sub.mip_level, sub.base_array_layer + k, x, y, 0) };
        if to_image {
            copy_sides(b, at, side, w * el, h);
        } else {
            copy_sides(b, side, at, w * el, h);
        }
    }
}

fn buffer_to_image(b: &mut CommandBuffer, src: vk::Buffer, dst: vk::Image, regions: &[vk::BufferImageCopy]) {
    let (Some(buf), Some(image)) = (unsafe { object::<_, Buffer>(src) }, unsafe { object::<_, Image>(dst) }) else {
        return;
    };
    for r in regions {
        buffer_image(b, buf, image, r, true);
    }
}

fn image_to_buffer(b: &mut CommandBuffer, src: vk::Image, dst: vk::Buffer, regions: &[vk::BufferImageCopy]) {
    let (Some(image), Some(buf)) = (unsafe { object::<_, Image>(src) }, unsafe { object::<_, Buffer>(dst) }) else {
        return;
    };
    for r in regions {
        buffer_image(b, buf, image, r, false);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdCopyBufferToImage(
    cb: vk::CommandBuffer, src: vk::Buffer, dst: vk::Image, _layout: vk::ImageLayout,
    count: u32, regions: *const vk::BufferImageCopy,
) {
    let _profiled = Profiled::new(cb, crate::profile::What::Copy);
    if let Some(b) = unsafe { buffer(cb) } {
        buffer_to_image(b, src, dst, unsafe { slice(regions, count) });
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdCopyBufferToImage2(
    cb: vk::CommandBuffer, info: *const vk::CopyBufferToImageInfo2<'_>,
) {
    let _profiled = Profiled::new(cb, crate::profile::What::Copy);
    let Some(b) = (unsafe { buffer(cb) }) else { return };
    let i = unsafe { &*info };
    let regions: Vec<vk::BufferImageCopy> =
        unsafe { slice(i.p_regions, i.region_count) }.iter().map(region1).collect();
    buffer_to_image(b, i.src_buffer, i.dst_image, &regions);
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdCopyImageToBuffer(
    cb: vk::CommandBuffer, src: vk::Image, _layout: vk::ImageLayout, dst: vk::Buffer,
    count: u32, regions: *const vk::BufferImageCopy,
) {
    let _profiled = Profiled::new(cb, crate::profile::What::Copy);
    if let Some(b) = unsafe { buffer(cb) } {
        image_to_buffer(b, src, dst, unsafe { slice(regions, count) });
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdCopyImageToBuffer2(
    cb: vk::CommandBuffer, info: *const vk::CopyImageToBufferInfo2<'_>,
) {
    let _profiled = Profiled::new(cb, crate::profile::What::Copy);
    let Some(b) = (unsafe { buffer(cb) }) else { return };
    let i = unsafe { &*info };
    let regions: Vec<vk::BufferImageCopy> =
        unsafe { slice(i.p_regions, i.region_count) }.iter().map(region1).collect();
    image_to_buffer(b, i.src_image, i.dst_buffer, &regions);
}

/// Image to image: each layer (or slice) of a region as a rectangle of
/// elements, between images whose elements are the same size - which
/// includes a compressed image and an uncompressed one whose texel is
/// its block, the extent counted in the source's texels (Vulkan's
/// size-compatible copies).
///
/// Between two images of four samples the rectangle is of samples: each
/// pixel is two elements across and two down, so the offsets and the
/// extent double (NVK copies a multisampled image the same way -
/// nvk_cmd_copy.c takes every offset and extent through nil's
/// px_to_el with the sample layout; nil's `msaa_as_samples` is that
/// image). Both have the same count, as Vulkan requires; a copy between
/// counts is said and not done.
fn copy_image(b: &mut CommandBuffer, src: &Image, dst: &Image, r: &vk::ImageCopy, what: &str) {
    let el = src.layout.el.bytes;
    if el != dst.layout.el.bytes {
        log!("vulkan: an image copy between element sizes {el} and {}", dst.layout.el.bytes);
        return;
    }
    if src.samples() != dst.samples() {
        log!("vulkan: an image copy from {} samples to {} - a copy is between images of one count; nothing is \
              copied", src.samples(), dst.samples());
        return;
    }
    // Samples a pixel across and down: one, or two for four samples.
    let (px, py) = src.layout.px_sa();
    let (s, d) = (&r.src_subresource, &r.dst_subresource);
    if s.mip_level >= src.layout.levels || d.mip_level >= dst.layout.levels {
        return;
    }
    // One aspect of a depth-stencil image is part of each element: a
    // plain copy would carry the other aspect with it.
    let both = vk::ImageAspectFlags::DEPTH | vk::ImageAspectFlags::STENCIL;
    if src.info.zeta.is_some_and(|z| z.stencil) && !s.aspect_mask.contains(both)
        || dst.info.zeta.is_some_and(|z| z.stencil) && !d.aspect_mask.contains(both)
    {
        once(Once::DepthCopy, "vulkan: a copy of one aspect of a depth-stencil image (a stencil, \
                               D32S8's depth, or D24S8's depth into the image) - not done yet, nothing \
                               is copied");
        return;
    }
    let (sbw, sbh) = (src.layout.el.block_w, src.layout.el.block_h);
    let (dbw, dbh) = (dst.layout.el.block_w, dst.layout.el.block_h);
    let w = (r.extent.width * px).div_ceil(sbw);
    let h = (r.extent.height * py).div_ceil(sbh);
    let (s3, d3) = (src.layout.dim == Dim::Three, dst.layout.dim == Dim::Three);
    let layers = if s.layer_count == vk::REMAINING_ARRAY_LAYERS { src.layout.layers - s.base_array_layer }
                 else { s.layer_count };
    // A 3D side counts slices; the other side's layers match them.
    let count = if s3 || d3 { r.extent.depth.max(1).max(if s3 && d3 { 1 } else { layers }) } else { layers };
    let (sx, sy) = (r.src_offset.x.max(0) as u32 * px / sbw, r.src_offset.y.max(0) as u32 * py / sbh);
    let (dx, dy) = (r.dst_offset.x.max(0) as u32 * px / dbw, r.dst_offset.y.max(0) as u32 * py / dbh);
    let (sz, dz) = (r.src_offset.z.max(0) as u32, r.dst_offset.z.max(0) as u32);
    if w == 0 || h == 0 {
        return;
    }
    if b.trace.is_some() {
        use crate::capture::subresource;
        b.note(|| alloc::format!("{what} {} at ({},{},{}) -> {} at ({},{},{}) {}x{}x{}",
                                 subresource(src, src.format, s.mip_level, s.base_array_layer, layers),
                                 r.src_offset.x, r.src_offset.y, r.src_offset.z,
                                 subresource(dst, dst.format, d.mip_level, d.base_array_layer, layers),
                                 r.dst_offset.x, r.dst_offset.y, r.dst_offset.z,
                                 r.extent.width, r.extent.height, r.extent.depth));
        b.note_image(src, false);
        b.note_image(dst, true);
    }
    wait_for_idle(b);
    for k in 0..count {
        let from = if s3 { image_side(src, s.mip_level, 0, sx, sy, sz + k) }
                   else { image_side(src, s.mip_level, s.base_array_layer + k, sx, sy, 0) };
        let to = if d3 { image_side(dst, d.mip_level, 0, dx, dy, dz + k) }
                 else { image_side(dst, d.mip_level, d.base_array_layer + k, dx, dy, 0) };
        copy_sides(b, from, to, w * el, h);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdCopyImage(
    cb: vk::CommandBuffer, src: vk::Image, _sl: vk::ImageLayout, dst: vk::Image, _dl: vk::ImageLayout,
    count: u32, regions: *const vk::ImageCopy,
) {
    let _profiled = Profiled::new(cb, crate::profile::What::Copy);
    let Some(b) = (unsafe { buffer(cb) }) else { return };
    let (Some(src), Some(dst)) = (unsafe { object::<_, Image>(src) }, unsafe { object::<_, Image>(dst) }) else {
        return;
    };
    for r in unsafe { slice(regions, count) } {
        copy_image(b, src, dst, r, "copy");
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdCopyImage2(cb: vk::CommandBuffer, info: *const vk::CopyImageInfo2<'_>) {
    let _profiled = Profiled::new(cb, crate::profile::What::Copy);
    let Some(b) = (unsafe { buffer(cb) }) else { return };
    let i = unsafe { &*info };
    let (Some(src), Some(dst)) = (unsafe { object::<_, Image>(i.src_image) },
                                  unsafe { object::<_, Image>(i.dst_image) }) else { return };
    for r in unsafe { slice(i.p_regions, i.region_count) } {
        let r1 = vk::ImageCopy {
            src_subresource: r.src_subresource, src_offset: r.src_offset,
            dst_subresource: r.dst_subresource, dst_offset: r.dst_offset, extent: r.extent,
        };
        copy_image(b, src, dst, &r1, "copy");
    }
}

// ---- barriers ----------------------------------------------------------------

/// A dependency's masks, summed over its barriers: stages before and
/// after, accesses before and after.
#[derive(Clone, Copy, Default)]
struct Dependency {
    src: vk::PipelineStageFlags2,
    dst: vk::PipelineStageFlags2,
    src_access: vk::AccessFlags2,
    dst_access: vk::AccessFlags2,
}

impl Dependency {
    /// Everything before, everything after, every access: the widest
    /// barrier - for a wait on events, whose masks are not summed here.
    const EVERYTHING: Dependency = Dependency {
        src: vk::PipelineStageFlags2::ALL_COMMANDS,
        dst: vk::PipelineStageFlags2::ALL_COMMANDS,
        src_access: vk::AccessFlags2::MEMORY_WRITE,
        dst_access: vk::AccessFlags2::MEMORY_READ,
    };

    /// Synchronization 2's: every barrier's own masks.
    fn of(dep: &vk::DependencyInfo<'_>) -> Dependency {
        let mut d = Dependency::default();
        for m in unsafe { slice(dep.p_memory_barriers, dep.memory_barrier_count) } {
            d.add(m.src_stage_mask, m.dst_stage_mask, m.src_access_mask, m.dst_access_mask);
        }
        for m in unsafe { slice(dep.p_buffer_memory_barriers, dep.buffer_memory_barrier_count) } {
            d.add(m.src_stage_mask, m.dst_stage_mask, m.src_access_mask, m.dst_access_mask);
        }
        for m in unsafe { slice(dep.p_image_memory_barriers, dep.image_memory_barrier_count) } {
            d.add(m.src_stage_mask, m.dst_stage_mask, m.src_access_mask, m.dst_access_mask);
        }
        d
    }

    fn add(&mut self, src: vk::PipelineStageFlags2, dst: vk::PipelineStageFlags2, sa: vk::AccessFlags2,
           da: vk::AccessFlags2) {
        self.src |= src;
        self.dst |= dst;
        self.src_access |= sa;
        self.dst_access |= da;
    }

    /// What the engines must do for it: whether the compute engine waits
    /// for its grids (and flushes what they stored), and the 3D engine's
    /// part (`draw::Barrier`).
    ///
    /// Every barrier used to do all of it - both engines waited, the 3D
    /// engine's shader stores flushed, its texels, constants and code
    /// dropped - 163 times in a frame of HDRP's, a sixth of the card's
    /// time in the profile (2026-12-27). Now: compute waits only after a
    /// dispatch and when compute is among the stages before; the 3D
    /// engine waits only when its work (a draw, a clear) is among them,
    /// flushing shader stores only when a graphics shader may have
    /// written; texels and constants are dropped only when something
    /// was written and a graphics stage reads after - a grid drops every
    /// cache it reads as it starts (its QMD's invalidate bits), so a
    /// dependency into compute needs none of that.
    fn needs(&self, dispatched: bool) -> (bool, draw::Barrier) {
        use vk::AccessFlags2 as A;
        use vk::PipelineStageFlags2 as S;
        let graphics = S::ALL_GRAPHICS | S::DRAW_INDIRECT | S::VERTEX_INPUT | S::VERTEX_SHADER
            | S::TESSELLATION_CONTROL_SHADER | S::TESSELLATION_EVALUATION_SHADER | S::GEOMETRY_SHADER
            | S::FRAGMENT_SHADER | S::EARLY_FRAGMENT_TESTS | S::LATE_FRAGMENT_TESTS
            | S::COLOR_ATTACHMENT_OUTPUT | S::INDEX_INPUT | S::VERTEX_ATTRIBUTE_INPUT
            | S::PRE_RASTERIZATION_SHADERS | S::TRANSFORM_FEEDBACK_EXT | S::CONDITIONAL_RENDERING_EXT;
        let transfer = S::ALL_TRANSFER | S::COPY | S::BLIT | S::RESOLVE | S::CLEAR;
        let src_all = self.src.intersects(S::ALL_COMMANDS | S::BOTTOM_OF_PIPE);
        let dst_gr = self.dst.intersects(S::ALL_COMMANDS | graphics | transfer);
        let src_compute = src_all || self.src.intersects(S::COMPUTE_SHADER);
        let src_gr = src_all || self.src.intersects(graphics | transfer);
        let writes = self.src_access.intersects(A::SHADER_WRITE | A::SHADER_STORAGE_WRITE | A::COLOR_ATTACHMENT_WRITE
            | A::DEPTH_STENCIL_ATTACHMENT_WRITE | A::TRANSFER_WRITE | A::MEMORY_WRITE
            | A::TRANSFORM_FEEDBACK_WRITE_EXT | A::TRANSFORM_FEEDBACK_COUNTER_WRITE_EXT);
        let shader_writes = self.src_access.intersects(A::SHADER_WRITE | A::SHADER_STORAGE_WRITE | A::MEMORY_WRITE)
            && (src_all || self.src.intersects(graphics));
        let texel_reads = self.dst_access.intersects(A::SHADER_READ | A::SHADER_SAMPLED_READ | A::SHADER_STORAGE_READ
            | A::INPUT_ATTACHMENT_READ | A::MEMORY_READ | A::VERTEX_ATTRIBUTE_READ | A::INDEX_READ
            | A::INDIRECT_COMMAND_READ | A::UNIFORM_READ);
        let constant_reads = self.dst_access.intersects(A::UNIFORM_READ | A::SHADER_READ | A::MEMORY_READ);
        (dispatched && src_compute, draw::Barrier {
            wait: src_gr,
            flush_data: shader_writes,
            texels: writes && dst_gr && texel_reads,
            constants: writes && dst_gr && constant_reads,
        })
    }
}

/// The queue runs in order, and every copy is waited for where it was
/// recorded; what a barrier adds, as its masks ask (`Dependency::needs`):
/// the grids before it finished and their stores flushed, the 3D engine
/// idle with its shader stores flushed, and its cached texels and
/// constants dropped, so what reads after reads what was written.
fn barrier(cb: vk::CommandBuffer, dep: Dependency) {
    let Some(b) = (unsafe { buffer(cb) }) else { return };
    let (gr, compute) = unsafe { ((*b.device).gr, (*b.device).compute) };
    let (grids, three_d) = dep.needs(b.dispatched);
    b.note(|| alloc::format!("barrier: grids {grids}, 3D {three_d:?}"));
    if grids {
        b.emit(&nvpush::gpfifo::compute::barrier(compute));
    }
    if three_d == draw::Barrier::default() {
        return;
    }
    if b.shadowed() {
        b.recorder().barrier_as(gr, three_d);
        b.mark();
    } else {
        b.emit(&draw::barrier_words(gr, three_d));
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdPipelineBarrier(
    cb: vk::CommandBuffer, _src: vk::PipelineStageFlags, _dst: vk::PipelineStageFlags,
    _dep: vk::DependencyFlags, m: u32, mb: *const vk::MemoryBarrier<'_>,
    b: u32, bb: *const vk::BufferMemoryBarrier<'_>, i: u32, ib: *const vk::ImageMemoryBarrier<'_>,
) {
    let _profiled = Profiled::new(cb, crate::profile::What::Barrier);
    // The original's stages are one pair for every barrier in it; its
    // flags are the same bits as Synchronization 2's.
    let (src, dst) = (vk::PipelineStageFlags2::from_raw(_src.as_raw() as u64),
                      vk::PipelineStageFlags2::from_raw(_dst.as_raw() as u64));
    let mut d = Dependency { src, dst, ..Default::default() };
    let access = |a: vk::AccessFlags| vk::AccessFlags2::from_raw(a.as_raw() as u64);
    for x in unsafe { slice(mb, m) } {
        d.add(src, dst, access(x.src_access_mask), access(x.dst_access_mask));
    }
    for x in unsafe { slice(bb, b) } {
        d.add(src, dst, access(x.src_access_mask), access(x.dst_access_mask));
    }
    for x in unsafe { slice(ib, i) } {
        d.add(src, dst, access(x.src_access_mask), access(x.dst_access_mask));
    }
    barrier(cb, d);
}

/// Synchronization 2's barrier: the same. Layout transitions change
/// nothing - every image is memory in one layout, pitch-linear or
/// block-linear, and never compressed by the hardware.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdPipelineBarrier2(cb: vk::CommandBuffer, info: *const vk::DependencyInfo<'_>) {
    let _profiled = Profiled::new(cb, crate::profile::What::Barrier);
    let Some(info) = (unsafe { info.as_ref() }) else { return };
    barrier(cb, Dependency::of(info));
}

// ---- events --------------------------------------------------------------------

/// The pipeline location a release for `stages` waits for (`plan`).
fn location(stages: vk::PipelineStageFlags2) -> u32 {
    crate::plan::location(stages)
}

/// Whether grids this command buffer launched must be done before a
/// release for `stages`: copies need nothing - every copy here is waited
/// for where it is recorded.
fn compute_first(b: &CommandBuffer, stages: vk::PipelineStageFlags2) -> bool {
    b.dispatched && crate::plan::compute_first(stages)
}

/// The frame profile's mark: a timestamp once the work before it is
/// done - the grids too, when this command buffer has dispatched.
fn profile_mark(b: &mut CommandBuffer, what: crate::profile::What, x: u32, y: u32, z: u32) {
    let Some(va) = crate::profile::slot(what, x, y, z) else { return };
    let dev = unsafe { &*b.device };
    if b.dispatched {
        b.emit(&nvpush::gpfifo::compute::barrier(dev.compute));
    }
    gr_words(b, &report::timestamp(dev.gr, va, crate::plan::at::ALL));
}

/// Where a dispatch's buffers are, for the profile: its constant buffers
/// in system memory and in VRAM, then the buffer addresses its sets name
/// (each 16-byte descriptor whose first eight bytes fall in the program's
/// system memory window or its VRAM window), a byte each.
fn placement(sets: &[(u64, u32)], buffers: &[(u64, u32)]) -> u32 {
    const SYSTEM: core::ops::Range<u64> = 0x10_0000_0000..0x14_0000_0000;
    const VRAM: core::ops::Range<u64> = 0x18_0000_0000..0x20_0000_0000;
    let mut n = [0u32; 4];
    for &(va, _) in buffers {
        if SYSTEM.contains(&va) { n[0] += 1 } else if VRAM.contains(&va) { n[1] += 1 }
    }
    for &(va, bytes) in sets {
        let Some(words) = (va != 0).then(|| crate::device::card_words(va, (bytes.min(4096) / 4) as usize)).flatten()
        else { continue };
        for e in words.chunks_exact(4) {
            let q = e[0] as u64 | (e[1] as u64) << 32;
            if SYSTEM.contains(&q) { n[2] += 1 } else if VRAM.contains(&q) { n[3] += 1 }
        }
    }
    n[0].min(255) | n[1].min(255) << 8 | n[2].min(255) << 16 | n[3].min(255) << 24
}

/// A command's profile mark, made when the command's entry point
/// returns (whichever way it returns): held first, dropped last.
struct Profiled {
    cb: vk::CommandBuffer,
    what: crate::profile::What,
}

impl Profiled {
    fn new(cb: vk::CommandBuffer, what: crate::profile::What) -> Profiled {
        Profiled { cb, what }
    }
}

impl Drop for Profiled {
    fn drop(&mut self) {
        use crate::profile::What;
        if matches!(self.what, What::Draw | What::Dispatch) {
            crate::profile::counted();
        }
        let Some(b) = (unsafe { buffer(self.cb) }) else { return };
        if !b.profile {
            return;
        }
        let (x, y, z) = match self.what {
            What::Draw => match unsafe { b.pipeline.as_ref() } {
                Some(p) => (p.dumps[0], p.dumps[2], 0),
                None => (u32::MAX, u32::MAX, 0),
            },
            What::Dispatch => match unsafe { b.compute.pipeline.as_ref() } {
                Some(p) => (p.dump, placement(&b.compute.sets, &b.compute.buffers), b.grid),
                None => (u32::MAX, 0, b.grid),
            },
            _ => (0, 0, 0),
        };
        profile_mark(b, self.what, x, y, z);
    }
}

/// Words for subchannel 0 that the shadow does not track (reports,
/// counters), through it when it is in use.
fn gr_words(b: &mut CommandBuffer, words: &[u32]) {
    if b.shadowed() {
        b.recorder().raw(words);
        b.mark();
    } else {
        b.emit(words);
    }
}

/// An event set or reset by the card: once the work before it has got
/// past the stages named, `value` is released at the event's word by
/// the 3D engine - after the grids before it are done too, when compute
/// is among the stages - with the shader stores flushed first when the
/// barriers say what was written is to be seen (`flush`), as NVK's
/// vkCmdSetEvent2 does with nvk_cmd_flush_wait_dep.
fn event_release(b: &mut CommandBuffer, e: vk::Event, value: u32, stages: vk::PipelineStageFlags2, flush: bool) {
    let Some(event) = (unsafe { object::<_, Event>(e) }) else { return };
    let dev = unsafe { &*b.device };
    if compute_first(b, stages) {
        b.emit(&nvpush::gpfifo::compute::barrier(dev.compute));
    }
    if flush {
        use nvpush::gpfifo::{header, GR_SUBCHANNEL, SET_OBJECT};
        gr_words(b, &[header(SET_OBJECT, 1, GR_SUBCHANNEL), dev.gr,
                      header(draw::INVALIDATE_SHADER_CACHES, 1, GR_SUBCHANNEL), draw::FLUSH_SHADER_DATA]);
    }
    gr_words(b, &report::release_at(dev.gr, event.gpu, value, location(stages)));
}

/// Whether an access mask names writes the SMs may hold: NVK flushes
/// shader data for storage and transfer writes (nvk_barrier_flushes_waits).
fn writes_to_flush(access: vk::AccessFlags2) -> bool {
    use vk::AccessFlags2 as A;
    access.intersects(A::SHADER_WRITE | A::SHADER_STORAGE_WRITE | A::MEMORY_WRITE | A::TRANSFER_WRITE)
}

/// Every source stage and whether any source access needs a flush, over
/// a dependency's barriers.
fn sources(dep: &vk::DependencyInfo<'_>) -> (vk::PipelineStageFlags2, bool) {
    let mut stages = vk::PipelineStageFlags2::empty();
    let mut flush = false;
    for m in unsafe { slice(dep.p_memory_barriers, dep.memory_barrier_count) } {
        stages |= m.src_stage_mask;
        flush |= writes_to_flush(m.src_access_mask);
    }
    for m in unsafe { slice(dep.p_buffer_memory_barriers, dep.buffer_memory_barrier_count) } {
        stages |= m.src_stage_mask;
        flush |= writes_to_flush(m.src_access_mask);
    }
    for m in unsafe { slice(dep.p_image_memory_barriers, dep.image_memory_barrier_count) } {
        stages |= m.src_stage_mask;
        flush |= writes_to_flush(m.src_access_mask);
    }
    (stages, flush)
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdSetEvent(cb: vk::CommandBuffer, e: vk::Event, stages: vk::PipelineStageFlags) {
    if let Some(b) = unsafe { buffer(cb) } {
        event_release(b, e, EVENT_SET, vk::PipelineStageFlags2::from_raw(stages.as_raw() as u64), false);
    }
}

/// Synchronization 2's set - DXVK's, for Direct3D's EVENT query: a
/// memory barrier from ALL_COMMANDS with no access, so the release waits
/// for everything and flushes nothing.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdSetEvent2(cb: vk::CommandBuffer, e: vk::Event, dep: *const vk::DependencyInfo<'_>) {
    let (Some(b), Some(dep)) = (unsafe { buffer(cb) }, unsafe { dep.as_ref() }) else { return };
    let (stages, flush) = sources(dep);
    event_release(b, e, EVENT_SET, stages, flush);
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdResetEvent(cb: vk::CommandBuffer, e: vk::Event, stages: vk::PipelineStageFlags) {
    if let Some(b) = unsafe { buffer(cb) } {
        event_release(b, e, EVENT_RESET, vk::PipelineStageFlags2::from_raw(stages.as_raw() as u64), false);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdResetEvent2(cb: vk::CommandBuffer, e: vk::Event, stages: vk::PipelineStageFlags2) {
    if let Some(b) = unsafe { buffer(cb) } {
        event_release(b, e, EVENT_RESET, stages, false);
    }
}

/// A wait on the card: for each event, the channel's method processor
/// stops at a semaphore acquire until the event's word holds SET -
/// nothing after it is sent to any engine before then, whoever sets it,
/// the card or the host - and the channel may be switched out while it
/// waits. Then the barrier every vkCmdPipelineBarrier is here (`barrier`:
/// the grids and the 3D engine's stores flushed, every cache dropped),
/// which is stronger than any destination scope a wait can name.
fn wait_events(b: &mut CommandBuffer, events: &[vk::Event]) {
    for e in events {
        if let Some(event) = unsafe { object::<_, Event>(*e) } {
            b.emit(&nvpush::gpfifo::acquire_switch(event.gpu, EVENT_SET));
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdWaitEvents(
    cb: vk::CommandBuffer, count: u32, events: *const vk::Event, _src: vk::PipelineStageFlags,
    _dst: vk::PipelineStageFlags, _m: u32, _mb: *const vk::MemoryBarrier<'_>, _b: u32,
    _bb: *const vk::BufferMemoryBarrier<'_>, _i: u32, _ib: *const vk::ImageMemoryBarrier<'_>,
) {
    if let Some(b) = unsafe { buffer(cb) } {
        wait_events(b, unsafe { slice(events, count) });
    }
    barrier(cb, Dependency::EVERYTHING);
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdWaitEvents2(
    cb: vk::CommandBuffer, count: u32, events: *const vk::Event, _deps: *const vk::DependencyInfo<'_>,
) {
    if let Some(b) = unsafe { buffer(cb) } {
        wait_events(b, unsafe { slice(events, count) });
    }
    barrier(cb, Dependency::EVERYTHING);
}

// ---- queries -------------------------------------------------------------------

/// The copy engine writing `value` over `bytes` (a multiple of four) from
/// `va`, held like a copy: rows of 128 KiB, then the rest.
fn fill_words(b: &mut CommandBuffer, va: u64, bytes: u64, value: u32) {
    let dev = unsafe { &*b.device };
    let (ce, word) = (dev.ce, dev.scratch.1 + COPY_AT);
    let (rows, rest) = (bytes / ROW, bytes % ROW);
    for (start, words, lines) in [(0, (ROW / 4) as u32, rows as u32), (rows * ROW, (rest / 4) as u32, 1)] {
        if words == 0 || lines == 0 {
            continue;
        }
        let mut w = Vec::with_capacity(36);
        w.extend_from_slice(&nvpush::gpfifo::release(word, 0));
        w.extend_from_slice(&nvpush::gpfifo::ce_fill_rect(ce, va + start, ROW as u32, words, lines, value, word, 1));
        w.extend_from_slice(&nvpush::gpfifo::acquire(word, 1));
        b.emit(&w);
    }
}

/// Queries back to unavailable with zero results, in stream order: the
/// 3D engine idle first, so a query ended before is not written after,
/// then the copy engine's fill, which the queue waits for, so a query
/// begun after is not cleared after either.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdResetQueryPool(cb: vk::CommandBuffer, p: vk::QueryPool, first: u32, count: u32) {
    let (Some(b), Some(pool)) = (unsafe { buffer(cb) }, unsafe { object::<_, QueryPool>(p) }) else { return };
    let first = first.min(pool.count);
    let count = count.min(pool.count - first);
    if count == 0 {
        return;
    }
    wait_for_idle(b);
    fill_words(b, pool.gpu_of(first), count as u64 * pool.stride, 0);
}

/// A query begins (`report::begin`): the 3D engine's counter cleared and
/// switched on. A statistics query counting compute invocations zeroes
/// its count as well, which dispatches until its end add to.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdBeginQuery(
    cb: vk::CommandBuffer, p: vk::QueryPool, q: u32, _flags: vk::QueryControlFlags,
) {
    let (Some(b), Some(pool)) = (unsafe { buffer(cb) }, unsafe { object::<_, QueryPool>(p) }) else { return };
    if q >= pool.count {
        return;
    }
    let gr = unsafe { (*b.device).gr };
    match pool.ty {
        QueryType::Occlusion => gr_words(b, &report::begin(gr, report::Kind::Occlusion)),
        QueryType::Statistics(bits) => {
            gr_words(b, &report::begin(gr, report::Kind::Statistics(bits & 0x3ff)));
            if let Some(k) = pool.compute_invocations() {
                let at = pool.gpu_of(q) + pool.result_at(k);
                b.emit(&report::host_set_u64(at, 0));
                b.stats_cs = Some(at);
            }
        }
        QueryType::Timestamp => log!("vulkan: vkCmdBeginQuery on a timestamp pool - ignored"),
    }
}

/// A query ends (`report::end`): its counters reported into its reports,
/// then its availability released behind them.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdEndQuery(cb: vk::CommandBuffer, p: vk::QueryPool, q: u32) {
    let (Some(b), Some(pool)) = (unsafe { buffer(cb) }, unsafe { object::<_, QueryPool>(p) }) else { return };
    if q >= pool.count {
        return;
    }
    let gr = unsafe { (*b.device).gr };
    let at = pool.gpu_of(q);
    match pool.ty {
        QueryType::Occlusion => gr_words(b, &report::end(gr, report::Kind::Occlusion, at + crate::query::REPORTS_AT, at)),
        QueryType::Statistics(bits) => {
            b.stats_cs = None;
            gr_words(b, &report::end(gr, report::Kind::Statistics(bits & 0x3ff), at + crate::query::REPORTS_AT, at));
        }
        QueryType::Timestamp => {}
    }
}

/// A timestamp once the work before it has got past `stage`: the 3D
/// engine's four-word release, whose payload is the query's availability
/// and whose second half is the time in nanoseconds (timestampPeriod 1).
fn write_timestamp(b: &mut CommandBuffer, stage: vk::PipelineStageFlags2, p: vk::QueryPool, q: u32) {
    let Some(pool) = (unsafe { object::<_, QueryPool>(p) }) else { return };
    if q >= pool.count || pool.ty != QueryType::Timestamp {
        return;
    }
    let dev = unsafe { &*b.device };
    if compute_first(b, stage) {
        b.emit(&nvpush::gpfifo::compute::barrier(dev.compute));
    }
    gr_words(b, &report::timestamp(dev.gr, pool.gpu_of(q), location(stage)));
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdWriteTimestamp(
    cb: vk::CommandBuffer, stage: vk::PipelineStageFlags, p: vk::QueryPool, q: u32,
) {
    if let Some(b) = unsafe { buffer(cb) } {
        write_timestamp(b, vk::PipelineStageFlags2::from_raw(stage.as_raw() as u64), p, q);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdWriteTimestamp2(
    cb: vk::CommandBuffer, stage: vk::PipelineStageFlags2, p: vk::QueryPool, q: u32,
) {
    if let Some(b) = unsafe { buffer(cb) } {
        write_timestamp(b, stage, p, q);
    }
}

/// Results into a buffer, by the copy engine, after the 3D engine has
/// gone idle - so every query ended before this command has landed. With
/// WAIT that is the whole of the wait (an in-order queue cannot wait for
/// a query ended after), and the results are copied; with PARTIAL they
/// are copied whatever the availability (zero or final, see `query`);
/// with neither, each query's results are copied only if it is available,
/// by the copy engine's render enable on its availability block. The
/// availability, when asked for, is always written: the word, and for 64
/// bits a zero from the block above it. 32-bit results are the low half.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdCopyQueryPoolResults(
    cb: vk::CommandBuffer, p: vk::QueryPool, first: u32, count: u32, dst: vk::Buffer, offset: u64, stride: u64,
    flags: vk::QueryResultFlags,
) {
    use vk::QueryResultFlags as F;
    let (Some(b), Some(pool), Some(buf)) =
        (unsafe { buffer(cb) }, unsafe { object::<_, QueryPool>(p) }, unsafe { object::<_, Buffer>(dst) }) else { return };
    let first = first.min(pool.count);
    let count = count.min(pool.count - first);
    if count == 0 || buf.gpu == 0 {
        return;
    }
    let dev = unsafe { &*b.device };
    let (ce, word) = (dev.ce, dev.scratch.1 + COPY_AT);
    let size = if flags.contains(F::TYPE_64) { 8u32 } else { 4 };
    let n = pool.results();
    let out = buf.gpu + offset;
    // A line a query: source pitch the pool's stride, destination the
    // caller's (any, for one query).
    let (src_pitch, dst_pitch) = (pool.stride as u32, (stride as u32).max(size));
    let conditional = !flags.intersects(F::WAIT | F::PARTIAL);
    wait_for_idle(b);
    let mut w: Vec<u32> = Vec::with_capacity(64);
    w.extend_from_slice(&nvpush::gpfifo::release(word, 0));
    if conditional {
        // A command each query, so a copy of thousands is cut between
        // queries rather than being one piece larger than a slot: the
        // copy engine's render enable carries from one to the next, and
        // the queue runs them in order whatever slot they land in.
        b.emit(&w);
        w.clear();
        for i in 0..count {
            let q = pool.gpu_of(first + i);
            let mut one: Vec<u32> = Vec::with_capacity(6 + 17 * n as usize);
            one.extend_from_slice(&report::ce_render_enable(ce, q, report::CE_RENDER_IF_NOT_EQUAL));
            for k in 0..n {
                one.extend_from_slice(&nvpush::gpfifo::ce_copy_rect(
                    ce, q + pool.result_at(k), size, out + i as u64 * stride + (k * size) as u64, size, size, 1, word, 1));
            }
            b.emit(&one);
        }
        w.extend_from_slice(&report::ce_render_enable(ce, 0, report::CE_RENDER_TRUE));
    } else {
        for k in 0..n {
            w.extend_from_slice(&nvpush::gpfifo::ce_copy_rect(
                ce, pool.gpu_of(first) + pool.result_at(k), src_pitch, out + (k * size) as u64, dst_pitch, size, count,
                word, 1));
        }
    }
    if flags.contains(F::WITH_AVAILABILITY) {
        let at = out + (n * size) as u64;
        w.extend_from_slice(&nvpush::gpfifo::ce_copy_rect(ce, pool.gpu_of(first), src_pitch, at, dst_pitch, 4, count,
                                                          word, 1));
        if size == 8 {
            w.extend_from_slice(&nvpush::gpfifo::ce_copy_rect(ce, pool.gpu_of(first) + 16, src_pitch, at + 4,
                                                              dst_pitch, 4, count, word, 1));
        }
    }
    // The last word released unconditionally: a launch the render enable
    // skipped releases nothing, and launches run in order, so this one
    // landing means every copy before it has.
    w.extend_from_slice(&nvpush::gpfifo::engine_release(ce, word, 2));
    w.extend_from_slice(&nvpush::gpfifo::acquire(word, 2));
    b.emit(&w);
}

// ---- resolves ------------------------------------------------------------------

/// vkCmdResolveImage: each region of a colour image of four samples
/// into an image of one, a pixel the mean of its four samples - or
/// sample zero for an integer format, which has no mean (`resolve`).
/// A source of one sample has nothing to resolve: Vulkan requires more,
/// and a resolve of one sample is that sample - a copy, as it was here
/// when no image had more.
fn resolve_regions(b: &mut CommandBuffer, src: vk::Image, dst: vk::Image, regions: &[vk::ImageResolve]) {
    let (Some(src), Some(dst)) = (unsafe { object::<_, Image>(src) }, unsafe { object::<_, Image>(dst) }) else {
        return;
    };
    if src.samples() == 1 {
        for r in regions {
            let c = vk::ImageCopy {
                src_subresource: r.src_subresource, src_offset: r.src_offset,
                dst_subresource: r.dst_subresource, dst_offset: r.dst_offset, extent: r.extent,
            };
            copy_image(b, src, dst, &c, "resolve");
        }
        return;
    }
    for r in regions {
        resolve::region(b, src, dst, r);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdResolveImage(
    cb: vk::CommandBuffer, src: vk::Image, _sl: vk::ImageLayout, dst: vk::Image, _dl: vk::ImageLayout,
    count: u32, regions: *const vk::ImageResolve,
) {
    let _profiled = Profiled::new(cb, crate::profile::What::Resolve);
    if let Some(b) = unsafe { buffer(cb) } {
        resolve_regions(b, src, dst, unsafe { slice(regions, count) });
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCmdResolveImage2(cb: vk::CommandBuffer, info: *const vk::ResolveImageInfo2<'_>) {
    let _profiled = Profiled::new(cb, crate::profile::What::Resolve);
    let Some(b) = (unsafe { buffer(cb) }) else { return };
    let i = unsafe { &*info };
    let regions: Vec<vk::ImageResolve> = unsafe { slice(i.p_regions, i.region_count) }.iter().map(|r| vk::ImageResolve {
        src_subresource: r.src_subresource, src_offset: r.src_offset,
        dst_subresource: r.dst_subresource, dst_offset: r.dst_offset, extent: r.extent,
    }).collect();
    resolve_regions(b, i.src_image, i.dst_image, &regions);
}
