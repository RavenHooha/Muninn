//! The device: a channel of the program's own with the 3D engine on it.
//! Memory, buffers, the one queue, its submissions and their fences.

use crate::image::{Pool, POOL_ENTRIES, SAMPLER_ENTRIES};
use crate::instance::Callbacks;
use crate::{handle, known_lost, log, lost, muninn_gpu, object, op, release, Lock, REFUSED};
use alloc::vec::Vec;
use ash::vk;
use core::ffi::c_void;
use core::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// Pushbuffer slots a submission's words are copied into: the card
/// reads them from there. A slot is reused only once its fence has
/// passed; a submission larger than a slot takes several, cut between
/// recorded commands.
const SLOTS: usize = 8;
const SLOT_BYTES: u64 = 256 * 1024;
/// Card memory for shader code, a chunk at a time, bump-allocated by
/// pipelines; a full chunk is followed by another.
const CODE_BYTES: u64 = 1024 * 1024;

pub struct Device {
    /// SET_OBJECT's values for the 3D engine and the copy engine; the
    /// copy engine's is for transfers, which come next.
    pub gr: u32,
    pub ce: u32,
    /// Compute's (AMPERE_COMPUTE_B on the same context); zero from a
    /// kernel that makes none.
    pub compute: u32,
    /// A page of the driver's own: zeros the vertex stream substitute
    /// reads (0x000), and the words clears release (0x100) - draws too,
    /// at 0x110, only with MUNINN_VK_STATE=full. Nothing reads either.
    pub scratch: (u64, u64),
    ring: (u64, u64),
    ring_fences: [u32; SLOTS],
    next_slot: usize,
    /// The chunk shader code is placed in now, and how much of it is used.
    code: (u64, u64),
    code_used: u64,
    /// The texture header and sampler pools every draw names.
    pub tic: Pool,
    pub tsc: Pool,
    /// Held while the code chunk or the pools change: DXVK makes
    /// pipelines, views and samplers on several threads at once.
    pub lock: Lock,
    pub queue: Queue,
    /// The last fence any submission was given.
    pub last: u32,
    /// How command buffers record the 3D engine's state.
    pub state: State,
    /// Draws recorded, the words their draw commands took, and words a
    /// skipped state group would have sent (check mode: always zero
    /// unless a rule is wrong). Said when the device goes.
    pub draws: AtomicU64,
    pub draw_words: AtomicU64,
    pub violations: AtomicU64,
    /// Card memory events live in, under `lock`.
    pub events: crate::query::Slab,
    /// The shared memory check's record buffer (shared_check.rs):
    /// (program address, card address), zeros for none - this device's
    /// compute shaders are then compiled without the check.
    pub shared_check: (u64, u64),
    /// The card's clock, measured now and then (clock.rs).
    pub clock: crate::clock::Probe,
    /// The driver's own shaders for a resolve, once one is asked for
    /// (cmd's `resolve`); set under `lock`.
    pub resolve: crate::cmd::ResolvePrograms,
}

/// `MUNINN_VK_STATE`: how draws send the 3D engine's state.
#[derive(Clone, Copy, PartialEq)]
pub enum State {
    /// Through nvpush's shadow: only what changed (the default).
    Shadow,
    /// Every draw sends everything, as before the shadow - the
    /// reference to compare a frame against on the card.
    Full,
    /// The shadow, with every skipped group recomputed and any word it
    /// would have sent counted: the self-check.
    Check,
}

impl State {
    fn from_environment() -> State {
        let mut buf = [0u8; 16];
        let n = unsafe { GetEnvironmentVariableA(c"MUNINN_VK_STATE".as_ptr() as *const u8, buf.as_mut_ptr(),
                                                 buf.len() as u32) } as usize;
        match buf.get(..n) {
            Some(b"full") => State::Full,
            Some(b"check") => State::Check,
            _ => State::Shadow,
        }
    }

    fn name(self) -> &'static str {
        match self {
            State::Shadow => "shadow",
            State::Full => "full",
            State::Check => "check",
        }
    }
}

pub struct Queue {
    pub device: *mut Device,
}

pub const ZERO_AT: u64 = 0x000;
pub const REPORT_AT: u64 = 0x100;
/// The word a copy releases when done, and the queue waits for before
/// what follows: see `cmd::copy`.
pub const COPY_AT: u64 = 0x200;
/// The push constants' 256 bytes, and the words after them a draw's
/// slot 0 holds (nvpush's draw::PUSH_BYTES): constant buffer slot 0.
pub const PUSH_AT: u64 = 0x400;
/// The draw parameters' constant buffer (base vertex, base instance,
/// draw index): constant buffer slot `draw::DRAW_PARAMS_SLOT`. Past
/// slot 0's 512 bytes (PUSH_AT + PUSH_BYTES), so the two never share a
/// word.
pub const DRAW_AT: u64 = 0x600;
// From 0x800 the clock probe's (clock.rs), to 0xb00.

/// Memory both sides see: (program address, card address).
pub(crate) fn card_memory(bytes: u64) -> Option<(u64, u64)> {
    let mut out = [0u64; 2];
    if unsafe { muninn_gpu(op::MEMORY, bytes, out.as_mut_ptr() as u64) } == REFUSED {
        return None;
    }
    CPU_MINUS_GPU.store(out[0].wrapping_sub(out[1]), core::sync::atomic::Ordering::Relaxed);
    Some((out[0], out[1]))
}

/// Memory the driver writes and the card reads: VRAM the processor
/// writes through BAR1 (type 2) when the kernel offers it, system memory
/// otherwise - (program address, card address, whether VRAM). Shader
/// code, texture and sampler headers, the upload chunks and descriptor
/// pools: what the card reads on every draw and dispatch, which in
/// system memory crossed PCIe uncached on every cache miss (VRAM.md,
/// Driver). Freed with `free_device_memory`.
pub(crate) fn device_memory(bytes: u64) -> Option<(u64, u64, bool)> {
    if crate::instance::seen_vram() {
        let mut views = [0u64; 2];
        if unsafe { muninn_gpu(op::VRAM_SEEN, bytes, views.as_mut_ptr() as u64) } != REFUSED {
            return Some((views[0], views[1], true));
        }
    }
    card_memory(bytes).map(|(cpu, gpu)| (cpu, gpu, false))
}

