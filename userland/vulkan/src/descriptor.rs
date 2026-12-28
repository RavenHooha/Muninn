//! Descriptor sets: memory the shaders read their resources' names from.
//!
//! A set is a block of card memory bound as a constant buffer - set `s`
//! at slot `1 + s` of each stage, the slot the compiler reads it from.
//! A binding is words at an offset the layout gives it; for a combined
//! image-sampler, one word per element: the view's texture header index
//! with the sampler's index above it (`tic | tsc << 20`), the handle the
//! hardware's TEX takes. A uniform buffer's element is sixteen bytes -
//! its card address, low and high, and its range - which the command
//! buffer reads when the set is bound and binds as a constant buffer
//! of its own - or, past the constant buffer slots a stage has, which
//! the shader reads itself and loads the buffer by address. A storage
//! buffer's element is the same sixteen bytes, which the shader reads
//! itself. An inline uniform block is its bytes, in the set: the shader
//! reads them from the set's constant buffer at the binding's offset. A storage image's element and a
//! texel buffer's (uniform or storage) is one word, like a sampled
//! image's: the index of the texture header the shader's surface
//! instructions or TLD name - the view's storage header
//! (`image::storage_header`), or the buffer view's (`image::BufferView`).
//! Input attachments are not done (maxPerStageDescriptorInputAttachments
//! is 0).

use crate::device::Buffer;
use crate::image::{BufferView, ImageView, Sampler};
use crate::instance::Callbacks;
use crate::{handle, log, object, release};
use alloc::vec::Vec;
use ash::vk;

/// A set's binding: (binding, kind, elements, byte offset).
#[derive(Clone, Copy)]
pub struct Slot {
    pub binding: u32,
    pub kind: vk::DescriptorType,
    pub count: u32,
    pub offset: u32,
}

/// What a set looks like: its bindings and its size in bytes.
#[derive(Clone)]
pub struct Shape {
    pub slots: Vec<Slot>,
    pub bytes: u32,
}

impl Shape {
    pub fn find(&self, binding: u32) -> Option<&Slot> {
        self.slots.iter().find(|s| s.binding == binding)
    }
}

/// Bytes one element of a kind takes in a set: an inline uniform
/// block's "elements" are its bytes.
fn element_bytes(kind: vk::DescriptorType) -> u32 {
    if kind == vk::DescriptorType::INLINE_UNIFORM_BLOCK {
        1
    } else if is_texture_word(kind) {
        4
    } else {
        16
    }
}

/// Where a binding of a kind starts: an element's own size, or 16 bytes
/// for an inline uniform block, whose std140 members want vec4s on 16.
fn element_align(kind: vk::DescriptorType) -> u32 {
    if kind == vk::DescriptorType::INLINE_UNIFORM_BLOCK { 16 } else { element_bytes(kind) }
}

/// The kinds held as one word a shader reads to name a texture: a
/// combined image-sampler's handle, an image's header index, a
/// sampler's index, a storage image's or a texel buffer's header index.
pub fn is_texture_word(kind: vk::DescriptorType) -> bool {
    kind == vk::DescriptorType::COMBINED_IMAGE_SAMPLER
        || kind == vk::DescriptorType::SAMPLED_IMAGE
        || kind == vk::DescriptorType::SAMPLER
        || kind == vk::DescriptorType::STORAGE_IMAGE
        || is_texel_buffer(kind)
}

pub fn is_texel_buffer(kind: vk::DescriptorType) -> bool {
    kind == vk::DescriptorType::UNIFORM_TEXEL_BUFFER || kind == vk::DescriptorType::STORAGE_TEXEL_BUFFER
}

/// Constant buffers are bound in 256-byte steps, and a set's memory
/// starts on one.
const SET_ALIGN: u32 = 256;

