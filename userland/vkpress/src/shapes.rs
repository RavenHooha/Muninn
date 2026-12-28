//! Images with depth, layers and levels, and stores by compute shaders:
//! what the cases in main.rs leave out and Unity's HDRP lives on
//! (design/COMPRESSION.md, "What VKPRESS did not see").
//!
//! HDRP's sky was wrong with compression on, on a card where every case
//! in main.rs was right. That sky comes out of 3D tables of 128x32x1024
//! texels that DXVK makes with render target use and clears, and compute
//! shaders fill. So each shape here is made as DXVK makes one -
//! R16G16B16A16_UNORM, mutable, seen as SFLOAT to be stored to and drawn
//! into - and written every way there is.
//!
//! Vulkan says nothing of what a new image holds, so a step that misses
//! part of one is only seen if the memory had something in it. Every
//! group of steps therefore starts in memory another render target has
//! just filled: noise, a flat colour and black, in bands, so that a card
//! which keeps compression state beside its memory has each kind of it
//! left over. That target is gone before the image under test is made.
//!
//! Every line names the pages its image has on Muninn, which some shapes
//! are tried with both sizes of. An image at the start of its memory gets
//! "2 MiB pages", all but what is left over past the last whole one; an
//! image 64 KiB in gets "64 KiB pages" throughout. That is Muninn's rule
//! (gpu.rs, `enter_device`); on another driver the words say only where
//! the image was put.
//!
//! It says the same with compression on and off. Off is the check of the
//! test itself: what is wrong then has nothing to do with compression.
//!
//! The steps, each a line of its own; a group starts at each "new":
//!
//! - clear black (new): vkCmdClearColorImage over all of it, to zero;
//! - clear colour: the same, to a colour;
//! - store part: noise stored by a compute shader into a box on no tile's
//!   edge of every level;
//! - store sparse: a flat colour stored in every other texel;
//! - store all (new): noise stored over what was there, never cleared;
//! - clear, store all (new): both, the first level's store in the clear's
//!   submission with a barrier between;
//! - put all (new): a buffer copied over what was there;
//! - clear, put part (new): a colour, then a buffer copied into the box;
//! - clear, draw (new): every slice, layer and level drawn into by
//!   itself, flat and noise in turn;
//! - store on drawn: the box stored over that;
//! - draw on stored: a rectangle of every third slice drawn over that;
//! - freed first (new): the memory given back and taken again, then a
//!   clear to black and the box stored.
//!
//! After every step the whole image is looked at twice: copied out by
//! vkCmdCopyImageToBuffer, and fetched by a compute shader. One wrong and
//! the other right is the reader's fault; both wrong alike, the writer's.
//!
//! A wrong one says how many texels; in how many 256-byte tiles (4x8 of
//! these texels, the piece the card compresses) and how many of those are
//! wrong through and through; the box all of them lie in; and what they
//! hold: what was there before the step, or before its last part where it
//! has two (the write never landed), zero, or something else;
//! a5a5a5a5a5a5a5a5 is a read that never happened. "The step before was
//! wrong too" marks one that may only have inherited it.

use super::*;

/// How an image is made and how large it is.
struct Shape {
    name: &'static str,
    three: bool,
    /// Width, height, and depth or layers.
    size: [u32; 3],
    levels: u32,
    flags: vk::ImageCreateFlags,
    /// Where in its memory it is put: which pages it gets on Muninn.
    places: &'static [u64],
}

const START: u64 = 0;
const INSIDE: u64 = 0x1_0000;
/// Made to be drawn into by slice. In Muninn's driver, as in NVK, such an
/// image has tiles one slice deep; without it, up to sixteen.
const SLICED: vk::ImageCreateFlags = vk::ImageCreateFlags::TYPE_2D_ARRAY_COMPATIBLE;
const PLAIN: vk::ImageCreateFlags = vk::ImageCreateFlags::empty();

const SHAPES: [Shape; 6] = [
    // HDRP's sky table, as DXVK makes one that is a render target too.
    Shape { name: "3D 128x32x1024 sliced", three: true, size: [128, 32, 1024], levels: 1, flags: SLICED,
            places: &[START, INSIDE] },
    Shape { name: "3D 128x32x1024 plain", three: true, size: [128, 32, 1024], levels: 1, flags: PLAIN,
            places: &[START, INSIDE] },
    // HDRP's volumetric fog.
    Shape { name: "3D 220x124x128 sliced", three: true, size: [220, 124, 128], levels: 1, flags: SLICED,
            places: &[START] },
    Shape { name: "3D 128x128x64 plain, 8 levels", three: true, size: [128, 128, 64], levels: 8, flags: PLAIN,
            places: &[START] },
    // HDRP's sky cube is 1024 across, more than the staging buffer holds.
    Shape { name: "cube 512x512, 10 levels", three: false, size: [512, 512, 6], levels: 10,
            flags: vk::ImageCreateFlags::CUBE_COMPATIBLE, places: &[START, INSIDE] },
    Shape { name: "2D 1280x720", three: false, size: [1280, 720, 1], levels: 1, flags: PLAIN,
            places: &[START, INSIDE] },
];