/// What `device_memory` gave, back.
pub(crate) fn free_device_memory(cpu: u64, gpu: u64, vram: bool) {
    unsafe {
        if vram {
            muninn_gpu(op::VRAM_FREE, gpu, 0);
        } else {
            muninn_gpu(op::FREE, cpu, 0);
        }
    }
}

/// VRAM already given, `bytes` from card address `gpu` (64 KiB-aligned),
/// seen again at a new card address with PTE kind `kind`: that address.
pub(crate) fn vram_alias(gpu: u64, bytes: u64, kind: u8) -> Option<u64> {
    let ask = [bytes, kind as u64];
    match unsafe { muninn_gpu(op::VRAM_ALIAS, gpu, ask.as_ptr() as u64) } {
        REFUSED => None,
        at => Some(at),
    }
}

/// The aliases images are seen through: the card address, the memory
/// (`Memory::given`) under it, and the image's number. Freeing memory
/// takes its aliases with it, in the kernel, and their addresses may be
/// another image's by the time the first image is destroyed - which
/// Vulkan lets a program do after the memory is gone. Such an image must
/// not take back an alias that is no longer its own, and finds here that
/// it has none. (2026-12-28: rare while only depth images had aliases,
/// not with one for every render target.)
struct Aliases {
    lock: Lock,
    all: core::cell::UnsafeCell<alloc::vec::Vec<(u64, u64, u32)>>,
}
// Only `with` touches the list, with the lock held.
unsafe impl Sync for Aliases {}
static ALIASES: Aliases = Aliases { lock: Lock::new(), all: core::cell::UnsafeCell::new(alloc::vec::Vec::new()) };

impl Aliases {
    fn with<T>(&self, f: impl FnOnce(&mut alloc::vec::Vec<(u64, u64, u32)>) -> T) -> T {
        let _held = self.lock.hold();
        f(unsafe { &mut *self.all.get() })
    }
}

pub(crate) fn alias_made(at: u64, memory: u64, image: u32) {
    ALIASES.with(|all| all.push((at, memory, image)));
}

/// An image done with its alias: taken back, unless its memory went
/// first and took it along.
pub(crate) fn alias_done(at: u64, image: u32) {
    let mine = ALIASES.with(|all| {
        all.iter().position(|a| a.0 == at && a.2 == image).map(|k| all.swap_remove(k)).is_some()
    });
    if mine {
        unsafe { muninn_gpu(op::UNALIAS, at, 0) };
    }
}

/// What compressed render targets keep to (design/COMPRESSION.md).
#[derive(Clone, Copy)]
pub(crate) struct Compression {
    /// Their start and size are multiples of this.
    pub page: u64,
    /// Whether colour may have post-L2 compression.
    pub plc: bool,
    /// Which groups of them, a bit each (`image::group`).
    pub groups: u32,
}

/// Whether render targets may be compressed: asked of the kernel once in
/// the program's life, since an image's memory requirements hang on the
/// answer and must not change while it runs. None when the kernel does
/// not offer it - the firmware's answer, or `gpu compress off` - or the
/// program was started with `MUNINN_VK_COMPRESS=off`.
pub(crate) fn compression() -> Option<Compression> {
    const UNASKED: u64 = u64::MAX;
    static ANSWER: AtomicU64 = AtomicU64::new(UNASKED);
    let mut answer = ANSWER.load(Relaxed);
    if answer == UNASKED {
        let mut buf = [0u8; 8];
        let n = unsafe { GetEnvironmentVariableA(c"MUNINN_VK_COMPRESS".as_ptr() as *const u8, buf.as_mut_ptr(),
                                                 buf.len() as u32) } as usize;
        let said = match buf.get(..n) {
            Some(b"off") => 0,
            _ => match unsafe { muninn_gpu(op::COMPRESSION, 0, 0) } {
                REFUSED => 0,
                a if (a as u32).is_power_of_two() => a,
                _ => 0,
            },
        };
        // Two threads asking at once agree on the first answer.
        answer = match ANSWER.compare_exchange(UNASKED, said, Relaxed, Relaxed) {
            Ok(_) => said,
            Err(first) => first,
        };
    }
    (answer != 0).then_some(Compression { page: answer as u32 as u64, plc: answer >> 32 & 1 != 0,
                                              groups: (answer >> 33) as u32 })
}

/// Pages of memory already given, `bytes` from program address `cpu`,
/// seen again by the card at a new address with PTE kind `kind`: that
/// address. A depth image is drawn through one (nvpush's `depth`).
pub(crate) fn card_alias(cpu: u64, bytes: u64, kind: u8) -> Option<u64> {
    let ask = [bytes, kind as u64];
    match unsafe { muninn_gpu(op::ALIAS, cpu, ask.as_ptr() as u64) } {
        REFUSED => None,
        gpu => Some(gpu),
    }
}

