//! The device: a channel of the program's own with the 3D engine on it.
//! Memory, buffers, the one queue, its submissions and their fences.

use crate::image::{Pool, POOL_ENTRIES};
use crate::instance::Callbacks;
use crate::{handle, log, muninn_gpu, object, op, release, REFUSED};
use alloc::vec::Vec;
use ash::vk;
use core::ffi::c_void;

/// Pushbuffer slots a submission's words are copied into: the card
/// reads them from there. A slot is reused only once its fence has
/// passed.
const SLOTS: usize = 8;
const SLOT_BYTES: u64 = 64 * 1024;
/// Card memory for shader code, bump-allocated by pipelines.
const CODE_BYTES: u64 = 256 * 1024;

pub struct Device {
    /// SET_OBJECT's values for the 3D engine and the copy engine; the
    /// copy engine's is for transfers, which come next.
    pub gr: u32,
    pub ce: u32,
    /// A page of the driver's own: zeros the vertex stream substitute
    /// reads (0x000), and the words draws and clears release (0x100).
    pub scratch: (u64, u64),
    ring: (u64, u64),
    ring_fences: [u32; SLOTS],
    next_slot: usize,
    pub code: (u64, u64),
    pub code_used: u64,
    /// The texture header and sampler pools every draw names.
    pub tic: Pool,
    pub tsc: Pool,
    pub queue: Queue,
    /// The last fence any submission was given.
    pub last: u32,
}

pub struct Queue {
    pub device: *mut Device,
}

pub const ZERO_AT: u64 = 0x000;
pub const REPORT_AT: u64 = 0x100;
/// The word a copy releases when done, and the queue waits for before
/// what follows: see `cmd::copy`.
pub const COPY_AT: u64 = 0x200;
/// The push constants' 256 bytes: constant buffer slot 0.
pub const PUSH_AT: u64 = 0x400;