const MADE_AS: vk::Format = vk::Format::R16G16B16A16_UNORM;
const DRAWN_AS: vk::Format = vk::Format::R16G16B16A16_SFLOAT;
/// Fetched as the bits it holds, whatever they are.
const READ_AS: vk::Format = vk::Format::R16G16B16A16_UINT;
const COLOR: vk::ImageAspectFlags = vk::ImageAspectFlags::COLOR;
/// paint.frag's noise with a value added.
const NOISE_AND: u32 = 3;
/// The width of the target that is in the memory first, and the bytes of
/// a row of it.
const STALE_W: u32 = 2048;
const STALE_ROW: u64 = STALE_W as u64 * 8;

type At = (u32, u32, u32);

/// One level, all its slices or layers: its size, and its first texel in
/// the program's copy of the image and in the staging buffer.
#[derive(Clone, Copy)]
struct Piece {
    level: u32,
    size: [u32; 3],
    base: usize,
}

impl Piece {
    fn whole(&self) -> [At; 2] {
        [(0, 0, 0), (self.size[0], self.size[1], self.size[2])]
    }

    /// A box on no tile's edge, in a level large enough to have one.
    fn part(&self) -> [At; 2] {
        let [w, h, d] = self.size;
        [(w * 5 / 97, h * 3 / 31, d * 7 / 101), (w - w / 13, h - h / 11, d - d / 9)]
    }
}

/// store.comp's and load.comp's push constants.
#[repr(C)]
#[derive(Clone, Copy)]
struct Grid {
    from: [i32; 4],
    to: [i32; 4],
    value: [u32; 4],
    mode: u32,
    skip: u32,
    pad: [u32; 2],
}

/// `value` and what store.comp's noise adds to it for a slice.
fn slice_value(z: u32, value: [u32; 4]) -> [u32; 4] {
    [(value[0] + z * 23) & 31, (value[1] + z * 29) & 31, (value[2] + z * 31) & 31, (value[3] + z * 37) & 31]
}

/// store.comp's noise, and paint.frag's with `slice_value`.
fn noise_and((x, y, z): At, value: [u32; 4]) -> [u32; 4] {
    let (s, n) = (slice_value(z, value), noise(x, y));
    [(s[0] + n[0]) & 31, (s[1] + n[1]) & 31, (s[2] + n[2]) & 31, (s[3] + n[3]) & 31]
}

/// The flat colour a slice of a level is drawn in.
fn flat(z: u32, level: u32) -> [u32; 4] {
    [z & 31, (z >> 5) & 31, level + 1, 9]
}

/// A texel of whole numbers from 0 to 31, as it is stored.
fn stored(n: [u32; 4]) -> u64 {
    n.iter().rev().fold(0, |all, v| all << 16 | small_float(*v, 10) as u64)
}

/// What the compute shaders need, and the pipeline that draws.
struct Pipes {
    layout: vk::PipelineLayout,
    set: vk::DescriptorSet,
    /// By `Trial::three`.
    store: [vk::Pipeline; 2],
    load: [vk::Pipeline; 2],
    paint: vk::Pipeline,
}

/// One image under test and what it should hold.
struct Trial {
    name: String,
    three: bool,
    size: [u32; 3],
    levels: u32,
    flags: vk::ImageCreateFlags,
    image: vk::Image,
    memory: vk::DeviceMemory,
    /// The memory's size and type, and where in it the image is.
    bytes: u64,
    kind: u32,
    at: u64,
    /// Rows of the target that is there first.
    stale_rows: u32,
    pieces: Vec<Piece>,
    want: Vec<u64>,
    /// `want` before the step at hand.
    before: Vec<u64>,
    /// Whether the last step of this group was wrong.
    was_wrong: bool,
}

impl Trial {
    /// What is there now is what was there before the step to come.
    fn step(&mut self) {
        self.before.copy_from_slice(&self.want);
    }