/// The program's address of card memory is the card's address plus one
/// constant (the kernel maps both views at fixed bases); known once any
/// memory was allocated. For reading what a buffer holds when a draw is
/// described in the log.
pub(crate) static CPU_MINUS_GPU: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// Words of card memory at card address `gpu`, as the program sees them:
/// None for an address no allocation of this program's could hold.
pub(crate) fn card_words(gpu: u64, n: usize) -> Option<alloc::vec::Vec<u32>> {
    let d = CPU_MINUS_GPU.load(core::sync::atomic::Ordering::Relaxed);
    if d == 0 || gpu == 0 || gpu % 4 != 0 {
        return None;
    }
    // Only the card's view of the program's window has a program view at
    // a constant distance: VRAM, aliases and window surfaces do not, and
    // reading at that distance from one of them would fault.
    const WINDOW: core::ops::Range<u64> = 0x10_0000_0000..0x14_0000_0000;
    if !WINDOW.contains(&gpu) || !WINDOW.contains(&(gpu + 4 * n as u64)) {
        return None;
    }
    let cpu = gpu.wrapping_add(d);
    Some((0..n).map(|i| unsafe { core::ptr::read_volatile((cpu + 4 * i as u64) as *const u32) }).collect())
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
    // The 3D engine's, the copy engine's and compute's ids; a kernel
    // without compute refuses the third, and is asked for two.
    let mut ids = [0u32; 3];
    if unsafe { muninn_gpu(op::INFO, ids.as_mut_ptr() as u64, 1) } == REFUSED {
        ids[2] = 0;
        if unsafe { muninn_gpu(op::INFO, ids.as_mut_ptr() as u64, 0) } == REFUSED {
            return vk::Result::ERROR_INITIALIZATION_FAILED;
        }
    }
    let (pool, samplers) = (POOL_ENTRIES as u64 * 32, SAMPLER_ENTRIES as u64 * 32);
    // The scratch page (reports the processor reads) and the ring stay
    // system memory; code and the header pools go where the card reads
    // them fastest. All of it is the channel's, given back when it closes.
    let two = |m: Option<(u64, u64, bool)>| m.map(|(c, g, _)| (c, g));
    let (Some(scratch), Some(ring), Some(code), Some(tic), Some(tsc)) =
        (card_memory(4096), card_memory(SLOTS as u64 * SLOT_BYTES), two(device_memory(CODE_BYTES)),
         two(device_memory(pool)), two(device_memory(samplers)))
    else {
        return vk::Result::ERROR_OUT_OF_DEVICE_MEMORY;
    };
    let device = alloc::boxed::Box::into_raw(alloc::boxed::Box::new(Device {
        gr: ids[0], ce: ids[1], compute: ids[2], scratch, ring, ring_fences: [0; SLOTS], next_slot: 0,
        code, code_used: 0, tic: Pool::new(tic, POOL_ENTRIES), tsc: Pool::new(tsc, SAMPLER_ENTRIES), lock: Lock::new(),
        queue: Queue { device: core::ptr::null_mut() }, last: 0, state: State::from_environment(),
        draws: AtomicU64::new(0), draw_words: AtomicU64::new(0), violations: AtomicU64::new(0),
        events: crate::query::Slab::default(), shared_check: crate::shared_check::allocate(),
        clock: crate::clock::Probe::default(), resolve: crate::cmd::ResolvePrograms::default(),
    }));
    unsafe { crate::image::put_null_descriptors(&mut *device) };
    unsafe {
        (*device).queue.device = device;
        *out = vk::Handle::from_raw(device as u64);
    }
    log!("vulkan: a device - a channel with the 3D engine (SET_OBJECT {:#x}) and compute ({:#x}), state {}, {}",
         ids[0], ids[2], unsafe { (*device).state.name() }, match compression() {
             Some(c) => alloc::format!("render targets compressed in steps of {} KiB{}", c.page >> 10,
                                       if c.plc { "" } else { ", no post-L2 compression" }),
             None => "render targets not compressed".into(),
         });
    vk::Result::SUCCESS
}

pub(crate) unsafe fn device<'a>(d: vk::Device) -> Option<&'a mut Device> {
    unsafe { object::<_, Device>(d) }
}

impl Device {
    /// Whether a submission now would find its ring slot free, and so not
    /// wait for the card.
    pub(crate) fn slot_free(&self) -> bool {
        wait_for(self.ring_fences[self.next_slot], 0) == Waited::Reached
    }

