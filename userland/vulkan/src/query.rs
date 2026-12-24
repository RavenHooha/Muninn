//! Events and query pools: words in card memory that the card writes in
//! stream order and the processor reads - or, for an event, writes too.
//!
//! **An event** is one word: VK_EVENT_SET (3) or VK_EVENT_RESET (4), the
//! VkResult values themselves, as NVK keeps them, so the host's status is
//! the word read. The host sets and resets it by writing the word; the
//! card sets and resets it with a 3D-engine release placed in the stream
//! (`cmd::set_event`) at the pipeline location the stage mask names, and
//! waits for it with a host-semaphore acquire - the channel's method
//! processor stops at that word until the memory holds SET, which is a
//! wait on the card itself, for a set made by the card or the host. The
//! memory is system memory both sides see coherently (the one memory
//! type is HOST_COHERENT), so a status read after the card's release has
//! landed sees it.
//!
//! **A query pool** is `stride` bytes a query:
//!
//! - bytes 0-31: the availability block. Word 0 is non-zero once the
//!   query's result has landed; bytes 16-23 are always zero. The two
//!   64-bit halves 16 bytes apart are what the copy engine's render
//!   enable compares (RENDER_IF_NOT_EQUAL), so a copy of a result can be
//!   made only for an available query (see `cmd::copy_query_results`) -
//!   the layout NVK uses for its condition (`nvk_cmd_begin_cond_render_
//!   copy_engine`: "the u64s are not packed together").
//! - from byte 32, for occlusion and statistics: a 16-byte report each -
//!   the 64-bit count, then the GPU's timestamp. Statistics are in
//!   Vulkan's bit order; compute invocations, which the 3D engine has no
//!   counter for, last, kept by the driver with host-semaphore adds.
//! - a timestamp query is the four-word release itself at byte 0: its
//!   payload (1) is the availability word and its second 64-bit half the
//!   time, as NVK's packed layout reads it.
//!
//! Every query starts unavailable with every result zero, and a reset -
//! by the host (`vkResetQueryPool`) or in stream order
//! (`vkCmdResetQueryPool`) - puts it back there: a partial result is
//! then zero or the final one, as Vulkan asks.

use crate::device::{card_memory, device, wait_lost};
use crate::instance::Callbacks;
use crate::{handle, known_lost, log, muninn_gpu, object, op, release};
use alloc::vec::Vec;
use ash::vk;
use core::ffi::c_void;

// ---- events ----------------------------------------------------------------

/// Card memory for events: 4 KiB pages of 16-byte slots, taken and given
/// back under the device's lock.
#[derive(Default)]
pub struct Slab {
    pages: Vec<(u64, u64)>,
    free: Vec<(u64, u64)>,
}

impl Slab {
    const SLOT: u64 = 16;
    const PAGE: u64 = 4096;

    fn take(&mut self) -> Option<(u64, u64)> {
        if self.free.is_empty() {
            let (cpu, gpu) = card_memory(Self::PAGE)?;
            self.pages.push((cpu, gpu));
            for k in (0..Self::PAGE / Self::SLOT).rev() {
                self.free.push((cpu + k * Self::SLOT, gpu + k * Self::SLOT));
            }
        }
        self.free.pop()
    }

    fn give(&mut self, slot: (u64, u64)) {
        self.free.push(slot);
    }
}

impl Drop for Slab {
    fn drop(&mut self) {
        for (cpu, _) in self.pages.drain(..) {
            unsafe { muninn_gpu(op::FREE, cpu, 0) };
        }
    }
}

pub struct Event {
    /// The word, in both views.
    pub cpu: u64,
    pub gpu: u64,
    device: *mut crate::device::Device,
}

pub const EVENT_SET: u32 = vk::Result::EVENT_SET.as_raw() as u32;
pub const EVENT_RESET: u32 = vk::Result::EVENT_RESET.as_raw() as u32;

impl Event {
    fn read(&self) -> u32 {
        let v = unsafe { core::ptr::read_volatile(self.cpu as *const u32) };
        core::sync::atomic::fence(core::sync::atomic::Ordering::Acquire);
        v
    }

    fn write(&self, v: u32) {
        core::sync::atomic::fence(core::sync::atomic::Ordering::Release);
        unsafe { core::ptr::write_volatile(self.cpu as *mut u32, v) };
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
    }
}