pub struct DescriptorSetLayout {
    pub shape: Shape,
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCreateDescriptorSetLayout(
    _d: vk::Device, info: *const vk::DescriptorSetLayoutCreateInfo<'_>, _: *const Callbacks,
    out: *mut vk::DescriptorSetLayout,
) -> vk::Result {
    let info = unsafe { &*info };
    // Binding flags (descriptor indexing): partially bound and update
    // after bind are how sets are held anyway - words the card reads when
    // it draws - except a uniform buffer's, read when its set is bound.
    let mut next = info.p_next as *const vk::BaseInStructure<'_>;
    while !next.is_null() {
        unsafe {
            if (*next).s_type == vk::StructureType::DESCRIPTOR_SET_LAYOUT_BINDING_FLAGS_CREATE_INFO {
                let f = &*(next as *const vk::DescriptorSetLayoutBindingFlagsCreateInfo<'_>);
                for i in 0..f.binding_count.min(info.binding_count) as usize {
                    let flags = *f.p_binding_flags.add(i);
                    let b = &*info.p_bindings.add(i);
                    if flags.contains(vk::DescriptorBindingFlags::UPDATE_AFTER_BIND)
                        && is_uniform_buffer(b.descriptor_type)
                    {
                        log!("vulkan: update-after-bind uniform buffers are not done - \
                              they are read when their set is bound");
                        return vk::Result::ERROR_FEATURE_NOT_PRESENT;
                    }
                }
            }
            next = (*next).p_next;
        }
    }
    let mut given: Vec<vk::DescriptorSetLayoutBinding<'_>> = (0..info.binding_count as usize)
        .map(|i| unsafe { *info.p_bindings.add(i) })
        .collect();
    given.sort_unstable_by_key(|b| b.binding);
    let mut slots = Vec::new();
    let mut at = 0u32;
    for b in given {
        let size = element_bytes(b.descriptor_type);
        at = at.next_multiple_of(element_align(b.descriptor_type));
        slots.push(Slot { binding: b.binding, kind: b.descriptor_type, count: b.descriptor_count, offset: at });
        at += size * b.descriptor_count;
    }
    let bytes = at.max(16).next_multiple_of(SET_ALIGN);
    if bytes > 65536 {
        log!("vulkan: a descriptor set of {bytes} bytes - more than a constant buffer holds");
        return vk::Result::ERROR_OUT_OF_DEVICE_MEMORY;
    }
    unsafe { *out = handle(DescriptorSetLayout { shape: Shape { slots, bytes } }) };
    vk::Result::SUCCESS
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkDestroyDescriptorSetLayout(
    _d: vk::Device, l: vk::DescriptorSetLayout, _: *const Callbacks,
) {
    unsafe { release::<_, DescriptorSetLayout>(l) };
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkGetDescriptorSetLayoutSupport(
    _d: vk::Device, _info: *const vk::DescriptorSetLayoutCreateInfo<'_>,
    out: *mut vk::DescriptorSetLayoutSupport<'_>,
) {
    unsafe { (*out).supported = vk::TRUE };
}

// ---- pools and sets -------------------------------------------------------

pub struct DescriptorPool {
    mem: (u64, u64),
    bytes: u64,
    used: u64,
    sets: Vec<vk::DescriptorSet>,
    /// Whether `mem` is VRAM written through BAR1, and then the pool's
    /// mirror in the processor's own memory: what every write writes and
    /// every read reads - binding reads uniform buffer words back, and
    /// reading them across PCIe through write-combining would cost a
    /// microsecond a word - each write copied on into VRAM.
    vram: bool,
    mirror: Option<alloc::boxed::Box<[u8]>>,
}

pub struct DescriptorSet {
    /// Where the driver reads and writes the set: its pool's memory, or
    /// its mirror when the pool is VRAM.
    pub cpu: u64,
    pub gpu: u64,
    pub shape: Shape,
    /// The set's VRAM, as the processor writes it through BAR1, when its
    /// pool has a mirror; zero otherwise.
    pub card: u64,
}

impl DescriptorSet {
    /// Bytes `off..off + n` of the set carried from the mirror into VRAM -
    /// after every write; nothing to do without a mirror.
    pub fn sync(&self, off: u64, n: u64) {
        if self.card == 0 {
            return;
        }
        let mut b = 0;
        while b < n {
            unsafe {
                if (off + b) % 4 == 0 && b + 4 <= n {
                    let v = core::ptr::read_volatile((self.cpu + off + b) as *const u32);
                    core::ptr::write_volatile((self.card + off + b) as *mut u32, v);
                    b += 4;
                } else {
                    let v = core::ptr::read_volatile((self.cpu + off + b) as *const u8);
                    core::ptr::write_volatile((self.card + off + b) as *mut u8, v);
                    b += 1;
                }
            }
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCreateDescriptorPool(
    _d: vk::Device, info: *const vk::DescriptorPoolCreateInfo<'_>, _: *const Callbacks,
    out: *mut vk::DescriptorPool,
) -> vk::Result {
    let info = unsafe { &*info };
    let mut bytes = info.max_sets as u64 * SET_ALIGN as u64;
    for i in 0..info.pool_size_count as usize {
        let s = unsafe { *info.p_pool_sizes.add(i) };
        bytes += s.descriptor_count as u64 * element_bytes(s.ty) as u64;
        // Room for the padding a set's layout can put before its
        // bindings: up to 12 bytes before each 16-byte buffer element's
        // binding (at most one binding per descriptor), and up to 15
        // before and after each inline block (four a set,
        // maxDescriptorSetInlineUniformBlocks).
        if element_bytes(s.ty) == 16 {
            bytes += s.descriptor_count as u64 * 12;
        }
        if s.ty == vk::DescriptorType::INLINE_UNIFORM_BLOCK {
            bytes += info.max_sets as u64 * 4 * 32;
        }
    }
    let bytes = bytes.max(SET_ALIGN as u64);
    let Some((cpu, gpu, vram)) = crate::device::device_memory(bytes) else {
        return vk::Result::ERROR_OUT_OF_DEVICE_MEMORY;
    };
    let mirror = vram.then(|| alloc::vec![0u8; bytes as usize].into_boxed_slice());
    unsafe { *out = handle(DescriptorPool { mem: (cpu, gpu), bytes, used: 0, sets: Vec::new(), vram, mirror }) };
    vk::Result::SUCCESS
}

fn forget_sets(pool: &mut DescriptorPool) {
    for s in pool.sets.drain(..) {
        unsafe { release::<_, DescriptorSet>(s) };
    }
    pool.used = 0;
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkDestroyDescriptorPool(
    _d: vk::Device, p: vk::DescriptorPool, _: *const Callbacks,
) {
    unsafe {
        if let Some(pool) = object::<_, DescriptorPool>(p) {
            forget_sets(pool);
            crate::device::free_device_memory(pool.mem.0, pool.mem.1, pool.vram);
        }
        release::<_, DescriptorPool>(p);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkResetDescriptorPool(
    _d: vk::Device, p: vk::DescriptorPool, _f: vk::DescriptorPoolResetFlags,
) -> vk::Result {
    if let Some(pool) = unsafe { object::<_, DescriptorPool>(p) } {
        forget_sets(pool);
    }
    vk::Result::SUCCESS
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkAllocateDescriptorSets(
    _d: vk::Device, info: *const vk::DescriptorSetAllocateInfo<'_>, out: *mut vk::DescriptorSet,
) -> vk::Result {
    let info = unsafe { &*info };
    let Some(pool) = (unsafe { object::<_, DescriptorPool>(info.descriptor_pool) }) else {
        return vk::Result::ERROR_INITIALIZATION_FAILED;
    };
    for i in 0..info.descriptor_set_count as usize {
        let l = unsafe { *info.p_set_layouts.add(i) };
        let Some(layout) = (unsafe { object::<_, DescriptorSetLayout>(l) }) else {
            return vk::Result::ERROR_INITIALIZATION_FAILED;
        };
        let at = pool.used.next_multiple_of(SET_ALIGN as u64);
        let bytes = layout.shape.bytes as u64;
        if at + bytes > pool.bytes {
            return vk::Result::ERROR_OUT_OF_POOL_MEMORY;
        }
        pool.used = at + bytes;
        let (cpu, card) = match &pool.mirror {
            Some(m) => (m.as_ptr() as u64 + at, pool.mem.0 + at),
            None => (pool.mem.0 + at, 0),
        };
        let gpu = pool.mem.1 + at;
        for k in 0..bytes / 4 {
            unsafe { core::ptr::write_volatile((cpu as *mut u32).add(k as usize), 0) };
        }
        let made = DescriptorSet { cpu, gpu, shape: layout.shape.clone(), card };
        made.sync(0, bytes);
        let set = handle(made);
        pool.sets.push(set);
        unsafe { *out.add(i) = set };
    }
    vk::Result::SUCCESS
}

/// Sets go back to their pool only when it is reset: the pool's memory
/// is handed out in order.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkFreeDescriptorSets(
    _d: vk::Device, _p: vk::DescriptorPool, _count: u32, _sets: *const vk::DescriptorSet,
) -> vk::Result {
    vk::Result::SUCCESS
}

pub fn is_uniform_buffer(kind: vk::DescriptorType) -> bool {
    kind == vk::DescriptorType::UNIFORM_BUFFER || kind == vk::DescriptorType::UNIFORM_BUFFER_DYNAMIC
}

/// A uniform buffer element of a set: (card address, range).
pub fn uniform_buffer(set: &DescriptorSet, slot: &Slot, element: u32) -> (u64, u64) {
    let at = set.cpu + slot.offset as u64 + 16 * element as u64;
    let w = |i: usize| unsafe { core::ptr::read_volatile((at as *const u32).add(i)) };
    (w(0) as u64 | (w(1) as u64) << 32, w(2) as u64)
}

/// The word a texture element holds: for a combined image-sampler the
/// handle TEX takes, for an image its header index, for a sampler its
/// sampler index - the shader puts the last two together. A missing
/// view or sampler is the null descriptor's index.
fn texture_word(kind: vk::DescriptorType, info: &vk::DescriptorImageInfo) -> Option<u32> {
    let null = crate::image::NULL;
    let view = || unsafe { object::<_, ImageView>(info.image_view) }.map(|v| v.tic.unwrap_or(null));
    let sampler = || unsafe { object::<_, Sampler>(info.sampler) }.map(|s| s.tsc);
    match kind {
        vk::DescriptorType::SAMPLED_IMAGE => view(),
        // A view made without STORAGE use has no storage header: the
        // null one, which reads zeros and drops writes.
        vk::DescriptorType::STORAGE_IMAGE => {
            unsafe { object::<_, ImageView>(info.image_view) }.map(|v| v.storage.unwrap_or(null))
        }
        vk::DescriptorType::SAMPLER => sampler(),
        _ => Some(view().unwrap_or(null) | (sampler().unwrap_or(null) << 20)),
    }
}

/// One descriptor written: element `element` of `slot` in `set`, from
/// an image info, a buffer info or a texel buffer view as its kind takes.
unsafe fn write_one(set: &DescriptorSet, slot: &Slot, element: u32, kind: vk::DescriptorType,
                    image: *const vk::DescriptorImageInfo, buffer: *const vk::DescriptorBufferInfo,
                    texel: *const vk::BufferView) {
    if element >= slot.count {
        return;
    }
    if is_texel_buffer(kind) {
        // A null view (robustness 2) is the null descriptor.
        let Some(view) = (unsafe { texel.as_ref() }) else { return };
        let word = unsafe { object::<_, BufferView>(*view) }.map(|v| v.tic).unwrap_or(crate::image::NULL);
        let off = slot.offset as u64 + 4 * element as u64;
        unsafe { core::ptr::write_volatile((set.cpu + off) as *mut u32, word) };
        set.sync(off, 4);
        return;
    }
    if is_uniform_buffer(kind) || kind == vk::DescriptorType::STORAGE_BUFFER
        || kind == vk::DescriptorType::STORAGE_BUFFER_DYNAMIC
    {
        // Address and range; a null buffer (robustness 2) is zeros,
        // which binds nothing and reads zeros.
        let Some(info) = (unsafe { buffer.as_ref() }) else { return };
        let (va, range) = match unsafe { object::<_, Buffer>(info.buffer) } {
            Some(buf) => {
                let range = if info.range == vk::WHOLE_SIZE { buf.size - info.offset } else { info.range };
                (buf.gpu + info.offset, range)
            }
            None => (0, 0),
        };
        let off = slot.offset as u64 + 16 * element as u64;
        for (i, w) in [va as u32, (va >> 32) as u32, range.min(u32::MAX as u64) as u32, 0].iter().enumerate() {
            unsafe { core::ptr::write_volatile(((set.cpu + off) as *mut u32).add(i), *w) };
        }
        set.sync(off, 16);
        return;
    }
    if !is_texture_word(kind) {
        crate::once(crate::Once::InputAttachments, "vulkan: input attachments are not written - not done");
        return;
    }
    let Some(info) = (unsafe { image.as_ref() }) else { return };
    // A null view or sampler is the null descriptor, index 0.
    let word = texture_word(kind, info).unwrap_or(crate::image::NULL);
    let off = slot.offset as u64 + 4 * element as u64;
    unsafe { core::ptr::write_volatile((set.cpu + off) as *mut u32, word) };
    set.sync(off, 4);
}

/// Bytes of an inline uniform block written, from byte `at` of the
/// binding, as far as the binding goes.
unsafe fn write_inline(set: &DescriptorSet, slot: &Slot, at: u32, data: *const u8, n: u32) {
    if data.is_null() || at >= slot.count {
        return;
    }
    let n = n.min(slot.count - at);
    let off = slot.offset as u64 + at as u64;
    for b in 0..n as usize {
        unsafe { core::ptr::write_volatile((set.cpu + off + b as u64) as *mut u8, *data.add(b)) };
    }
    set.sync(off, n as u64);
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkUpdateDescriptorSets(
    _d: vk::Device, writes: u32, w: *const vk::WriteDescriptorSet<'_>,
    copies: u32, c: *const vk::CopyDescriptorSet<'_>,
) {
    for i in 0..writes as usize {
        let write = unsafe { &*w.add(i) };
        let Some(set) = (unsafe { object::<_, DescriptorSet>(write.dst_set) }) else { continue };
        let Some(slot) = set.shape.find(write.dst_binding).copied() else { continue };
        // An inline uniform block: the bytes chained in, at the byte the
        // array element names.
        if write.descriptor_type == vk::DescriptorType::INLINE_UNIFORM_BLOCK {
            let mut next = write.p_next as *const vk::BaseInStructure<'_>;
            while !next.is_null() {
                unsafe {
                    if (*next).s_type == vk::StructureType::WRITE_DESCRIPTOR_SET_INLINE_UNIFORM_BLOCK {
                        let b = &*(next as *const vk::WriteDescriptorSetInlineUniformBlock<'_>);
                        let n = b.data_size.min(write.descriptor_count);
                        write_inline(set, &slot, write.dst_array_element, b.p_data as *const u8, n);
                    }
                    next = (*next).p_next;
                }
            }
            continue;
        }
        for k in 0..write.descriptor_count as usize {
            let image = if write.p_image_info.is_null() { core::ptr::null() } else { unsafe { write.p_image_info.add(k) } };
            let buffer = if write.p_buffer_info.is_null() { core::ptr::null() } else { unsafe { write.p_buffer_info.add(k) } };
            let texel = if write.p_texel_buffer_view.is_null() {
                core::ptr::null()
            } else {
                unsafe { write.p_texel_buffer_view.add(k) }
            };
            unsafe {
                write_one(set, &slot, write.dst_array_element + k as u32, write.descriptor_type, image, buffer, texel)
            };
        }
    }
    for i in 0..copies as usize {
        let copy = unsafe { &*c.add(i) };
        let (Some(src), Some(dst)) = (unsafe { object::<_, DescriptorSet>(copy.src_set) },
                                      unsafe { object::<_, DescriptorSet>(copy.dst_set) }) else { continue };
        let (Some(s), Some(d)) = (src.shape.find(copy.src_binding).copied(),
                                  dst.shape.find(copy.dst_binding).copied()) else { continue };
        let size = element_bytes(s.kind) as u64;
        // Byte by byte: an inline block's elements are bytes.
        let from = src.cpu + s.offset as u64 + copy.src_array_element as u64 * size;
        let to = dst.cpu + d.offset as u64 + copy.dst_array_element as u64 * size;
        let room = |slot: &Slot, element: u32| (slot.count.saturating_sub(element) as u64) * size;
        let n = (copy.descriptor_count as u64 * size)
            .min(room(&s, copy.src_array_element)).min(room(&d, copy.dst_array_element));
        for b in 0..n {
            unsafe {
                let v = core::ptr::read_volatile((from + b) as *const u8);
                core::ptr::write_volatile((to + b) as *mut u8, v);
            }
        }
        dst.sync(d.offset as u64 + copy.dst_array_element as u64 * size, n);
    }
}

// ---- update templates -----------------------------------------------------

/// A template: where in the program's data each written range's
/// descriptors are, as the template's entries said.
pub struct UpdateTemplate {
    entries: Vec<vk::DescriptorUpdateTemplateEntry>,
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCreateDescriptorUpdateTemplate(
    _d: vk::Device, info: *const vk::DescriptorUpdateTemplateCreateInfo<'_>, _: *const Callbacks,
    out: *mut vk::DescriptorUpdateTemplate,
) -> vk::Result {
    let info = unsafe { &*info };
    if info.template_type != vk::DescriptorUpdateTemplateType::DESCRIPTOR_SET {
        log!("vulkan: a push-descriptor update template - push descriptors are not done");
        return vk::Result::ERROR_FEATURE_NOT_PRESENT;
    }
    let mut entries = Vec::new();
    for i in 0..info.descriptor_update_entry_count as usize {
        entries.push(unsafe { *info.p_descriptor_update_entries.add(i) });
    }
    unsafe { *out = handle(UpdateTemplate { entries }) };
    vk::Result::SUCCESS
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkDestroyDescriptorUpdateTemplate(
    _d: vk::Device, t: vk::DescriptorUpdateTemplate, _: *const Callbacks,
) {
    unsafe { release::<_, UpdateTemplate>(t) };
}

/// A set written from the program's data by a template: each entry's
/// descriptors at its offset and stride, an image info, a buffer info or
/// a VkBufferView each, as the kind takes - the same writes
/// vkUpdateDescriptorSets makes.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkUpdateDescriptorSetWithTemplate(
    _d: vk::Device, s: vk::DescriptorSet, t: vk::DescriptorUpdateTemplate, data: *const core::ffi::c_void,
) {
    let (Some(set), Some(template)) = (unsafe { object::<_, DescriptorSet>(s) },
                                       unsafe { object::<_, UpdateTemplate>(t) }) else { return };
    for e in &template.entries {
        let Some(slot) = set.shape.find(e.dst_binding).copied() else { continue };
        // An inline block's entry: its bytes, at the offset.
        if e.descriptor_type == vk::DescriptorType::INLINE_UNIFORM_BLOCK {
            let at = unsafe { (data as *const u8).add(e.offset) };
            unsafe { write_inline(set, &slot, e.dst_array_element, at, e.descriptor_count) };
            continue;
        }
        for k in 0..e.descriptor_count as usize {
            let at = unsafe { (data as *const u8).add(e.offset + k * e.stride) };
            unsafe {
                write_one(set, &slot, e.dst_array_element + k as u32, e.descriptor_type,
                          at as *const vk::DescriptorImageInfo, at as *const vk::DescriptorBufferInfo,
                          at as *const vk::BufferView);
            }
        }
    }
}
