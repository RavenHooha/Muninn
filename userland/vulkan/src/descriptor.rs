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
//! of its own. The other kinds have room set aside, sixteen bytes each,
//! for when the compiler reads them.

use crate::device::{card_memory, Buffer};
use crate::image::{ImageView, Sampler};
use crate::instance::Callbacks;
use crate::{handle, log, muninn_gpu, object, op, release};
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

/// Bytes one element of a kind takes in a set.
fn element_bytes(kind: vk::DescriptorType) -> u32 {
    if is_texture_word(kind) { 4 } else { 16 }
}

/// The kinds held as one word a shader reads to name a texture: a
/// combined image-sampler's handle, an image's header index, a
/// sampler's index.
pub fn is_texture_word(kind: vk::DescriptorType) -> bool {
    kind == vk::DescriptorType::COMBINED_IMAGE_SAMPLER
        || kind == vk::DescriptorType::SAMPLED_IMAGE
        || kind == vk::DescriptorType::SAMPLER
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
    let mut given: Vec<vk::DescriptorSetLayoutBinding<'_>> = (0..info.binding_count as usize)
        .map(|i| unsafe { *info.p_bindings.add(i) })
        .collect();
    given.sort_unstable_by_key(|b| b.binding);
    let mut slots = Vec::new();
    let mut at = 0u32;
    for b in given {
        let size = element_bytes(b.descriptor_type);
        at = at.next_multiple_of(size);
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
}

pub struct DescriptorSet {
    pub cpu: u64,
    pub gpu: u64,
    pub shape: Shape,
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
    }
    let bytes = bytes.max(SET_ALIGN as u64);
    let Some(mem) = card_memory(bytes) else { return vk::Result::ERROR_OUT_OF_DEVICE_MEMORY };
    unsafe { *out = handle(DescriptorPool { mem, bytes, used: 0, sets: Vec::new() }) };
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
            muninn_gpu(op::FREE, pool.mem.0, 0);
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
        let (cpu, gpu) = (pool.mem.0 + at, pool.mem.1 + at);
        for k in 0..bytes / 4 {
            unsafe { core::ptr::write_volatile((cpu as *mut u32).add(k as usize), 0) };
        }
        let set = handle(DescriptorSet { cpu, gpu, shape: layout.shape.clone() });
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
/// sampler index - the shader puts the last two together.
fn texture_word(kind: vk::DescriptorType, info: &vk::DescriptorImageInfo) -> Option<u32> {
    let view = || unsafe { object::<_, ImageView>(info.image_view) }.and_then(|v| v.tic);
    let sampler = || unsafe { object::<_, Sampler>(info.sampler) }.map(|s| s.tsc);
    match kind {
        vk::DescriptorType::SAMPLED_IMAGE => view(),
        vk::DescriptorType::SAMPLER => sampler(),
        _ => Some(view()? | (sampler()? << 20)),
    }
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
        if is_uniform_buffer(write.descriptor_type) {
            for k in 0..write.descriptor_count {
                let element = write.dst_array_element + k;
                if element >= slot.count {
                    break;
                }
                let info = unsafe { &*write.p_buffer_info.add(k as usize) };
                let Some(buf) = (unsafe { object::<_, Buffer>(info.buffer) }) else { continue };
                let range = if info.range == vk::WHOLE_SIZE { buf.size - info.offset } else { info.range };
                let va = buf.gpu + info.offset;
                let at = set.cpu + slot.offset as u64 + 16 * element as u64;
                for (i, w) in [va as u32, (va >> 32) as u32, range.min(u32::MAX as u64) as u32, 0].iter().enumerate() {
                    unsafe { core::ptr::write_volatile((at as *mut u32).add(i), *w) };
                }
            }
            continue;
        }
        if !is_texture_word(write.descriptor_type) {
            log!("vulkan: descriptors of type {} are not written yet", write.descriptor_type.as_raw());
            continue;
        }
        for k in 0..write.descriptor_count {
            let element = write.dst_array_element + k;
            if element >= slot.count {
                break;
            }
            let info = unsafe { &*write.p_image_info.add(k as usize) };
            let Some(word) = texture_word(write.descriptor_type, info) else {
                log!("vulkan: a texture descriptor whose view cannot be sampled, or no sampler");
                continue;
            };
            let at = set.cpu + slot.offset as u64 + 4 * element as u64;
            unsafe { core::ptr::write_volatile(at as *mut u32, word) };
        }
    }
    for i in 0..copies as usize {
        let copy = unsafe { &*c.add(i) };
        let (Some(src), Some(dst)) = (unsafe { object::<_, DescriptorSet>(copy.src_set) },
                                      unsafe { object::<_, DescriptorSet>(copy.dst_set) }) else { continue };
        let (Some(s), Some(d)) = (src.shape.find(copy.src_binding).copied(),
                                  dst.shape.find(copy.dst_binding).copied()) else { continue };
        let size = element_bytes(s.kind) as u64;
        for k in 0..copy.descriptor_count as u64 {
            let from = src.cpu + s.offset as u64 + (copy.src_array_element as u64 + k) * size;
            let to = dst.cpu + d.offset as u64 + (copy.dst_array_element as u64 + k) * size;
            for b in 0..size / 4 {
                unsafe {
                    let v = core::ptr::read_volatile((from as *const u32).add(b as usize));
                    core::ptr::write_volatile((to as *mut u32).add(b as usize), v);
                }
            }
        }
    }
}