    /// A box of a level now holds what `f` says, where it says anything.
    fn set(&mut self, p: &Piece, [from, to]: [At; 2], f: impl Fn(At) -> Option<u64>) {
        let [w, h, _] = p.size;
        for z in from.2..to.2 {
            for y in from.1..to.1 {
                for x in from.0..to.0 {
                    if let Some(v) = f((x, y, z)) {
                        self.want[p.base + (x + w * (y + h * z)) as usize] = v;
                    }
                }
            }
        }
    }
}

impl Gpu {
    /// Every shape in each of its places.
    pub(super) fn shapes(&mut self) {
        let need = vk::FormatFeatureFlags::STORAGE_IMAGE | vk::FormatFeatureFlags::COLOR_ATTACHMENT;
        for format in [MADE_AS, DRAWN_AS] {
            let mut props = vk::FormatProperties::default();
            unsafe { vkGetPhysicalDeviceFormatProperties(self.physical, format, &mut props) };
            if !props.optimal_tiling_features.contains(need) {
                say(&format!("  shapes: format {} is not both stored to and drawn into here\n", format.as_raw()));
                return;
            }
        }
        let (mut rate, mut from, mut to) = (0i64, 0i64, 0i64);
        unsafe {
            QueryPerformanceFrequency(&mut rate);
            QueryPerformanceCounter(&mut from);
        }
        let k = self.pipes();
        for s in &SHAPES {
            for &at in s.places {
                self.shape(&k, s, at);
            }
        }
        unsafe {
            for p in k.store.into_iter().chain(k.load).chain([k.paint]) {
                vkDestroyPipeline(self.device, p, NONE);
            }
            QueryPerformanceCounter(&mut to);
        }
        say(&format!("  shapes: all of them in {} ms\n", (to - from) * 1000 / rate.max(1)));
    }

    fn pipes(&self) -> Pipes {
        let types = [vk::DescriptorType::COMBINED_IMAGE_SAMPLER, vk::DescriptorType::STORAGE_IMAGE,
                     vk::DescriptorType::STORAGE_BUFFER];
        let bindings = [0, 1, 2].map(|i| vk::DescriptorSetLayoutBinding {
            binding: i, descriptor_type: types[i as usize], descriptor_count: 1,
            stage_flags: vk::ShaderStageFlags::COMPUTE, ..Default::default()
        });
        let sizes = types.map(|ty| vk::DescriptorPoolSize { ty, descriptor_count: 1 });
        let range = vk::PushConstantRange {
            stage_flags: vk::ShaderStageFlags::COMPUTE, offset: 0, size: size_of::<Grid>() as u32,
        };
        let mut set_layout = vk::DescriptorSetLayout::null();
        let mut pool = vk::DescriptorPool::null();
        let mut set = vk::DescriptorSet::null();
        let mut layout = vk::PipelineLayout::null();
        unsafe {
            check(vkCreateDescriptorSetLayout(self.device, &vk::DescriptorSetLayoutCreateInfo {
                binding_count: 3, p_bindings: bindings.as_ptr(), ..Default::default() }, NONE, &mut set_layout), 60,
                  "vkCreateDescriptorSetLayout");
            check(vkCreateDescriptorPool(self.device, &vk::DescriptorPoolCreateInfo {
                max_sets: 1, pool_size_count: 3, p_pool_sizes: sizes.as_ptr(), ..Default::default() }, NONE,
                &mut pool), 61, "vkCreateDescriptorPool");
            check(vkAllocateDescriptorSets(self.device, &vk::DescriptorSetAllocateInfo {
                descriptor_pool: pool, descriptor_set_count: 1, p_set_layouts: &set_layout, ..Default::default() },
                &mut set), 62, "vkAllocateDescriptorSets");
            check(vkCreatePipelineLayout(self.device, &vk::PipelineLayoutCreateInfo {
                set_layout_count: 1, p_set_layouts: &set_layout, push_constant_range_count: 1,
                p_push_constant_ranges: &range, ..Default::default() }, NONE, &mut layout), 63,
                  "vkCreatePipelineLayout");
            let buffer = vk::DescriptorBufferInfo { buffer: self.staging, offset: 0, range: vk::WHOLE_SIZE };
            let w = vk::WriteDescriptorSet {
                dst_set: set, dst_binding: 2, descriptor_count: 1, descriptor_type: types[2], p_buffer_info: &buffer,
                ..Default::default()
            };
            vkUpdateDescriptorSets(self.device, 1, &w, 0, core::ptr::null());
        }
        let compute = |bytes: &[u8]| {
            let info = vk::ComputePipelineCreateInfo {
                stage: vk::PipelineShaderStageCreateInfo {
                    stage: vk::ShaderStageFlags::COMPUTE, module: unsafe { module(self.device, bytes) },
                    p_name: c"main".as_ptr(), ..Default::default() },
                layout, ..Default::default()
            };
            let mut p = vk::Pipeline::null();
            check(unsafe { vkCreateComputePipelines(self.device, vk::PipelineCache::null(), 1, &info, NONE, &mut p) },
                  64, "vkCreateComputePipelines");
            p
        };
        Pipes {
            layout, set,
            store: [compute(include_bytes!("../shaders/store2.comp.spv")),
                    compute(include_bytes!("../shaders/store3.comp.spv"))],
            load: [compute(include_bytes!("../shaders/load2.comp.spv")),
                   compute(include_bytes!("../shaders/load3.comp.spv"))],
            paint: self.pipeline(self.paint, Some(DRAWN_AS), false, None, Default::default()),
        }
    }