/// Memory both sides see: (program address, card address).
pub(crate) fn card_memory(bytes: u64) -> Option<(u64, u64)> {
    let mut out = [0u64; 2];
    if unsafe { muninn_gpu(op::MEMORY, bytes, out.as_mut_ptr() as u64) } == REFUSED {
        return None;
    }
    Some((out[0], out[1]))
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCreateDevice(
    _p: vk::PhysicalDevice, info: *const vk::DeviceCreateInfo<'_>, _: *const Callbacks,
    out: *mut vk::Device,
) -> vk::Result {
    if info.is_null() || out.is_null() {
        return vk::Result::ERROR_INITIALIZATION_FAILED;
    }
    if unsafe { muninn_gpu(op::OPEN, 0, 0) } == REFUSED {
        log!("vulkan: the kernel would not open a channel - no card, or no desktop on it");
        return vk::Result::ERROR_INITIALIZATION_FAILED;
    }
    let mut ids = [0u32; 2];
    if unsafe { muninn_gpu(op::INFO, ids.as_mut_ptr() as u64, 0) } == REFUSED {
        return vk::Result::ERROR_INITIALIZATION_FAILED;
    }
    let pool = POOL_ENTRIES as u64 * 32;
    let (Some(scratch), Some(ring), Some(code), Some(tic), Some(tsc)) =
        (card_memory(4096), card_memory(SLOTS as u64 * SLOT_BYTES), card_memory(CODE_BYTES),
         card_memory(pool), card_memory(pool))
    else {
        return vk::Result::ERROR_OUT_OF_DEVICE_MEMORY;
    };
    let device = alloc::boxed::Box::into_raw(alloc::boxed::Box::new(Device {
        gr: ids[0], ce: ids[1], scratch, ring, ring_fences: [0; SLOTS], next_slot: 0,
        code, code_used: 0, tic: Pool::new(tic), tsc: Pool::new(tsc),
        queue: Queue { device: core::ptr::null_mut() }, last: 0,
    }));
    unsafe {
        (*device).queue.device = device;
        *out = vk::Handle::from_raw(device as u64);
    }
    log!("vulkan: a device - a channel with the 3D engine (SET_OBJECT {:#x})", ids[0]);
    vk::Result::SUCCESS
}

pub(crate) unsafe fn device<'a>(d: vk::Device) -> Option<&'a mut Device> {
    unsafe { object::<_, Device>(d) }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkDestroyDevice(d: vk::Device, _: *const Callbacks) {
    unsafe {
        if device(d).is_some() {
            muninn_gpu(op::CLOSE, 0, 0);
            release::<_, Device>(d);
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkGetDeviceQueue(
    d: vk::Device, _family: u32, _index: u32, out: *mut vk::Queue,
) {
    unsafe {
        if let Some(dev) = device(d) {
            *out = vk::Handle::from_raw(&mut dev.queue as *mut Queue as u64);
        }
    }
}

/// Wait for a fence number: the kernel's wait, in slices, as long as
/// the caller allows. True when it was reached.
pub(crate) fn wait_for(seq: u32, timeout_ns: u64) -> bool {
    if seq == 0 {
        return true;
    }
    let mut left_ms = if timeout_ns == u64::MAX { u64::MAX } else { timeout_ns / 1_000_000 };
    loop {
        let slice = left_ms.min(1000);
        if unsafe { muninn_gpu(op::WAIT, seq as u64, slice) } != REFUSED {
            return true;
        }
        if left_ms == u64::MAX {
            continue;
        }
        left_ms -= slice;
        if left_ms == 0 {
            return false;
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkDeviceWaitIdle(d: vk::Device) -> vk::Result {
    match unsafe { device(d) } {
        Some(dev) if wait_for(dev.last, u64::MAX) => vk::Result::SUCCESS,
        _ => vk::Result::ERROR_DEVICE_LOST,
    }
}

pub(crate) unsafe fn queue_device<'a>(q: vk::Queue) -> Option<&'a mut Device> {
    unsafe {
        let queue = object::<_, Queue>(q)?;
        queue.device.as_mut()
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkQueueWaitIdle(q: vk::Queue) -> vk::Result {
    match unsafe { queue_device(q) } {
        Some(dev) if wait_for(dev.last, u64::MAX) => vk::Result::SUCCESS,
        _ => vk::Result::ERROR_DEVICE_LOST,
    }
}

// ---- memory and buffers -----------------------------------------------

pub struct Memory {
    pub cpu: u64,
    pub gpu: u64,
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkAllocateMemory(
    _d: vk::Device, info: *const vk::MemoryAllocateInfo<'_>, _: *const Callbacks,
    out: *mut vk::DeviceMemory,
) -> vk::Result {
    let size = unsafe { (*info).allocation_size };
    match card_memory(size) {
        Some((cpu, gpu)) => {
            unsafe { *out = handle(Memory { cpu, gpu }) };
            vk::Result::SUCCESS
        }
        None => vk::Result::ERROR_OUT_OF_DEVICE_MEMORY,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkFreeMemory(_d: vk::Device, m: vk::DeviceMemory, _: *const Callbacks) {
    unsafe {
        if let Some(mem) = object::<_, Memory>(m) {
            muninn_gpu(op::FREE, mem.cpu, 0);
            release::<_, Memory>(m);
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkMapMemory(
    _d: vk::Device, m: vk::DeviceMemory, offset: u64, _size: u64, _flags: vk::MemoryMapFlags,
    out: *mut *mut c_void,
) -> vk::Result {
    unsafe {
        match object::<_, Memory>(m) {
            Some(mem) => {
                *out = (mem.cpu + offset) as *mut c_void;
                vk::Result::SUCCESS
            }
            None => vk::Result::ERROR_MEMORY_MAP_FAILED,
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkUnmapMemory(_d: vk::Device, _m: vk::DeviceMemory) {}

/// The memory is coherent: nothing to flush, nothing to invalidate.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkFlushMappedMemoryRanges(
    _d: vk::Device, _n: u32, _r: *const vk::MappedMemoryRange<'_>,
) -> vk::Result {
    vk::Result::SUCCESS
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkInvalidateMappedMemoryRanges(
    _d: vk::Device, _n: u32, _r: *const vk::MappedMemoryRange<'_>,
) -> vk::Result {
    vk::Result::SUCCESS
}

pub struct Buffer {
    pub size: u64,
    pub gpu: u64,
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCreateBuffer(
    _d: vk::Device, info: *const vk::BufferCreateInfo<'_>, _: *const Callbacks,
    out: *mut vk::Buffer,
) -> vk::Result {
    unsafe { *out = handle(Buffer { size: (*info).size, gpu: 0 }) };
    vk::Result::SUCCESS
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkDestroyBuffer(_d: vk::Device, b: vk::Buffer, _: *const Callbacks) {
    unsafe { release::<_, Buffer>(b) };
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkGetBufferMemoryRequirements(
    _d: vk::Device, b: vk::Buffer, out: *mut vk::MemoryRequirements,
) {
    unsafe {
        let size = object::<_, Buffer>(b).map(|b| b.size).unwrap_or(0);
        *out = vk::MemoryRequirements {
            size: size.next_multiple_of(256),
            alignment: 256,
            memory_type_bits: 1,
        };
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkBindBufferMemory(
    _d: vk::Device, b: vk::Buffer, m: vk::DeviceMemory, offset: u64,
) -> vk::Result {
    unsafe {
        match (object::<_, Buffer>(b), object::<_, Memory>(m)) {
            (Some(buf), Some(mem)) => {
                buf.gpu = mem.gpu + offset;
                vk::Result::SUCCESS
            }
            _ => vk::Result::ERROR_INITIALIZATION_FAILED,
        }
    }
}

// ---- fences and semaphores --------------------------------------------

/// A fence is a fence number the queue's submission was given; zero is
/// signalled with nothing pending, `UNSIGNALED` reset and not yet
/// submitted with.
pub struct Fence {
    pub seq: u32,
}
pub const UNSIGNALED: u32 = u32::MAX;

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCreateFence(
    _d: vk::Device, info: *const vk::FenceCreateInfo<'_>, _: *const Callbacks,
    out: *mut vk::Fence,
) -> vk::Result {
    let signalled = unsafe { (*info).flags.contains(vk::FenceCreateFlags::SIGNALED) };
    unsafe { *out = handle(Fence { seq: if signalled { 0 } else { UNSIGNALED } }) };
    vk::Result::SUCCESS
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkDestroyFence(_d: vk::Device, f: vk::Fence, _: *const Callbacks) {
    unsafe { release::<_, Fence>(f) };
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkWaitForFences(
    _d: vk::Device, count: u32, fences: *const vk::Fence, _all: vk::Bool32, timeout: u64,
) -> vk::Result {
    for i in 0..count as usize {
        let f = unsafe { *fences.add(i) };
        let Some(fence) = (unsafe { object::<_, Fence>(f) }) else { continue };
        if fence.seq == UNSIGNALED {
            // Reset and never submitted: nothing will signal it.
            return vk::Result::TIMEOUT;
        }
        if !wait_for(fence.seq, timeout) {
            return vk::Result::TIMEOUT;
        }
        fence.seq = 0;
    }
    vk::Result::SUCCESS
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkResetFences(_d: vk::Device, count: u32, fences: *const vk::Fence) -> vk::Result {
    for i in 0..count as usize {
        if let Some(fence) = unsafe { object::<_, Fence>(*fences.add(i)) } {
            fence.seq = UNSIGNALED;
        }
    }
    vk::Result::SUCCESS
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkGetFenceStatus(_d: vk::Device, f: vk::Fence) -> vk::Result {
    match unsafe { object::<_, Fence>(f) } {
        Some(fence) if fence.seq == UNSIGNALED => vk::Result::NOT_READY,
        Some(fence) if wait_for(fence.seq, 0) => vk::Result::SUCCESS,
        Some(_) => vk::Result::NOT_READY,
        None => vk::Result::ERROR_DEVICE_LOST,
    }
}

/// Semaphores order work between queues and the swapchain. There is one
/// queue, which runs in order, and acquire and present wait in the
/// kernel - so a semaphore here has nothing to carry yet.
pub struct Semaphore;

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCreateSemaphore(
    _d: vk::Device, _info: *const vk::SemaphoreCreateInfo<'_>, _: *const Callbacks,
    out: *mut vk::Semaphore,
) -> vk::Result {
    unsafe { *out = handle(Semaphore) };
    vk::Result::SUCCESS
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkDestroySemaphore(_d: vk::Device, s: vk::Semaphore, _: *const Callbacks) {
    unsafe { release::<_, Semaphore>(s) };
}

// ---- submission ---------------------------------------------------------

/// Words onto the card: copied into a pushbuffer slot it can read, then
/// submitted. The fence number comes back.
pub(crate) fn submit_words(dev: &mut Device, words: &[u32]) -> Option<u32> {
    if words.len() as u64 * 4 > SLOT_BYTES {
        log!("vulkan: a submission of {} words is larger than a slot", words.len());
        return None;
    }
    let slot = dev.next_slot;
    dev.next_slot = (slot + 1) % SLOTS;
    if !wait_for(dev.ring_fences[slot], u64::MAX) {
        return None;
    }
    let (cpu, gpu) = (dev.ring.0 + slot as u64 * SLOT_BYTES, dev.ring.1 + slot as u64 * SLOT_BYTES);
    for (i, w) in words.iter().enumerate() {
        unsafe { core::ptr::write_volatile((cpu as *mut u32).add(i), *w) };
    }
    let at = if words.is_empty() { 0 } else { gpu };
    let seq = unsafe { muninn_gpu(op::SUBMIT, at, words.len() as u64) };
    if seq == REFUSED {
        return None;
    }
    dev.ring_fences[slot] = seq as u32;
    dev.last = seq as u32;
    Some(seq as u32)
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkQueueSubmit(
    q: vk::Queue, count: u32, submits: *const vk::SubmitInfo<'_>, fence: vk::Fence,
) -> vk::Result {
    let Some(dev) = (unsafe { queue_device(q) }) else { return vk::Result::ERROR_DEVICE_LOST };
    // What the program wrote into memory before submitting is what the
    // card reads: a submission begins with the 3D engine's texture and
    // constant caches dropped.
    let mut words: Vec<u32> = nvpush::gpfifo::draw::invalidate_caches_no_wfi(dev.gr).to_vec();
    for i in 0..count as usize {
        let s = unsafe { &*submits.add(i) };
        for j in 0..s.command_buffer_count as usize {
            let cb = unsafe { *s.p_command_buffers.add(j) };
            if let Some(b) = unsafe { object::<_, crate::cmd::CommandBuffer>(cb) } {
                words.extend_from_slice(&b.words);
            }
        }
    }
    let Some(seq) = submit_words(dev, &words) else { return vk::Result::ERROR_DEVICE_LOST };
    if let Some(f) = unsafe { object::<_, Fence>(fence) } {
        f.seq = seq;
    }
    vk::Result::SUCCESS
}