/// An event, reset. VK_EVENT_CREATE_DEVICE_ONLY_BIT changes nothing:
/// such an event is never touched by the host, and the card's set, reset
/// and wait are the same words either way.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCreateEvent(
    d: vk::Device, _info: *const vk::EventCreateInfo<'_>, _: *const Callbacks, out: *mut vk::Event,
) -> vk::Result {
    let Some(dev) = (unsafe { device(d) }) else { return vk::Result::ERROR_DEVICE_LOST };
    let slot = {
        let _held = dev.lock.hold();
        dev.events.take()
    };
    let Some((cpu, gpu)) = slot else { return vk::Result::ERROR_OUT_OF_DEVICE_MEMORY };
    let event = Event { cpu, gpu, device: dev };
    event.write(EVENT_RESET);
    unsafe { *out = handle(event) };
    vk::Result::SUCCESS
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkDestroyEvent(_d: vk::Device, e: vk::Event, _: *const Callbacks) {
    unsafe {
        if let Some(event) = object::<_, Event>(e) {
            if let Some(dev) = event.device.as_mut() {
                let _held = dev.lock.hold();
                dev.events.give((event.cpu, event.gpu));
            }
            release::<_, Event>(e);
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkGetEventStatus(_d: vk::Device, e: vk::Event) -> vk::Result {
    match unsafe { object::<_, Event>(e) } {
        _ if known_lost() => vk::Result::ERROR_DEVICE_LOST,
        Some(event) if event.read() == EVENT_SET => vk::Result::EVENT_SET,
        Some(_) => vk::Result::EVENT_RESET,
        None => vk::Result::ERROR_DEVICE_LOST,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkSetEvent(_d: vk::Device, e: vk::Event) -> vk::Result {
    match unsafe { object::<_, Event>(e) } {
        Some(event) => {
            event.write(EVENT_SET);
            vk::Result::SUCCESS
        }
        None => vk::Result::ERROR_DEVICE_LOST,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkResetEvent(_d: vk::Device, e: vk::Event) -> vk::Result {
    match unsafe { object::<_, Event>(e) } {
        Some(event) => {
            event.write(EVENT_RESET);
            vk::Result::SUCCESS
        }
        None => vk::Result::ERROR_DEVICE_LOST,
    }
}

// ---- query pools -------------------------------------------------------------

/// The pipeline statistic counted by the driver rather than the 3D
/// engine: compute shader invocations, Vulkan's bit 10.
pub const COMPUTE_INVOCATIONS: u32 = 1 << 10;
/// Every statistic the driver keeps: Vulkan's bits 0 to 10.
pub const STATISTICS: u32 = (1 << 11) - 1;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum QueryType {
    Occlusion,
    Timestamp,
    /// The VkQueryPipelineStatisticFlags asked for (bits 0 to 10).
    Statistics(u32),
}

pub struct QueryPool {
    pub ty: QueryType,
    pub count: u32,
    pub stride: u64,
    pub cpu: u64,
    pub gpu: u64,
    given: u64,
}

/// Where a query's results are: the availability block at 0, reports at
/// 32 (a timestamp's at 8, inside its own release).
pub const REPORTS_AT: u64 = 32;

impl QueryPool {
    /// How many 64-bit results a query has.
    pub fn results(&self) -> u32 {
        match self.ty {
            QueryType::Occlusion | QueryType::Timestamp => 1,
            QueryType::Statistics(bits) => bits.count_ones(),
        }
    }

    /// Byte offset of result `k` inside a query.
    pub fn result_at(&self, k: u32) -> u64 {
        match self.ty {
            QueryType::Timestamp => 8,
            _ => REPORTS_AT + 16 * k as u64,
        }
    }

    /// Query `q`'s first byte, card side.
    pub fn gpu_of(&self, q: u32) -> u64 {
        self.gpu + q as u64 * self.stride
    }

    fn cpu_of(&self, q: u32) -> u64 {
        self.cpu + q as u64 * self.stride
    }

    pub fn available(&self, q: u32) -> bool {
        let v = unsafe { core::ptr::read_volatile(self.cpu_of(q) as *const u32) };
        core::sync::atomic::fence(core::sync::atomic::Ordering::Acquire);
        v != 0
    }

    fn result(&self, q: u32, k: u32) -> u64 {
        unsafe { core::ptr::read_volatile((self.cpu_of(q) + self.result_at(k)) as *const u64) }
    }

    /// Queries back to unavailable with zero results, from the host.
    fn reset(&self, first: u32, count: u32) {
        let first = first.min(self.count);
        let count = count.min(self.count - first);
        for q in first..first + count {
            let at = self.cpu_of(q);
            for k in 0..self.stride / 8 {
                unsafe { core::ptr::write_volatile((at + 8 * k) as *mut u64, 0) };
            }
        }
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
    }

    /// The statistic counted by the driver, if the pool asks for it: its
    /// result's index.
    pub fn compute_invocations(&self) -> Option<u32> {
        match self.ty {
            QueryType::Statistics(bits) if bits & COMPUTE_INVOCATIONS != 0 => {
                Some((bits & (COMPUTE_INVOCATIONS - 1)).count_ones())
            }
            _ => None,
        }
    }
}

/// A pool of occlusion, timestamp or pipeline-statistics queries. Other
/// types - transform feedback, primitives generated, performance - name
/// extensions the driver does not offer and are refused, said in the
/// log. Pipeline statistics are counted (the 3D engine's counters, and
/// the driver's own count of compute invocations) though the feature is
/// not advertised: DXVK makes such a pool for Direct3D's
/// PIPELINE_STATISTICS query whatever the feature says, and a pool it
/// could not make would be a crash there. What is not counted is said in
/// the log when it happens (`cmd`).
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCreateQueryPool(
    _d: vk::Device, info: *const vk::QueryPoolCreateInfo<'_>, _: *const Callbacks, out: *mut vk::QueryPool,
) -> vk::Result {
    let info = unsafe { &*info };
    let ty = match info.query_type {
        vk::QueryType::OCCLUSION => QueryType::Occlusion,
        vk::QueryType::TIMESTAMP => QueryType::Timestamp,
        vk::QueryType::PIPELINE_STATISTICS => {
            let bits = info.pipeline_statistics.as_raw() & STATISTICS;
            if bits != info.pipeline_statistics.as_raw() {
                log!("vulkan: a pipeline statistics pool asking for {:#x} - bits past compute invocations \
                      are not counted", info.pipeline_statistics.as_raw());
            }
            QueryType::Statistics(bits)
        }
        other => {
            log!("vulkan: a query pool of type {} - not a query this driver offers", other.as_raw());
            return vk::Result::ERROR_FEATURE_NOT_PRESENT;
        }
    };
    let reports = match ty {
        QueryType::Occlusion => 1,
        QueryType::Timestamp => 0,
        QueryType::Statistics(bits) => bits.count_ones() as u64,
    };
    let stride = REPORTS_AT + 16 * reports;
    let bytes = (stride * info.query_count.max(1) as u64).next_multiple_of(4096);
    let Some((cpu, gpu)) = card_memory(bytes) else { return vk::Result::ERROR_OUT_OF_DEVICE_MEMORY };
    let pool = QueryPool { ty, count: info.query_count, stride, cpu, gpu, given: cpu };
    pool.reset(0, pool.count);
    unsafe { *out = handle(pool) };
    vk::Result::SUCCESS
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkDestroyQueryPool(_d: vk::Device, p: vk::QueryPool, _: *const Callbacks) {
    unsafe {
        if let Some(pool) = object::<_, QueryPool>(p) {
            muninn_gpu(op::FREE, pool.given, 0);
            release::<_, QueryPool>(p);
        }
    }
}

/// Host query reset (Vulkan 1.2's hostQueryReset): DXVK's only reset,
/// made as it records the command that uses the query - which Vulkan
/// allows only when no submitted work still uses it.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkResetQueryPool(_d: vk::Device, p: vk::QueryPool, first: u32, count: u32) {
    if let Some(pool) = unsafe { object::<_, QueryPool>(p) } {
        pool.reset(first, count);
    }
}

/// Results to the host. Without WAIT a query not yet available is
/// NOT_READY and its results are not written, unless PARTIAL asks for
/// them (zero, or the final value - see the top); with WAIT each is
/// waited for, the device's loss ending the wait - and two seconds, as
/// NVK bounds it, ending it as a loss too, since a query that is not
/// available by then was never going to be. WITH_AVAILABILITY puts 0 or
/// 1 after each query's results. 64_BIT picks the width; 32-bit results
/// keep the low half.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkGetQueryPoolResults(
    _d: vk::Device, p: vk::QueryPool, first: u32, count: u32, size: usize, data: *mut c_void, stride: u64,
    flags: vk::QueryResultFlags,
) -> vk::Result {
    use vk::QueryResultFlags as F;
    let Some(pool) = (unsafe { object::<_, QueryPool>(p) }) else { return vk::Result::ERROR_DEVICE_LOST };
    if known_lost() {
        return vk::Result::ERROR_DEVICE_LOST;
    }
    let wide = flags.contains(F::TYPE_64);
    let with_availability = flags.contains(F::WITH_AVAILABILITY);
    let mut result = vk::Result::SUCCESS;
    for i in 0..count.min(pool.count.saturating_sub(first)) {
        let q = first + i;
        let mut available = pool.available(q);
        if !available && flags.contains(F::WAIT) {
            match wait_lost(2000, || pool.available(q)) {
                Some(true) => available = true,
                _ => return vk::Result::ERROR_DEVICE_LOST,
            }
        }
        if !available {
            result = vk::Result::NOT_READY;
        }
        let base = i as u64 * stride;
        let n = pool.results();
        let put = |k: u32, v: u64| {
            let at = base + k as u64 * if wide { 8 } else { 4 };
            if at + if wide { 8 } else { 4 } > size as u64 {
                return;
            }
            unsafe {
                if wide {
                    ((data as *mut u8).add(at as usize) as *mut u64).write_unaligned(v);
                } else {
                    ((data as *mut u8).add(at as usize) as *mut u32).write_unaligned(v as u32);
                }
            }
        };
        if available || flags.contains(F::PARTIAL) {
            for k in 0..n {
                put(k, pool.result(q, k));
            }
        }
        if with_availability {
            put(n, available as u64);
        }
    }
    result
}