    /// The image under test, not yet in any memory.
    fn shaped(&self, t: &Trial) -> (vk::Image, vk::MemoryRequirements) {
        let [width, height, d] = t.size;
        let (image_type, depth, array_layers) =
            if t.three { (vk::ImageType::TYPE_3D, d, 1) } else { (vk::ImageType::TYPE_2D, 1, d) };
        let info = vk::ImageCreateInfo {
            flags: t.flags | vk::ImageCreateFlags::MUTABLE_FORMAT, image_type, format: MADE_AS,
            extent: vk::Extent3D { width, height, depth }, mip_levels: t.levels, array_layers,
            samples: vk::SampleCountFlags::TYPE_1, tiling: vk::ImageTiling::OPTIMAL,
            usage: vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::STORAGE | vk::ImageUsageFlags::SAMPLED
                | vk::ImageUsageFlags::TRANSFER_SRC | vk::ImageUsageFlags::TRANSFER_DST,
            ..Default::default()
        };
        let (mut i, mut req) = (vk::Image::null(), vk::MemoryRequirements::default());
        unsafe {
            check(vkCreateImage(self.device, &info, NONE, &mut i), 65, "vkCreateImage");
            vkGetImageMemoryRequirements(self.device, i, &mut req);
        }
        (i, req)
    }

    /// The target that is in the memory first, not yet in it.
    fn stale(&self, rows: u32) -> (vk::Image, vk::MemoryRequirements) {
        self.image(DRAWN_AS, (STALE_W, rows), vk::ImageUsageFlags::COLOR_ATTACHMENT, 1, 1)
    }

    /// The image under test made and put in its memory.
    fn settle(&self, t: &mut Trial) {
        t.image = self.shaped(t).0;
        check(unsafe { vkBindImageMemory(self.device, t.image, t.memory, t.at) }, 67, "vkBindImageMemory");
        self.begin(&[(t.image, COLOR)]);
        t.was_wrong = false;
        // What it holds is not known: a value no texel here is given.
        t.want.fill(u64::MAX);
    }

    /// The image gone, its memory filled through the stale target.
    fn dirty(&self, t: &mut Trial) {
        let rows = t.stale_rows;
        unsafe { vkDestroyImage(self.device, t.image, NONE) };
        t.image = vk::Image::null();
        let (i, _) = self.stale(rows);
        check(unsafe { vkBindImageMemory(self.device, i, t.memory, t.at) }, 67, "vkBindImageMemory");
        self.begin(&[(i, COLOR)]);
        let v = self.view(i, DRAWN_AS, COLOR, 0, 0);
        let paint = self.pipeline(self.paint, Some(DRAWN_AS), false, None, Default::default());
        let push = |value, mode| Push { value, z: [0.0; 2], mode, scale: 1.0 };
        // Noise all over, and in every 128 rows 48 flat ones, and 32 of
        // which half is cleared to black.
        self.run(|c| self.pass(c, Some(v), None, (STALE_W, rows), || {
            self.draw(c, paint, (0, 0, STALE_W, rows), push([0.0; 4], NOISE));
            for y in (0..rows).step_by(128) {
                self.draw(c, paint, (0, y + 16, STALE_W, 48), push([17.0, 6.0, 28.0, 3.0], FLAT));
                let black = vk::ClearAttachment {
                    aspect_mask: COLOR, color_attachment: 0,
                    clear_value: vk::ClearValue { color: vk::ClearColorValue { float32: [0.0; 4] } } };
                let half = vk::ClearRect { rect: area((STALE_W / 2, y + 80, STALE_W / 2, 32)), base_array_layer: 0,
                                           layer_count: 1 };
                unsafe { vkCmdClearAttachments(c, 1, &black, 1, &half) };
            }
        }));
        unsafe {
            vkDestroyPipeline(self.device, paint, NONE);
            vkDestroyImageView(self.device, v, NONE);
            vkDestroyImage(self.device, i, NONE);
        }
    }