    /// Shader code into card memory, 256-aligned: where it is.
    pub fn place_code(&mut self, code: &[u8]) -> Option<u64> {
        let _held = self.lock.hold();
        let size = code.len() as u64;
        if size > CODE_BYTES {
            return None;
        }
        let mut at = self.code_used.next_multiple_of(256);
        if at + size > CODE_BYTES {
            // The old chunk stays: pipelines made from it still name it.
            self.code = device_memory(CODE_BYTES).map(|(c, g, _)| (c, g))?;
            at = 0;
        }
        for (i, b) in code.iter().enumerate() {
            unsafe { core::ptr::write_volatile((self.code.0 + at + i as u64) as *mut u8, *b) };
        }
        self.code_used = at + size;
        Some(self.code.1 + at)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkDestroyDevice(d: vk::Device, _: *const Callbacks) {
    unsafe {
        if let Some(dev) = device(d) {
            let (draws, words) = (dev.draws.load(Relaxed), dev.draw_words.load(Relaxed));
            if draws > 0 {
                let tenths = words * 10 / draws;
                log!("vulkan: {draws} draws in {words} words, {}.{} a draw, state {}{}", tenths / 10, tenths % 10,
                     dev.state.name(), match dev.violations.load(Relaxed) {
                         0 => alloc::string::String::new(),
                         v => alloc::format!(" - {v} WORDS A SKIPPED GROUP WOULD HAVE SENT"),
                     });
            }
            crate::shared_check::release(dev.shared_check.0);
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

/// How a wait for a fence ended.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Waited {
    Reached,
    /// The caller's timeout came first.
    Timeout,
    /// The device is lost (`crate::lost`): the fence will never come.
    Lost,
}

/// Wait for a fence number: the kernel's wait, in slices, as long as
/// the caller allows - and not a moment past the device being lost,
/// which is what lets a wait with no timeout end at all when the
/// channel is taken down (VKCOMPUT.EXE on 12/23 waited for ever).
/// A fence that passes, or a device lost, is when the shared memory
/// check's records are read (shared_check.rs).
pub(crate) fn wait_for(seq: u32, timeout_ns: u64) -> Waited {
    if seq == 0 {
        return Waited::Reached;
    }
    let mut left_ms = if timeout_ns == u64::MAX { u64::MAX } else { timeout_ns / 1_000_000 };
    loop {
        let slice = left_ms.min(1000);
        if unsafe { muninn_gpu(op::WAIT, seq as u64, slice) } != REFUSED {
            crate::shared_check::report();
            return Waited::Reached;
        }
        if lost() {
            crate::shared_check::report();
            return Waited::Lost;
        }
        if left_ms == u64::MAX {
            continue;
        }
        left_ms -= slice;
        if left_ms == 0 {
            return Waited::Timeout;
        }
    }
}

/// A wait with no timeout: reached, or the device is lost.
fn idle(seq: u32) -> vk::Result {
    match wait_for(seq, u64::MAX) {
        Waited::Reached => vk::Result::SUCCESS,
        _ => vk::Result::ERROR_DEVICE_LOST,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkDeviceWaitIdle(d: vk::Device) -> vk::Result {
    match unsafe { device(d) } {
        Some(dev) => idle(dev.last),
        None => vk::Result::ERROR_DEVICE_LOST,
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
        Some(dev) => idle(dev.last),
        None => vk::Result::ERROR_DEVICE_LOST,
    }
}

// ---- memory and buffers -----------------------------------------------

/// Where an allocation starts, in both views: the strictest alignment
/// any memory requirement here asks (a block-linear image's block, up to
/// 16 KiB), with room to spare. The kernel's pages are only page-aligned,
/// so each allocation takes this much more and starts at the first
/// boundary in it.
pub const MEMORY_ALIGN: u64 = 64 * 1024;

pub struct Memory {
    /// Both views, from the aligned start. `cpu` is 0 for the card's own
    /// memory, which the program has no view of.
    pub cpu: u64,
    pub gpu: u64,
    /// The program address the kernel gave, which `free` takes - or, for
    /// VRAM, the card address, which `VRAM_FREE` takes.
    pub given: u64,
    pub vram: bool,
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkAllocateMemory(
    _d: vk::Device, info: *const vk::MemoryAllocateInfo<'_>, _: *const Callbacks,
    out: *mut vk::DeviceMemory,
) -> vk::Result {
    let (size, kind) = unsafe { ((*info).allocation_size, (*info).memory_type_index) };
    // The card's own memory: the kernel places it 64 KiB-aligned already,
    // so no room is added to align it.
    // VRAM the processor writes: both views from the kernel, the
    // processor's through BAR1.
    if crate::instance::is_seen_vram_type(kind) {
        let mut views = [0u64; 2];
        return match unsafe { muninn_gpu(op::VRAM_SEEN, size, views.as_mut_ptr() as u64) } {
            REFUSED => vk::Result::ERROR_OUT_OF_DEVICE_MEMORY,
            _ => {
                let [cpu, gpu] = views;
                unsafe { *out = handle(Memory { cpu, gpu, given: gpu, vram: true }) };
                vk::Result::SUCCESS
            }
        };
    }
    if crate::instance::is_vram_type(kind) {
        return match unsafe { muninn_gpu(op::VRAM_MEMORY, size, 0) } {
            REFUSED => vk::Result::ERROR_OUT_OF_DEVICE_MEMORY,
            gpu => {
                unsafe { *out = handle(Memory { cpu: 0, gpu, given: gpu, vram: true }) };
                vk::Result::SUCCESS
            }
        };
    }
    match card_memory(size + MEMORY_ALIGN - 0x1000) {
        Some((cpu, gpu)) => {
            let skip = gpu.next_multiple_of(MEMORY_ALIGN) - gpu;
            unsafe { *out = handle(Memory { cpu: cpu + skip, gpu: gpu + skip, given: cpu, vram: false }) };
            vk::Result::SUCCESS
        }
        None => vk::Result::ERROR_OUT_OF_DEVICE_MEMORY,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkFreeMemory(_d: vk::Device, m: vk::DeviceMemory, _: *const Callbacks) {
    unsafe {
        if let Some(mem) = object::<_, Memory>(m) {
            // Before the kernel frees it: after, the address could be a
            // new allocation's, with aliases of its own.
            ALIASES.with(|all| all.retain(|a| a.1 != mem.given));
            muninn_gpu(if mem.vram { op::VRAM_FREE } else { op::FREE }, mem.given, 0);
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
            // The card's own memory has no program view unless it is
            // type 2's; mapping one without is something the
            // specification forbids a program to ask.
            Some(mem) if mem.cpu != 0 => {
                *out = (mem.cpu + offset) as *mut c_void;
                vk::Result::SUCCESS
            }
            _ => vk::Result::ERROR_MEMORY_MAP_FAILED,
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

/// A buffer of `size` bytes: 256-aligned, the constant buffer binding
/// step, in the one memory type.
fn buffer_requirements(size: u64) -> vk::MemoryRequirements {
    vk::MemoryRequirements { size: size.next_multiple_of(256), alignment: 256,
                             memory_type_bits: crate::instance::all_memory_types() }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkGetBufferMemoryRequirements(
    _d: vk::Device, b: vk::Buffer, out: *mut vk::MemoryRequirements,
) {
    unsafe {
        let size = object::<_, Buffer>(b).map(|b| b.size).unwrap_or(0);
        *out = buffer_requirements(size);
    }
}

/// The requirements into a VkMemoryRequirements2, and a chained
/// VkMemoryDedicatedRequirements answered: nothing here wants memory of
/// its own.
pub(crate) unsafe fn requirements2(r: vk::MemoryRequirements, out: *mut vk::MemoryRequirements2<'_>) {
    unsafe {
        (*out).memory_requirements = r;
        let mut next = (*out).p_next as *mut vk::BaseOutStructure<'_>;
        while !next.is_null() {
            if (*next).s_type == vk::StructureType::MEMORY_DEDICATED_REQUIREMENTS {
                let d = next as *mut vk::MemoryDedicatedRequirements<'_>;
                (*d).prefers_dedicated_allocation = vk::FALSE;
                (*d).requires_dedicated_allocation = vk::FALSE;
            }
            next = (*next).p_next;
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkGetBufferMemoryRequirements2(
    _d: vk::Device, info: *const vk::BufferMemoryRequirementsInfo2<'_>,
    out: *mut vk::MemoryRequirements2<'_>,
) {
    unsafe {
        let size = object::<_, Buffer>((*info).buffer).map(|b| b.size).unwrap_or(0);
        requirements2(buffer_requirements(size), out);
    }
}

/// A buffer's requirements before it is made: they depend on its size
/// alone.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkGetDeviceBufferMemoryRequirements(
    _d: vk::Device, info: *const vk::DeviceBufferMemoryRequirements<'_>,
    out: *mut vk::MemoryRequirements2<'_>,
) {
    unsafe {
        let size = (*info).p_create_info.as_ref().map(|c| c.size).unwrap_or(0);
        requirements2(buffer_requirements(size), out);
    }
}

/// A buffer's device address is its card address: the program and the
/// card share one address space per channel, so it is what a shader
/// would read through.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkGetBufferDeviceAddress(
    _d: vk::Device, info: *const vk::BufferDeviceAddressInfo<'_>,
) -> vk::DeviceAddress {
    unsafe { object::<_, Buffer>((*info).buffer).map(|b| b.gpu).unwrap_or(0) }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkBindBufferMemory2(
    d: vk::Device, count: u32, infos: *const vk::BindBufferMemoryInfo<'_>,
) -> vk::Result {
    for i in 0..count as usize {
        let b = unsafe { &*infos.add(i) };
        let r = unsafe { vkBindBufferMemory(d, b.buffer, b.memory, b.memory_offset) };
        if r != vk::Result::SUCCESS {
            return r;
        }
    }
    vk::Result::SUCCESS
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
    _d: vk::Device, count: u32, fences: *const vk::Fence, all: vk::Bool32, timeout: u64,
) -> vk::Result {
    // All of them, or any one, within the timeout. A fence reset and not
    // yet submitted is waited on too: another thread may submit with it
    // while this one waits, which Vulkan allows.
    let start = unsafe { GetTickCount() };
    loop {
        let (mut every, mut some) = (true, false);
        let mut pending = None;
        for i in 0..count as usize {
            let Some(fence) = (unsafe { object::<_, Fence>(*fences.add(i)) }) else { continue };
            let now = if fence.seq != UNSIGNALED { wait_for(fence.seq, 0) } else { Waited::Timeout };
            if now == Waited::Lost {
                return vk::Result::ERROR_DEVICE_LOST;
            }
            if now == Waited::Reached {
                fence.seq = 0;
                some = true;
            } else {
                every = false;
                if fence.seq != UNSIGNALED {
                    pending = Some(fence.seq);
                }
            }
        }
        if (all != 0 && every) || (all == 0 && some) {
            return vk::Result::SUCCESS;
        }
        if left(timeout, start).is_none() {
            return vk::Result::TIMEOUT;
        }
        // A short wait on something submitted, or a nap when nothing is
        // - which, on a lost device, is a wait for a submission that
        // cannot come.
        match pending {
            Some(seq) => {
                if wait_for(seq, 1_000_000) == Waited::Lost {
                    return vk::Result::ERROR_DEVICE_LOST;
                }
            }
            None if lost() => return vk::Result::ERROR_DEVICE_LOST,
            None => unsafe { Sleep(1) },
        }
    }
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
        Some(fence) => match wait_for(fence.seq, 0) {
            Waited::Reached => vk::Result::SUCCESS,
            Waited::Timeout => vk::Result::NOT_READY,
            Waited::Lost => vk::Result::ERROR_DEVICE_LOST,
        },
        None => vk::Result::ERROR_DEVICE_LOST,
    }
}

// ---- semaphores ---------------------------------------------------------

/// A semaphore. A binary one orders work between queues and the
/// swapchain; there is one queue, which runs in order, acquire hands out
/// only an image nothing reads or will show, and a present is shown once
/// the fence of the work before it passes - so a binary semaphore has
/// nothing to carry yet.
///
/// A timeline semaphore is a counter, and on one in-order queue a
/// submission's signal is the fence number the kernel gave it: the
/// counter reaches a value when that fence passes. So the semaphore
/// keeps the value it is known to have reached, and the (value, fence)
/// pairs of submissions not yet seen to finish. A wait in a submission
/// for a value a submission before it signals needs nothing - the queue
/// runs in order; a wait for a value only the host will signal is
/// waited for on the processor before the words go down.
///
/// DXVK reads and waits on counters from other threads while its
/// submission thread adds to them, hence the lock.
pub struct Semaphore {
    timeline: bool,
    lock: Lock,
    reached: u64,
    pending: Vec<(u64, u32)>,
}

impl Semaphore {
    /// The counter now: what has been reached, with every pending
    /// signal whose fence has passed taken in.
    fn value(&mut self) -> u64 {
        let _held = self.lock.hold();
        let mut i = 0;
        while i < self.pending.len() {
            let (value, seq) = self.pending[i];
            if wait_for(seq, 0) == Waited::Reached {
                self.reached = self.reached.max(value);
                self.pending.swap_remove(i);
            } else {
                i += 1;
            }
        }
        self.reached
    }

    /// The fence of the earliest pending submission that brings the
    /// counter to `value`, if one has been submitted.
    fn fence_for(&mut self, value: u64) -> Option<u32> {
        let _held = self.lock.hold();
        self.pending.iter().filter(|p| p.0 >= value).map(|p| p.1).min()
    }

    fn signal_at(&mut self, value: u64, seq: u32) {
        let _held = self.lock.hold();
        self.pending.push((value, seq));
    }

    fn signal_now(&mut self, value: u64) {
        let _held = self.lock.hold();
        self.reached = self.reached.max(value);
    }
}

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn Sleep(ms: u32);
    pub(crate) fn GetTickCount() -> u32;
    fn GetEnvironmentVariableA(name: *const u8, buf: *mut u8, size: u32) -> u32;
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkCreateSemaphore(
    _d: vk::Device, info: *const vk::SemaphoreCreateInfo<'_>, _: *const Callbacks,
    out: *mut vk::Semaphore,
) -> vk::Result {
    let (mut timeline, mut initial) = (false, 0);
    unsafe {
        let mut next = (*info).p_next as *const vk::BaseInStructure<'_>;
        while !next.is_null() {
            if (*next).s_type == vk::StructureType::SEMAPHORE_TYPE_CREATE_INFO {
                let t = &*(next as *const vk::SemaphoreTypeCreateInfo<'_>);
                timeline = t.semaphore_type == vk::SemaphoreType::TIMELINE;
                initial = t.initial_value;
            }
            next = (*next).p_next;
        }
        *out = handle(Semaphore { timeline, lock: Lock::new(), reached: initial, pending: Vec::new() });
    }
    vk::Result::SUCCESS
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkDestroySemaphore(_d: vk::Device, s: vk::Semaphore, _: *const Callbacks) {
    unsafe { release::<_, Semaphore>(s) };
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkGetSemaphoreCounterValue(
    _d: vk::Device, s: vk::Semaphore, out: *mut u64,
) -> vk::Result {
    match unsafe { object::<_, Semaphore>(s) } {
        Some(sem) => {
            unsafe { *out = sem.value() };
            // `value` asked about every pending signal's fence; one that
            // will never pass is how a lost device shows here.
            if known_lost() { vk::Result::ERROR_DEVICE_LOST } else { vk::Result::SUCCESS }
        }
        None => vk::Result::ERROR_DEVICE_LOST,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkSignalSemaphore(
    _d: vk::Device, info: *const vk::SemaphoreSignalInfo<'_>,
) -> vk::Result {
    match unsafe { object::<_, Semaphore>((*info).semaphore) } {
        Some(sem) => {
            sem.signal_now(unsafe { (*info).value });
            vk::Result::SUCCESS
        }
        None => vk::Result::ERROR_DEVICE_LOST,
    }
}

/// Milliseconds left of a timeout given in nanoseconds, from a start
/// tick; None when it has run out. `u64::MAX` never runs out.
fn left(timeout_ns: u64, start: u32) -> Option<u64> {
    if timeout_ns == u64::MAX {
        return Some(u64::MAX);
    }
    let spent = unsafe { GetTickCount() }.wrapping_sub(start) as u64;
    (timeout_ns / 1_000_000).checked_sub(spent).filter(|ms| *ms > 0)
}

/// Wait for a semaphore to reach a value: on the fence of the
/// submission that brings it there, or - when none has been submitted
/// yet, the value being another thread's to signal - a millisecond at
/// a time - until the device is lost, when no submission will bring it
/// anywhere.
fn wait_value(sem: &mut Semaphore, value: u64, timeout_ns: u64, start: u32) -> Waited {
    loop {
        if sem.value() >= value {
            return Waited::Reached;
        }
        let Some(ms) = left(timeout_ns, start) else { return Waited::Timeout };
        match sem.fence_for(value) {
            Some(seq) => {
                let ns = if ms == u64::MAX { u64::MAX } else { ms.saturating_mul(1_000_000) };
                match wait_for(seq, ns) {
                    Waited::Reached => {}
                    other => return other,
                }
            }
            None if lost() => return Waited::Lost,
            None => unsafe { Sleep(1) },
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkWaitSemaphores(
    _d: vk::Device, info: *const vk::SemaphoreWaitInfo<'_>, timeout: u64,
) -> vk::Result {
    let info = unsafe { &*info };
    let start = unsafe { GetTickCount() };
    let any = info.flags.contains(vk::SemaphoreWaitFlags::ANY);
    let n = info.semaphore_count as usize;
    let get = |i: usize| unsafe {
        (object::<_, Semaphore>(*info.p_semaphores.add(i)), *info.p_values.add(i))
    };
    if !any {
        for i in 0..n {
            if let (Some(sem), value) = get(i) {
                match wait_value(sem, value, timeout, start) {
                    Waited::Reached => {}
                    Waited::Timeout => return vk::Result::TIMEOUT,
                    Waited::Lost => return vk::Result::ERROR_DEVICE_LOST,
                }
            }
        }
        return vk::Result::SUCCESS;
    }
    loop {
        for i in 0..n {
            if let (Some(sem), value) = get(i) {
                if sem.value() >= value {
                    return vk::Result::SUCCESS;
                }
            }
        }
        if lost() {
            return vk::Result::ERROR_DEVICE_LOST;
        }
        if left(timeout, start).is_none() {
            return vk::Result::TIMEOUT;
        }
        unsafe { Sleep(1) };
    }
}

// ---- submission ---------------------------------------------------------

/// Words onto the card: copied into a pushbuffer slot it can read, then
/// submitted. The fence number comes back.
fn submit_slot(dev: &mut Device, words: &[u32]) -> Option<u32> {
    let slot = dev.next_slot;
    dev.next_slot = (slot + 1) % SLOTS;
    if wait_for(dev.ring_fences[slot], u64::MAX) != Waited::Reached {
        return None;
    }
    let (cpu, gpu) = (dev.ring.0 + slot as u64 * SLOT_BYTES, dev.ring.1 + slot as u64 * SLOT_BYTES);
    for (i, w) in words.iter().enumerate() {
        unsafe { core::ptr::write_volatile((cpu as *mut u32).add(i), *w) };
    }
    let at = if words.is_empty() { 0 } else { gpu };
    // What the program wrote to type 2 through write-combining out of
    // this core's buffers before the card is told (VRAM.md, Coherence).
    unsafe { core::arch::x86_64::_mm_sfence() };
    let seq = unsafe { muninn_gpu(op::SUBMIT, at, words.len() as u64) };
    if seq == REFUSED {
        // Lost or not, the submission did not happen; asking says which
        // in the log.
        lost();
        return None;
    }
    dev.ring_fences[slot] = seq as u32;
    dev.last = seq as u32;
    Some(seq as u32)
}

/// What a submission is made of: words the driver copies into a
/// pushbuffer slot, or a segment of card memory the card fetches as it
/// stands - an indirect draw's fragment, which the copy engine patches
/// with the draw's arguments just before (`cmd::draw_indirect`), and
/// which is therefore fetched only once everything before it has been
/// processed (the kernel's segment `wait`).
#[derive(Clone, Copy)]
pub(crate) enum Piece<'a> {
    Words(&'a [u32]),
    Fetch(u64, u32),
}

/// Pieces of words, each never cut, packed into as few slots as they
/// fit in and submitted in order; the queue runs them in order, so the
/// last fence is the fence of them all.
pub(crate) fn submit_pieces(dev: &mut Device, pieces: &[Piece<'_>]) -> Option<u32> {
    if pieces.iter().any(|p| matches!(p, Piece::Fetch(..))) {
        return submit_segments(dev, pieces);
    }
    let room = (SLOT_BYTES / 4) as usize;
    let mut words: Vec<u32> = Vec::new();
    let mut seq = None;
    for piece in pieces {
        let Piece::Words(piece) = piece else { continue };
        if piece.len() > room {
            log!("vulkan: one command of {} words is larger than a pushbuffer slot", piece.len());
            return None;
        }
        if words.len() + piece.len() > room {
            seq = Some(submit_slot(dev, &words)?);
            words.clear();
        }
        words.extend_from_slice(piece);
    }
    if !words.is_empty() || seq.is_none() {
        seq = Some(submit_slot(dev, &words)?);
    }
    seq
}

/// The kernel's answer to a segment submission that found the ring full
/// and submitted nothing.
const RING_FULL: u64 = REFUSED - 1;

/// The segments of one kernel submission at most (the kernel's
/// MAX_SEGMENTS).
const MAX_SEGMENTS: usize = 24;

/// A submission with fragments in it: the words packed into slots as
/// before, each run of them between fragments a segment of its own, each
/// fragment a segment fetched with SYNC_WAIT - submitted to the kernel
/// MAX_SEGMENTS at a time (a submission's fence between two groups is a
/// wait for idle, which changes nothing but time). A slot's fence is that
/// of the last submission naming any of it. The layout is `plan::plan`'s.
fn submit_segments(dev: &mut Device, pieces: &[Piece<'_>]) -> Option<u32> {
    use crate::plan::{plan, Part, Step};
    let parts: Vec<Part> = pieces.iter().map(|p| match *p {
        Piece::Words(w) => Part::Words(w.len() as u64),
        Piece::Fetch(gpu, n) => Part::Fetch(gpu, n),
    }).collect();
    let Some(steps) = plan(&parts, SLOT_BYTES / 4, MAX_SEGMENTS) else {
        log!("vulkan: one command is larger than a pushbuffer slot");
        return None;
    };
    let mut slot = None;
    let mut segments: Vec<[u64; 2]> = Vec::new();
    let mut seq = None;
    for step in steps {
        match step {
            Step::Slot => {
                let s = dev.next_slot;
                dev.next_slot = (s + 1) % SLOTS;
                if wait_for(dev.ring_fences[s], u64::MAX) != Waited::Reached {
                    return None;
                }
                slot = Some(s);
            }
            Step::Write(n, at) => {
                let (Piece::Words(w), Some(s)) = (pieces[n], slot) else { return None };
                let cpu = dev.ring.0 + s as u64 * SLOT_BYTES + at * 4;
                for (i, x) in w.iter().enumerate() {
                    unsafe { core::ptr::write_volatile((cpu as *mut u32).add(i), *x) };
                }
            }
            Step::Segment(at, words) => {
                let s = slot?;
                segments.push([dev.ring.1 + s as u64 * SLOT_BYTES + at * 4, words]);
            }
            Step::Fetch(gpu, words) => segments.push([gpu, words as u64 | (1 << 63)]),
            Step::Send => {
                // A full ring is the card busy, not a refusal: a group
                // of fetches waits for everything before it, and the
                // card may be parked on an event the program will set
                // from another thread. Asked again until there is room
                // or the device is lost.
                let mut r;
                loop {
                    // What the program wrote to type 2 through write-combining out of
                    // this core's buffers before the card is told (VRAM.md, Coherence).
                    unsafe { core::arch::x86_64::_mm_sfence() };
                    r = unsafe { muninn_gpu(op::SUBMIT_LIST, segments.as_ptr() as u64, segments.len() as u64) };
                    if r != RING_FULL || lost() {
                        break;
                    }
                    unsafe { Sleep(1) };
                }
                segments.clear();
                if r == REFUSED || r == RING_FULL {
                    lost();
                    return None;
                }
                if let Some(s) = slot {
                    dev.ring_fences[s] = r as u32;
                }
                dev.last = r as u32;
                seq = Some(r as u32);
            }
        }
    }
    match seq {
        Some(s) => Some(s),
        None => submit_slot(dev, &[]),
    }
}

pub(crate) fn submit_words(dev: &mut Device, words: &[u32]) -> Option<u32> {
    submit_pieces(dev, &[Piece::Words(words)])
}

/// Poll `ready` until it says so (Some(true)), `ms` milliseconds pass
/// (Some(false)) or the device is lost (None): a host wait on a word the
/// card writes, a millisecond at a time.
pub(crate) fn wait_lost(ms: u32, mut ready: impl FnMut() -> bool) -> Option<bool> {
    let start = unsafe { GetTickCount() };
    loop {
        if ready() {
            return Some(true);
        }
        if lost() {
            return None;
        }
        if unsafe { GetTickCount() }.wrapping_sub(start) >= ms {
            return Some(false);
        }
        unsafe { Sleep(1) };
    }
}

/// One submission's work, however the program described it.
struct Work<'a> {
    buffers: Vec<&'a crate::cmd::CommandBuffer>,
    /// Timeline waits and signals: (semaphore, value).
    waits: Vec<(&'a mut Semaphore, u64)>,
    signals: Vec<(&'a mut Semaphore, u64)>,
}

/// Waits honoured, the command buffers' words down in order (behind
/// the cache invalidation every submission begins with: what the
/// program wrote into memory before submitting is what the card reads),
/// signals recorded against the fence, the fence given it.
///
/// Known limit: a wait on a timeline value no earlier submission or host
/// signal has produced blocks the submitting thread until one does. With
/// one queue that is right when another thread will signal it; a thread
/// that waits here for a value it would itself submit next deadlocks
/// (Vulkan allows that order - it needs submissions held back and
/// released when their waits are met). DXVK submits from one thread and
/// only waits for values earlier submissions signalled, so it never does.
fn submit(dev: &mut Device, work: Vec<Work<'_>>, fence: vk::Fence) -> vk::Result {
    let start = unsafe { GetTickCount() };
    let head = nvpush::gpfifo::draw::invalidate_caches_no_wfi(dev.gr);
    let mut last = None;
    for w in work {
        for (sem, value) in w.waits {
            if sem.fence_for(value).is_none()
                && wait_value(sem, value, u64::MAX, start) != Waited::Reached
            {
                return vk::Result::ERROR_DEVICE_LOST;
            }
        }
        crate::capture::submitted(&w.buffers);
        let mut pieces: Vec<Piece<'_>> = Vec::new();
        pieces.push(Piece::Words(&head));
        for b in &w.buffers {
            b.pieces(&mut pieces);
        }
        let Some(seq) = submit_pieces(dev, &pieces) else { return vk::Result::ERROR_DEVICE_LOST };
        for (sem, value) in w.signals {
            sem.signal_at(value, seq);
        }
        last = Some(seq);
    }
    let seq = match last {
        Some(s) => s,
        None => match submit_words(dev, &head) {
            Some(s) => s,
            None => return vk::Result::ERROR_DEVICE_LOST,
        },
    };
    if let Some(f) = unsafe { object::<_, Fence>(fence) } {
        f.seq = seq;
    }
    vk::Result::SUCCESS
}

/// A timeline semaphore of a list, with its value; binary ones carry
/// nothing (see `Semaphore`).
unsafe fn timeline<'a>(s: vk::Semaphore, value: u64) -> Option<(&'a mut Semaphore, u64)> {
    let sem = unsafe { object::<_, Semaphore>(s) }?;
    sem.timeline.then_some((sem, value))
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkQueueSubmit(
    q: vk::Queue, count: u32, submits: *const vk::SubmitInfo<'_>, fence: vk::Fence,
) -> vk::Result {
    let Some(dev) = (unsafe { queue_device(q) }) else { return vk::Result::ERROR_DEVICE_LOST };
    let mut work = Vec::new();
    for i in 0..count as usize {
        let s = unsafe { &*submits.add(i) };
        // Timeline values ride in a chained VkTimelineSemaphoreSubmitInfo.
        let mut values: Option<&vk::TimelineSemaphoreSubmitInfo<'_>> = None;
        let mut next = s.p_next as *const vk::BaseInStructure<'_>;
        while !next.is_null() {
            unsafe {
                if (*next).s_type == vk::StructureType::TIMELINE_SEMAPHORE_SUBMIT_INFO {
                    values = Some(&*(next as *const vk::TimelineSemaphoreSubmitInfo<'_>));
                }
                next = (*next).p_next;
            }
        }
        let value = |list: *const u64, n: u32, k: usize| -> u64 {
            if list.is_null() || k >= n as usize { 0 } else { unsafe { *list.add(k) } }
        };
        let mut w = Work { buffers: Vec::new(), waits: Vec::new(), signals: Vec::new() };
        for k in 0..s.wait_semaphore_count as usize {
            let v = values.map(|t| value(t.p_wait_semaphore_values, t.wait_semaphore_value_count, k)).unwrap_or(0);
            w.waits.extend(unsafe { timeline(*s.p_wait_semaphores.add(k), v) });
        }
        for k in 0..s.signal_semaphore_count as usize {
            let v = values.map(|t| value(t.p_signal_semaphore_values, t.signal_semaphore_value_count, k)).unwrap_or(0);
            w.signals.extend(unsafe { timeline(*s.p_signal_semaphores.add(k), v) });
        }
        for j in 0..s.command_buffer_count as usize {
            let cb = unsafe { *s.p_command_buffers.add(j) };
            w.buffers.extend(unsafe { object::<_, crate::cmd::CommandBuffer>(cb) }.map(|b| &*b));
        }
        work.push(w);
    }
    submit(dev, work, fence)
}

/// Synchronization 2's submit - DXVK's only one. Stage masks mean
/// nothing to an in-order queue; device indices nothing with one device.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkQueueSubmit2(
    q: vk::Queue, count: u32, submits: *const vk::SubmitInfo2<'_>, fence: vk::Fence,
) -> vk::Result {
    let Some(dev) = (unsafe { queue_device(q) }) else { return vk::Result::ERROR_DEVICE_LOST };
    let mut work = Vec::new();
    for i in 0..count as usize {
        let s = unsafe { &*submits.add(i) };
        let mut w = Work { buffers: Vec::new(), waits: Vec::new(), signals: Vec::new() };
        for k in 0..s.wait_semaphore_info_count as usize {
            let x = unsafe { &*s.p_wait_semaphore_infos.add(k) };
            w.waits.extend(unsafe { timeline(x.semaphore, x.value) });
        }
        for k in 0..s.signal_semaphore_info_count as usize {
            let x = unsafe { &*s.p_signal_semaphore_infos.add(k) };
            w.signals.extend(unsafe { timeline(x.semaphore, x.value) });
        }
        for j in 0..s.command_buffer_info_count as usize {
            let cb = unsafe { (*s.p_command_buffer_infos.add(j)).command_buffer };
            w.buffers.extend(unsafe { object::<_, crate::cmd::CommandBuffer>(cb) }.map(|b| &*b));
        }
        work.push(w);
    }
    submit(dev, work, fence)
}

/// No memory type here is lazily allocated, so nothing is ever committed
/// lazily: zero, as Vulkan defines it for such memory.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkGetDeviceMemoryCommitment(_d: vk::Device, _m: vk::DeviceMemory, out: *mut u64) {
    unsafe {
        if !out.is_null() {
            *out = 0;
        }
    }
}