    /// The start of a group of steps.
    fn renew(&self, t: &mut Trial) {
        self.dirty(t);
        self.settle(t);
        t.step();
    }

    fn shape(&mut self, k: &Pipes, s: &Shape, at: u64) {
        let mut pieces: Vec<Piece> = Vec::new();
        let mut texels = 0;
        for level in 0..s.levels {
            let half = |v: u32| (v >> level).max(1);
            let size = [half(s.size[0]), half(s.size[1]), if s.three { half(s.size[2]) } else { s.size[2] }];
            pieces.push(Piece { level, size, base: texels });
            texels += size.iter().product::<u32>() as usize;
        }
        let pages = if at == START { "2 MiB pages" } else { "64 KiB pages" };
        let mut t = Trial {
            name: format!("{}, {pages}", s.name), three: s.three, size: s.size, levels: s.levels, flags: s.flags,
            image: vk::Image::null(), memory: vk::DeviceMemory::null(), bytes: 0, kind: 0, at, stale_rows: 0, pieces,
            want: vec![0; texels], before: vec![0; texels], was_wrong: false,
        };
        // Room for either image where they both go.
        let (image, req) = self.shaped(&t);
        t.stale_rows = (req.size.div_ceil(STALE_ROW) as u32).next_multiple_of(128);
        let (stale, first) = self.stale(t.stale_rows);
        unsafe {
            vkDestroyImage(self.device, image, NONE);
            vkDestroyImage(self.device, stale, NONE);
        }
        let bits = req.memory_type_bits & first.memory_type_bits;
        if bits == 0 || texels as u64 * 8 > STAGING {
            self.wrong += 1;
            say(&format!("  {}: WRONG - not tried: no memory for it and a render target, or no staging\n", t.name));
            return;
        }
        t.at = at.next_multiple_of(req.alignment.max(first.alignment));
        t.bytes = t.at + req.size.max(first.size);
        t.kind = self.own_type(bits);
        t.memory = self.allocate(t.bytes, t.kind);
        self.steps(k, &mut t);
        unsafe {
            vkDestroyImage(self.device, t.image, NONE);
            vkFreeMemory(self.device, t.memory, NONE);
        }
    }

    fn steps(&mut self, k: &Pipes, t: &mut Trial) {
        self.renew(t);
        self.clear_all(t, [0; 4]);
        self.look(k, t, "clear black");

        t.step();
        self.clear_all(t, [3, 9, 27, 21]);
        self.look(k, t, "clear colour");

        t.step();
        self.store(k, t, Piece::part, [7, 1, 2, 3], NOISE, 0, None);
        self.look(k, t, "store part");

        t.step();
        self.store(k, t, Piece::whole, [30, 4, 11, 1], FLAT, 1, None);
        self.look(k, t, "store sparse");

        self.renew(t);
        self.store(k, t, Piece::whole, [1, 5, 9, 13], NOISE, 0, None);
        self.look(k, t, "store all");

        self.renew(t);
        self.store(k, t, Piece::whole, [2, 4, 6, 8], NOISE, 0, Some([0; 4]));
        self.look(k, t, "clear, store all");

        self.renew(t);
        self.put_noise(t, Piece::whole, [3, 3, 5, 5]);
        self.look(k, t, "put all");

        self.renew(t);
        self.clear_all(t, [12, 0, 31, 5]);
        t.step();
        self.put_noise(t, Piece::part, [9, 8, 7, 6]);
        self.look(k, t, "clear, put part");

        // A slice is only drawn into in an image made for it.
        if !t.three || t.flags.contains(SLICED) {
            self.renew(t);
            self.clear_all(t, [0; 4]);
            t.step();
            self.draw_slices(k, t, 1, Piece::whole);
            self.look(k, t, "clear, draw");

            t.step();
            self.store(k, t, Piece::part, [21, 19, 0, 2], NOISE, 0, None);
            self.look(k, t, "store on drawn");

            t.step();
            self.draw_slices(k, t, 3, |p| {
                let [w, h, d] = p.size;
                [(w / 5, h / 7, 0), (w - w / 9, h - h / 5, d)]
            });
            self.look(k, t, "draw on stored");
        }

        self.dirty(t);
        unsafe { vkFreeMemory(self.device, t.memory, NONE) };
        t.memory = self.allocate(t.bytes, t.kind);
        self.settle(t);
        t.step();
        self.store(k, t, Piece::part, [5, 0, 5, 0], NOISE, 0, Some([0; 4]));
        self.look(k, t, "freed first");
    }

    /// All of the image cleared to small whole numbers as half floats:
    /// given as the UNORM the image was made as, which rounds back to the
    /// same sixteen bits.
    fn clear(&self, c: vk::CommandBuffer, image: vk::Image, n: [u32; 4]) {
        let float32 = n.map(|v| small_float(v, 10) as f32 / 65535.0);
        let all = vk::ImageSubresourceRange {
            aspect_mask: COLOR, base_mip_level: 0, level_count: vk::REMAINING_MIP_LEVELS, base_array_layer: 0,
            layer_count: vk::REMAINING_ARRAY_LAYERS };
        unsafe { vkCmdClearColorImage(c, image, GENERAL, &vk::ClearColorValue { float32 }, 1, &all) };
    }

    fn clear_all(&self, t: &mut Trial, n: [u32; 4]) {
        self.run(|c| self.clear(c, t.image, n));
        t.want.fill(stored(n));
    }

    /// A view for one use: a level, whole, or one slice or layer of it as
    /// a 2D image.
    fn seen_as(&self, t: &Trial, p: &Piece, slice: Option<u32>, format: vk::Format,
               usage: vk::ImageUsageFlags) -> vk::ImageView {
        let (view_type, base_array_layer, layer_count) = match slice {
            Some(z) => (vk::ImageViewType::TYPE_2D, z, 1),
            None if t.three => (vk::ImageViewType::TYPE_3D, 0, 1),
            None => (vk::ImageViewType::TYPE_2D_ARRAY, 0, p.size[2]),
        };
        let usage = vk::ImageViewUsageCreateInfo { usage, ..Default::default() };
        let info = vk::ImageViewCreateInfo {
            p_next: &usage as *const _ as *const c_void, image: t.image, view_type, format,
            subresource_range: vk::ImageSubresourceRange { aspect_mask: COLOR, base_mip_level: p.level, level_count: 1,
                                                           base_array_layer, layer_count },
            ..Default::default()
        };
        let mut v = vk::ImageView::null();
        check(unsafe { vkCreateImageView(self.device, &info, NONE, &mut v) }, 66, "vkCreateImageView");
        v
    }

    /// The image one of the compute shaders uses.
    fn name_view(&self, k: &Pipes, view: vk::ImageView, stored_to: bool) {
        let image = vk::DescriptorImageInfo { sampler: self.sampler, image_view: view, image_layout: GENERAL };
        let w = vk::WriteDescriptorSet {
            dst_set: k.set, dst_binding: stored_to as u32, descriptor_count: 1,
            descriptor_type: if stored_to { vk::DescriptorType::STORAGE_IMAGE }
                             else { vk::DescriptorType::COMBINED_IMAGE_SAMPLER },
            p_image_info: &image, ..Default::default()
        };
        unsafe { vkUpdateDescriptorSets(self.device, 1, &w, 0, core::ptr::null()) };
    }

    fn dispatch(&self, c: vk::CommandBuffer, k: &Pipes, pipe: vk::Pipeline, three: bool, g: Grid) {
        let local = if three { [4, 4, 4] } else { [8, 8, 1] };
        let groups = |i: usize| ((g.to[i] - g.from[i]) as u32).div_ceil(local[i]);
        let point = vk::PipelineBindPoint::COMPUTE;
        unsafe {
            vkCmdBindPipeline(c, point, pipe);
            vkCmdBindDescriptorSets(c, point, k.layout, 0, 1, &k.set, 0, core::ptr::null());
            vkCmdPushConstants(c, k.layout, vk::ShaderStageFlags::COMPUTE, 0, size_of::<Grid>() as u32,
                               &g as *const Grid as *const c_void);
            vkCmdDispatch(c, groups(0), groups(1), groups(2));
        }
    }

    /// A box of every level stored by store.comp, where x + y + z has none
    /// of `skip`'s bits; the image cleared to `clear` first, with the
    /// first level.
    #[allow(clippy::too_many_arguments)]
    fn store(&self, k: &Pipes, t: &mut Trial, part: impl Fn(&Piece) -> [At; 2], value: [u32; 4], mode: u32,
             skip: u32, clear: Option<[u32; 4]>) {
        if let Some(n) = clear {
            t.want.fill(stored(n));
            t.step();
        }
        for p in t.pieces.clone() {
            let v = self.seen_as(t, &p, None, DRAWN_AS, vk::ImageUsageFlags::STORAGE);
            self.name_view(k, v, true);
            let [from, to] = part(&p);
            let corner = |(x, y, z): At| [x as i32, y as i32, z as i32, 0];
            self.run(|c| {
                if let (Some(n), 0) = (clear, p.level) {
                    self.clear(c, t.image, n);
                    self.barrier();
                }
                self.dispatch(c, k, k.store[t.three as usize], t.three,
                              Grid { from: corner(from), to: corner(to), value, mode, skip, pad: [0; 2] });
            });
            unsafe { vkDestroyImageView(self.device, v, NONE) };
            t.set(&p, [from, to], |at| ((at.0 + at.1 + at.2) & skip == 0)
                .then(|| stored(if mode == NOISE { noise_and(at, value) } else { value })));
        }
    }

    /// Noise copied from the staging buffer into a box of every level.
    fn put_noise(&self, t: &mut Trial, part: impl Fn(&Piece) -> [At; 2], value: [u32; 4]) {
        let mut regions = Vec::new();
        for p in t.pieces.clone() {
            let [a, b] = part(&p);
            t.set(&p, [a, b], |at| Some(stored(noise_and(at, value))));
            // The buffer holds every level whole; the box starts in it.
            let first = p.base + (a.0 + p.size[0] * (a.1 + p.size[1] * a.2)) as usize;
            let deep = b.2 - a.2;
            regions.push(vk::BufferImageCopy {
                buffer_offset: 8 * first as u64, buffer_row_length: p.size[0], buffer_image_height: p.size[1],
                image_subresource: vk::ImageSubresourceLayers {
                    aspect_mask: COLOR, mip_level: p.level, base_array_layer: if t.three { 0 } else { a.2 },
                    layer_count: if t.three { 1 } else { deep } },
                image_offset: vk::Offset3D { x: a.0 as i32, y: a.1 as i32, z: if t.three { a.2 as i32 } else { 0 } },
                image_extent: vk::Extent3D { width: b.0 - a.0, height: b.1 - a.1,
                                             depth: if t.three { deep } else { 1 } },
            });
        }
        self.texels_seen(t.want.len()).copy_from_slice(&t.want);
        self.run(|c| unsafe {
            vkCmdCopyBufferToImage(c, self.staging, t.image, GENERAL, regions.len() as u32, regions.as_ptr());
        });
    }

    /// Every `every`th slice or layer of a box of every level drawn into
    /// through a view of that slice alone: a flat colour in the even ones,
    /// noise in the odd.
    fn draw_slices(&self, k: &Pipes, t: &mut Trial, every: u32, part: impl Fn(&Piece) -> [At; 2]) {
        let mut slices = Vec::new();
        for p in t.pieces.clone() {
            let [a, b] = part(&p);
            for z in (a.2..b.2).step_by(every as usize) {
                let v = self.seen_as(t, &p, Some(z), DRAWN_AS, vk::ImageUsageFlags::COLOR_ATTACHMENT);
                let (value, mode) = if z & 1 != 0 { (slice_value(z, [every; 4]), NOISE_AND) }
                                    else { (flat(z, p.level), FLAT) };
                let push = Push { value: value.map(|v| v as f32), z: [0.0; 2], mode, scale: 1.0 };
                slices.push((v, (p.size[0], p.size[1]), (a.0, a.1, b.0 - a.0, b.1 - a.1), push));
                t.set(&p, [(a.0, a.1, z), (b.0, b.1, z + 1)], |at| {
                    Some(stored(if mode == FLAT { value } else { noise_and(at, [every; 4]) }))
                });
            }
        }
        self.run(|c| for (v, size, r, push) in &slices {
            self.pass(c, Some(*v), None, *size, || self.draw(c, k.paint, *r, *push));
        });
        for s in slices {
            unsafe { vkDestroyImageView(self.device, s.0, NONE) };
        }
    }

    /// The staging buffer as texels.
    #[allow(clippy::mut_from_ref)]
    fn texels_seen(&self, n: usize) -> &mut [u64] {
        unsafe { core::slice::from_raw_parts_mut(self.seen as *mut u64, n) }
    }

    /// The whole image against what it should hold, read both ways, and
    /// the step's line. The buffer is filled with something else before
    /// each, so that a read which never happened is not taken for right.
    fn look(&mut self, k: &Pipes, t: &mut Trial, step: &str) {
        let n = t.want.len();
        self.texels_seen(n).fill(0xa5a5_a5a5_a5a5_a5a5);
        let regions: Vec<vk::BufferImageCopy> = t.pieces.iter().map(|p| vk::BufferImageCopy {
            buffer_offset: 8 * p.base as u64, buffer_row_length: 0, buffer_image_height: 0,
            image_subresource: vk::ImageSubresourceLayers {
                aspect_mask: COLOR, mip_level: p.level, base_array_layer: 0,
                layer_count: if t.three { 1 } else { p.size[2] } },
            image_offset: Default::default(),
            image_extent: vk::Extent3D { width: p.size[0], height: p.size[1],
                                         depth: if t.three { p.size[2] } else { 1 } },
        }).collect();
        self.run(|c| unsafe {
            vkCmdCopyImageToBuffer(c, t.image, GENERAL, self.staging, regions.len() as u32, regions.as_ptr());
        });
        let copied = judge(t, self.texels_seen(n));

        self.texels_seen(n).fill(0xa5a5_a5a5_a5a5_a5a5);
        for p in &t.pieces {
            let v = self.seen_as(t, p, None, READ_AS, vk::ImageUsageFlags::SAMPLED);
            self.name_view(k, v, false);
            let [w, h, d] = p.size.map(|v| v as i32);
            let g = Grid { from: [0; 4], to: [w, h, d, 0], value: [p.base as u32, 0, 0, 0], mode: 0, skip: 0,
                           pad: [0; 2] };
            self.run(|c| self.dispatch(c, k, k.load[t.three as usize], t.three, g));
            unsafe { vkDestroyImageView(self.device, v, NONE) };
        }
        let fetched = judge(t, self.texels_seen(n));

        if copied.is_none() && fetched.is_none() {
            t.was_wrong = false;
            say(&format!("  {} - {step}: right\n", t.name));
            return;
        }
        let too = if t.was_wrong { " (the step before was wrong too)" } else { "" };
        t.was_wrong = true;
        self.wrong += 1;
        say(&format!("  {} - {step}: WRONG{too}\n", t.name));
        for (how, bad) in [("copied out", copied), ("fetched by a shader", fetched)] {
            say(&format!("    {how}: {}\n", bad.as_deref().unwrap_or("right")));
        }
    }
}

/// What is wrong with an image read back, if anything is.
fn judge(t: &Trial, got: &[u64]) -> Option<String> {
    let (mut wrong, mut old, mut zero, mut tiles, mut through) = (0, 0, 0, 0, 0);
    let (mut lo, mut hi) = ([u32::MAX; 4], [0u32; 4]);
    let mut first = String::new();
    for p in &t.pieces {
        let [w, h, d] = p.size;
        let all = p.base..p.base + (w * h * d) as usize;
        if got[all.clone()] == t.want[all] {
            continue;
        }
        for tile in 0..d * h.div_ceil(8) * w.div_ceil(4) {
            let (across, down) = (w.div_ceil(4), h.div_ceil(8));
            let (tx, ty, z) = (tile % across * 4, tile / across % down * 8, tile / across / down);
            let (mut bad, mut of) = (0, 0);
            for (x, y) in (ty..(ty + 8).min(h)).flat_map(|y| (tx..(tx + 4).min(w)).map(move |x| (x, y))) {
                let i = p.base + (x + w * (y + h * z)) as usize;
                of += 1;
                if got[i] == t.want[i] {
                    continue;
                }
                bad += 1;
                if first.is_empty() {
                    first = format!("({x}, {y}, {z}) of level {}: want {:016x} got {:016x}", p.level, t.want[i],
                                    got[i]);
                }
                if got[i] == t.before[i] {
                    old += 1;
                } else if got[i] == 0 {
                    zero += 1;
                }
                for (k, v) in [x, y, z, p.level].into_iter().enumerate() {
                    lo[k] = lo[k].min(v);
                    hi[k] = hi[k].max(v);
                }
            }
            wrong += bad;
            tiles += (bad != 0) as u32;
            through += (bad == of) as u32;
        }
    }
    if wrong == 0 {
        return None;
    }
    Some(format!("{wrong} of {} texels in {tiles} tiles, {through} of them wholly; x {}-{}, y {}-{}, z {}-{}, level \
                  {}-{}; {old} as before the step, {zero} zero, {} neither; the first at {first}", t.want.len(),
                 lo[0], hi[0], lo[1], hi[1], lo[2], hi[2], lo[3], hi[3], wrong - old - zero))
}
