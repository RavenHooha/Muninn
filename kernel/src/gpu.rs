//! Programs and the graphics card.
//!
//! Until this, only the kernel drew - the desktop owns one channel, built
//! once at boot. A Vulkan driver is a program, and whatever it is built
//! from it needs the same five things from a kernel: a channel of its
//! own, memory the card can see, a way to hand the card work, a way to
//! know the work is done, and everything given back when it ends. Those
//! five are this file, and the system call that exposes them is thin.
//!
//! ## What a program gets
//!
//! `open` builds it a channel: its own address space on the card, with
//! page tables this kernel writes, an instance block from the
//! after-boot heap, and the graphics engine - the nine context buffers
//! the firmware asks for, promoted, and an AMPERE_B object with an
//! AMPERE_COMPUTE_B beside it on the same context - and a copy engine,
//! bound and scheduled. One per process. `info` says the objects'
//! class-engine ids, which a pushbuffer's SET_OBJECT names.
//!
//! `memory` gives it pages both sides can see: mapped into the program
//! at one address and into its channel's address space at another. They
//! cannot be the same number - a ring entry and a semaphore carry only
//! bits 32..39 of a card address, so everything the card fetches work
//! from has to sit below a terabyte, and a program's addresses start at
//! eight. The offset between the two is fixed and both are returned.
//!
//! `submit` puts a pushbuffer the program wrote on the ring, followed by
//! one of the kernel's own: a semaphore release with wait-for-idle that
//! writes the submission's number into a page the program cannot touch.
//! That number is the fence.
//!
//! Every change to a channel's page tables - memory given or taken back -
//! is followed by a TLB invalidate the kernel puts on the channel as a
//! submission of its own (MEM_OP_A..D, MMU_TLB_INVALIDATE, for this
//! channel's page directory), with a fence after it that the kernel
//! waits for before `memory` or `free` returns. Separate, because a
//! GPFIFO entry marked SYNC_PROCEED - which every entry here is - may be
//! fetched before the one ahead of it has finished: an invalidate in the
//! entry before a program's pushbuffer did not stop the card fetching
//! that pushbuffer through the stale translation. Waited for, because a
//! page given back must be gone from the card's TLB before the frame is
//! anyone else's.
//!
//! The card caches invalid entries too: NVIDIA's UVM says so in as many
//! words, and a walk to one page fetched its neighbour's empty entry in
//! the same line. That is the whole of the bug this replaced: a page
//! mapped beside a used one read as FAULT_PTE, every time. Two things
//! that looked like fixes were not tests. The firmware's
//! `NV0080_CTRL_CMD_DMA_INVALIDATE_TLB` returns NV_OK and does nothing
//! for an externally-owned address space - in NVIDIA's open RM it
//! invalidates only when its own page-table walker has a root, which a
//! space whose tables are ours never gives it (gpu_vaspace.c,
//! `gvaspaceInvalidateTlb`) - and it never reads its flags. And the
//! in-band invalidates were ordered by entry, not by completion.
//!
//! `map_window` puts a window's swapchain - the images the desktop's
//! compositor copies a pane from - into the channel, so the card draws
//! the window directly: no copy by the processor. `acquire` names an
//! image the program may draw into (neither the front nor the one being
//! copied); `present` makes a finished image the front once its fence
//! is reached - under FIFO after the last present was copied, which is
//! the frame's pacing at the panel's vblank - and returns without
//! waiting for its own copy, so the next frame is drawn meanwhile. A window that loses its surface - hidden,
//! released, destroyed - is taken out of every channel first.
//!
//! `wait` watches the fence. `close` - or the process ending - waits for
//! the card to finish, takes the channel down in reverse, and frees
//! every page.
//!
//! ## What a program is trusted with
//!
//! The channel is privileged, because MEM_OP needs that, so a program's
//! pushbuffer could say anything a privileged channel may. That is a
//! single-user system's bargain. The way past it: programs' channels
//! unprivileged, and the invalidates sent from a privileged channel of
//! the kernel's own - MEM_OP names the page directory it invalidates, so
//! one kernel channel can serve every program's address space.

use alloc::vec::Vec;
use core::sync::atomic::{fence, Ordering};
use x86_64::structures::paging::{FrameAllocator, FrameDeallocator, PhysFrame, Size4KiB};

use crate::dma::{Buffer, Caching};
use crate::gsp::alloc as rm;
use crate::gsp::alloc::{channel, copy_engine, vaspace};
use crate::gsp::gpfifo;

/// Channels at once, besides the desktop's.
pub const SLOTS: usize = 4;
/// The owner the kernel's own channel tests use, which no process id is.
pub const KERNEL: u64 = u64::MAX;

/// Where a program's card memory is, in the program: a gigabyte of its
/// own, above everything else the loader places.
pub const MEMORY_AT: u64 = crate::process::USER_BASE + 0x4000_0000;
pub const MEMORY_SPAN: u64 = 0x4000_0000;
/// Where the same pages are in the channel's address space. A program
/// address minus `USER_BASE` plus this; under a terabyte, so the card
/// can fetch pushbuffers from it.
pub const GPU_USER_BASE: u64 = 0x10_0000_0000;
/// The kernel's page in every channel's address space: the ring, the
/// kernel's own pushes, and the fence. Not mapped into the program.
const KERNEL_VA: u64 = 0x20_0000_0000;
/// Where window surface `k` sits in a channel's address space: under a
/// terabyte, like everything the card fetches or writes from a stream.
const fn window_va(k: usize) -> u64 {
    0x40_0000_0000 + k as u64 * 0x1_0000_0000
}
/// Where the graphics context's buffers sit in every channel's address
/// space, privileged: the engine reaches them as the firmware's agent.
const CONTEXT_VA: u64 = 0x30_0000_0000;
/// `NV2080_ENGINE_TYPE_GRAPHICS`: a channel bound here runs 3D work.
const ENGINE_GR: u32 = 1;
/// `NV906F_CTRL_CMD_GET_CLASS_ENGINEID`: an object's id for SET_OBJECT.
const GET_CLASS_ENGINEID: u32 = 0x906f_0101;

const RING_AT: usize = 0;
const RING_ENTRIES: u32 = 32;
const FENCE_AT: usize = 256;
const KPUSH_AT: usize = 1024;
/// One slot per submission, for its fence release. Reused every 48
/// submissions; the ring holds at most sixteen in flight (two entries
/// each), so a slot is never rewritten while the card might still read
/// it.
const KPUSH_SLOT: usize = 64;
const KPUSH_SLOTS: u32 = 48;

/// `NV906F_CTRL_CMD_GET_MMU_FAULT_INFO`: the channel's own fault record,
/// filled at RC time - address high/low, a type, a 32-byte name.
const GET_MMU_FAULT_INFO: u32 = 0x906f_0106;
/// Host methods, from NVIDIA's `clc56f.h` (MIT): MEM_OP_A..D at
/// 0x28..0x34. A: SYSMEMBAR bit 11. C: PDB bit 0 (0 one, 1 all),
/// ACK_TYPE GLOBALLY in 6:5, PDB_APERTURE 11:10 (2 system coherent),
/// PDB_ADDR_LO 31:12. D: PDB_ADDR_HI 26:0, OPERATION 31:27 with
/// MMU_TLB_INVALIDATE 9.
const MEM_OP_A: u32 = 0x28;
const SYSMEMBAR: u32 = 1 << 11;
const ACK_GLOBALLY: u32 = 1 << 5;
const PDB_SYS_COHERENT: u32 = 2 << 10;
const TLB_INVALIDATE: u32 = 9 << 27;

/// SEM_EXECUTE's RELEASE_WFI, bit 20: the release waits for the engines
/// to go idle, so the fence does not run ahead of the work before it.
const RELEASE_WFI: u32 = 1 << 20;

/// Why something was refused, in words the caller can print.
#[derive(Debug)]
pub enum Refusal {
    NoCard,
    NoSlot,
    NoChannel,
    NoMemory,
    Tables,
    Firmware(&'static str, u32),
    Range,
    Full,
    Timeout,
    /// A zero-timeout wait found the fence not yet passed: a poll's
    /// ordinary answer, never logged.
    NotYet,
}

impl core::fmt::Display for Refusal {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        match self {
            Refusal::NoCard => write!(f, "no card to talk to (no desktop on it this boot)"),
            Refusal::NoSlot => write!(f, "every channel slot is taken"),
            Refusal::NoChannel => write!(f, "no channel open for this owner"),
            Refusal::NoMemory => write!(f, "out of memory"),
            Refusal::Tables => write!(f, "the page tables would not build"),
            Refusal::Firmware(what, s) =>
                write!(f, "{}: {}", what, crate::commands::status_name(*s)),
            Refusal::Range => write!(f, "that is not memory this channel has"),
            Refusal::Full => write!(f, "the ring stayed full"),
            Refusal::Timeout => write!(f, "the fence did not arrive in time"),
            Refusal::NotYet => write!(f, "the fence has not passed yet"),
        }
    }
}

struct Memory {
    cpu: u64,
    gpu: u64,
    frames: Vec<PhysFrame<Size4KiB>>,
    /// The same pages seen again at other card addresses with another
    /// kind (`alias`): (card address, first page, pages).
    aliases: Vec<(u64, u64, u64)>,
}

impl Memory {
    fn bytes(&self) -> u64 {
        self.frames.len() as u64 * 0x1000
    }
}

pub struct Channel {
    owner: u64,
    slot: usize,
    instance_at: u64,
    userd: Buffer,
    method: Buffer,
    page: Buffer,
    tables: crate::nvmmu::Builder,
    table_memory: Vec<Buffer>,
    root: u64,
    /// The next ring entry to write, 0..RING_ENTRIES.
    put: u32,
    /// The last fence handed out.
    submitted: u32,
    memory: Vec<Memory>,
    /// How far into the program's memory region the next request goes.
    /// Bumped, never reused, so a freed address is never a live one.
    next: u64,
    /// The same for the alias region.
    alias_next: u64,
    usermode: u32,
    token: u32,
    /// The graphics context as promoted: (promote id, card memory,
    /// address in this space, bytes, initialised by the promote).
    context: Vec<(u16, u64, u64, u64, bool)>,
    /// The part of it that is this channel's own card memory - MAIN and
    /// PATCH. The rest is the boot channel's, shared.
    owned_context: Vec<u64>,
    /// SET_OBJECT's values for the 3D engine, the copy engine and
    /// compute.
    gr_class: u32,
    ce_class: u32,
    compute_class: u32,
    /// Window swapchains mapped in: (window handle, surface slot, pages
    /// an image, images).
    windows: Vec<(usize, usize, u64, usize)>,
}

// Device buffers hold raw addresses; one owner at a time behind the lock.
unsafe impl Send for Channel {}

static CHANNELS: spin::Mutex<[Option<Channel>; SLOTS]> =
    spin::Mutex::new([const { None }; SLOTS]);

/// A slot's handles: the address space, the channel, the copy engine and
/// the 3D object.
fn handles(slot: usize) -> (u32, u32, u32, u32) {
    let base = rm::OUR_PREFIX | (0x0200 + 0x10 * slot as u32);
    (base, base + 1, base + 2, base + 3)
}

/// A slot's compute object, the handle after the 3D object's.
fn compute_handle(slot: usize) -> u32 {
    handles(slot).3 + 1
}

fn host(bytes: usize, align: u64, caching: Caching) -> Option<Buffer> {
    let mut mapper = unsafe { crate::memory::page_table(crate::memory::phys_offset()) };
    let b = crate::dma::alloc(bytes, align, caching, &mut mapper)?;
    unsafe { core::ptr::write_bytes(b.at.as_mut_ptr::<u8>(), 0, b.len) };
    Some(b)
}

fn give_back(b: Buffer) {
    let mut mapper = unsafe { crate::memory::page_table(crate::memory::phys_offset()) };
    unsafe { crate::dma::free(b, &mut mapper) };
}

impl Channel {
    fn word(&self, at: usize) -> *mut u32 {
        unsafe { self.page.at.as_mut_ptr::<u8>().add(at) as *mut u32 }
    }

    fn fence_now(&self) -> u32 {
        unsafe { core::ptr::read_volatile(self.word(FENCE_AT)) }
    }

    fn gp_get(&self) -> u32 {
        unsafe {
            core::ptr::read_volatile(self.userd.at.as_mut_ptr::<u8>().add(gpfifo::GP_GET) as *const u32)
        }
    }

    /// Map pages into the channel's address space and write every table
    /// back out. The tables are small; rewriting them whole is what keeps
    /// the heap's copy and the card's copy from ever disagreeing.
    fn map(&mut self, gpu: u64, frames: &[PhysFrame<Size4KiB>]) -> bool {
        let pages: Vec<u64> = frames.iter().map(|f| f.start_address().as_u64()).collect();
        self.enter(gpu, &pages, crate::nvmmu::Aperture::SystemCoherent, true, false)
            && self.write_tables()
    }

    /// Page entries into the builder, not yet written out.
    fn enter(&mut self, gpu: u64, pages: &[u64], aperture: crate::nvmmu::Aperture,
             writable: bool, privileged: bool) -> bool {
        self.enter_kind(gpu, pages, aperture, writable, privileged, crate::nvmmu::KIND_GENERIC)
    }

    /// The same, the pages seen as `kind`.
    fn enter_kind(&mut self, gpu: u64, pages: &[u64], aperture: crate::nvmmu::Aperture,
                  writable: bool, privileged: bool, kind: u64) -> bool {
        let Channel { tables, table_memory, .. } = self;
        let mut place = |_level: usize, bytes: u64| -> Option<u64> {
            let b = host(bytes as usize, bytes, Caching::Uncached)?;
            let at = b.phys;
            table_memory.push(b);
            Some(at)
        };
        for (i, p) in pages.iter().enumerate() {
            if !tables.map_kind(gpu + i as u64 * 0x1000, *p, aperture, writable, privileged, kind, &mut place) {
                return false;
            }
        }
        true
    }

    /// The graphics context, the way every channel after the first gets
    /// one. MAIN and PATCH are the channel's own: card memory from the
    /// heap, zeroed (the heap hands out whatever its last owner left),
    /// initialised by the promote. The engine-wide buffers - bundle,
    /// page pool, attribute, RTV, the FECS event buffer and the
    /// priv-access map - are the boot channel's, which the firmware
    /// initialised once at the golden pass: mapped into this space and
    /// promoted by address alone. The unrestricted priv-access map is
    /// left out.
    ///
    /// The first version gave every channel all nine of its own and had
    /// the firmware initialise them, as the boot does for the first:
    /// INVALID_ARGUMENT, every time. NVIDIA's RM initialises the global
    /// buffers once per GPU and never again
    /// (`kgrctxPrepareInitializeCtxBuffer`: `if bInitialized return`),
    /// and nouveau's GSP path promotes later channels exactly so - which
    /// this project's own research notes said on 12/19.
    fn lay_out_the_context(&mut self, card: &crate::nvidia::Card) -> bool {
        use crate::gsp::control::gr;
        let (Some(sizes), Some(boot)) =
            (crate::commands::context_sizes(), crate::commands::boot_context()) else {
            return false;
        };
        let mut va = CONTEXT_VA;
        for (id, size, align, _, _) in sizes {
            if id == gr::ID_UNRESTRICTED {
                continue;
            }
            let own = id == gr::ID_MAIN || id == gr::ID_PATCH;
            let at = if own {
                let Some(at) = crate::commands::vram_take(size, align.max(0x1000),
                                                          "a program's graphics context") else {
                    return false;
                };
                self.owned_context.push(at);
                if !crate::gsp::regs::pramin::fill(card, at, size.next_multiple_of(4), 0) {
                    return false;
                }
                at
            } else {
                match boot.iter().find(|b| b.0 == id) {
                    Some(b) => b.1,
                    None => return false,
                }
            };
            let a = if id == gr::ID_ATTRIBUTE_CB { size.next_power_of_two() }
                    else { align.max(0x1000) };
            va = va.next_multiple_of(a);
            let pages: Vec<u64> = (0..size.div_ceil(0x1000)).map(|p| at + p * 0x1000).collect();
            // The priv-access map is read by the engine, never written.
            if !self.enter(va, &pages, crate::nvmmu::Aperture::Video,
                           id != gr::ID_PRIV_ACCESS, true) {
                return false;
            }
            self.context.push((id, at, va, size, own));
            va += pages.len() as u64 * 0x1000;
        }
        self.write_tables()
    }

    /// Every table written out, then read back word by word against the
    /// builder's copy: the boot learned that a table the builder and the
    /// resolver both vouch for can still be zeros where the card reads.
    fn write_tables(&mut self) -> bool {
        let memory = &self.table_memory;
        let find = |phys: u64| memory.iter().find(|b| b.phys == phys)
            .map(|b| b.at.as_mut_ptr::<u64>());
        let ok = self.tables.write_out(find).is_ok();
        fence(Ordering::SeqCst);
        let mut wrong = 0;
        for t in &self.tables.tables {
            if let Some(b) = memory.iter().find(|b| b.phys == t.at) {
                let at = b.at.as_mut_ptr::<u64>();
                for (i, e) in t.entries.iter().enumerate() {
                    if unsafe { core::ptr::read_volatile(at.add(i)) } != *e {
                        wrong += 1;
                    }
                }
            }
        }
        if wrong != 0 {
            crate::log_println!("  gpu: slot {}: {} table word(s) read back wrong", self.slot, wrong);
        }
        ok && wrong == 0
    }

    /// The leaf entry the builder holds for a card address, for the log.
    fn leaf(&self, gpu: u64) -> Option<u64> {
        let walk = &crate::nvmmu::SMALL_WALK;
        let level = walk.len() - 1;
        let above = walk[level].shift + walk[level].bits;
        let covers = gpu >> above << above;
        let t = self.tables.tables.iter().find(|t| t.level == level && t.covers == covers)?;
        t.entries.get(walk[level].index(gpu)).copied()
    }
}

/// The firmware's half of a channel, undone in reverse from however far
/// it got: 6 scheduled, 5 3D object (the promoted context goes with the
/// channel), 4 copy engine, 3 channel, 2 handed, 1 space.
/// True when every step said NV_OK.
/// `compute`: whether the compute object was made (a channel works
/// without one).
fn firmware_down(fw: &mut crate::commands::Firmware, slot: usize, reached: u8, compute: bool) -> bool {
    let (space, chan, copy, gr) = handles(slot);
    let mut clean = true;
    let mut check = |what: &str, s: u32| {
        if s != 0 {
            crate::log_println!("  gpu: slot {} teardown, {}: {}", slot, what,
                crate::commands::status_name(s));
            clean = false;
        }
    };
    if reached >= 7 {
        let mut p = [0u8; channel::SCHEDULE_BYTES];
        if let Some(n) = channel::schedule_params(&mut p, false) {
            check("the unschedule", fw.control(chan, channel::SCHEDULE, &p[..n]).0);
        }
    }
    if reached >= 6 && compute { check("the compute object", fw.free(compute_handle(slot))); }
    if reached >= 5 { check("the 3D object", fw.free(gr)); }
    if reached >= 4 { check("the copy engine", fw.free(copy)); }
    if reached >= 3 { check("the channel", fw.free(chan)); }
    if reached >= 2 { fw.take_back(space); }
    if reached >= 1 { check("the address space", fw.free(space)); }
    clean
}

/// Put entries on the ring - an optional pushbuffer, an optional TLB
/// invalidate ahead of it, and the kernel's fence after both - and ring
/// the doorbell. The caller has checked there is room. Returns the fence.
fn ring(ch: &mut Channel, card: &crate::nvidia::Card, user: Option<(u64, u32)>,
        invalidate: bool) -> u32 {
    let seq = ch.submitted.wrapping_add(1);
    let slot_at = KPUSH_AT + (seq % KPUSH_SLOTS) as usize * KPUSH_SLOT;
    let slot_va = KERNEL_VA + slot_at as u64;
    let mut entries: [(u64, u32); 3] = [(0, 0); 3];
    let mut n = 0;
    unsafe {
        if invalidate {
            // This channel's page directory alone (PDB_ONE is 0). Every
            // one (PDB_ALL) worked too on the card, and disturbs the
            // desktop's translations for nothing.
            let which = PDB_SYS_COHERENT | (ch.root as u32 & 0xffff_f000);
            let words = [gpfifo::header(MEM_OP_A, 4, 0), SYSMEMBAR, 0,
                         which | ACK_GLOBALLY,
                         TLB_INVALIDATE | ((ch.root >> 32) as u32 & 0x07ff_ffff)];
            for (i, w) in words.iter().enumerate() {
                core::ptr::write_volatile(ch.word(slot_at + 24 + i * 4), *w);
            }
            entries[n] = (slot_va + 24, words.len() as u32);
            n += 1;
        }
        if let Some(e) = user {
            entries[n] = e;
            n += 1;
        }
        let mut release = gpfifo::release(KERNEL_VA + FENCE_AT as u64, seq);
        release[5] |= RELEASE_WFI;
        for (i, w) in release.iter().enumerate() {
            core::ptr::write_volatile(ch.word(slot_at + i * 4), *w);
        }
        entries[n] = (slot_va, release.len() as u32);
        n += 1;
        for &(va, count) in &entries[..n] {
            let (lo, hi) = gpfifo::entry(va, count);
            let at = RING_AT + ch.put as usize * 8;
            core::ptr::write_volatile(ch.word(at), lo);
            core::ptr::write_volatile(ch.word(at + 4), hi);
            ch.put = (ch.put + 1) % RING_ENTRIES;
        }
        fence(Ordering::SeqCst);
        core::ptr::write_volatile(
            ch.userd.at.as_mut_ptr::<u8>().add(gpfifo::GP_PUT) as *mut u32, ch.put);
        fence(Ordering::SeqCst);
    }
    card.write(ch.usermode as u64 + crate::commands::DOORBELL_IN_USERMODE as u64, ch.token);
    ch.submitted = seq;
    seq
}

fn room(ch: &Channel) -> bool {
    (ch.put + RING_ENTRIES - ch.gp_get()) % RING_ENTRIES + 3 < RING_ENTRIES
}

/// The channel's TLB told its tables changed, and the telling finished:
/// a submission of its own - the invalidate, then a fence with wait for
/// idle - and its fence waited for here, with the lock held. It takes
/// microseconds; a channel that does not answer in a tenth of a second
/// has faulted, and is reported rather than waited on.
fn invalidate(ch: &mut Channel) -> Result<(), Refusal> {
    let card = crate::commands::desktop_card().ok_or(Refusal::NoCard)?;
    let began = crate::time::cycles();
    while !room(ch) {
        if crate::time::us_since(began) > 100_000 {
            return Err(Refusal::Full);
        }
        core::hint::spin_loop();
    }
    let seq = ring(ch, &card, None, true);
    while (ch.fence_now().wrapping_sub(seq) as i32) < 0 {
        if crate::time::us_since(began) > 100_000 {
            crate::log_println!("  gpu: slot {}'s TLB invalidate (fence {}) did not finish", ch.slot, seq);
            return Err(Refusal::Timeout);
        }
        core::hint::spin_loop();
    }
    Ok(())
}

/// What the channel itself recorded about a fault, said in the log: the
/// address the card could not reach, the type, and the firmware's name
/// for it. The firmware clears it on read.
fn say_the_fault_record(slot: usize) {
    let (_, chan, _, _) = handles(slot);
    let answer = crate::commands::with_firmware(|fw| fw.control(chan, GET_MMU_FAULT_INFO, &[0u8; 104]));
    match answer {
        Some((0, a)) if a.len() >= 44 => {
            let w = |at: usize| u32::from_le_bytes([a[at], a[at + 1], a[at + 2], a[at + 3]]);
            let va = ((w(0) as u64) << 32) | w(4) as u64;
            let mut name = [0u8; 32];
            let mut n = 0;
            for &b in &a[12..44] {
                if b == 0 { break; }
                name[n] = if (0x20..0x7f).contains(&b) { b } else { b'.' };
                n += 1;
            }
            crate::log_println!("  gpu: slot {}'s fault record: address {:#x}, type {} (\"{}\")",
                slot, va, w(8), core::str::from_utf8(&name[..n]).unwrap_or("?"));
        }
        Some((s, _)) => crate::log_println!("  gpu: slot {}'s fault record: {}", slot,
            crate::commands::status_name(s)),
        None => {}
    }
}

/// A channel for `owner`, or the one it has.
pub fn open(owner: u64) -> Result<usize, Refusal> {
    let mut all = CHANNELS.lock();
    if let Some(s) = all.iter().position(|c| c.as_ref().is_some_and(|c| c.owner == owner)) {
        return Ok(s);
    }
    let slot = all.iter().position(|c| c.is_none()).ok_or(Refusal::NoSlot)?;
    let (usermode, method_bytes, runlist) =
        crate::commands::channel_facts().ok_or(Refusal::NoCard)?;
    let card = crate::commands::desktop_card().ok_or(Refusal::NoCard)?;

    let (Some(userd), Some(method), Some(page)) = (
        host(512, 512, Caching::Uncached),
        host(method_bytes as usize, 4096, Caching::WriteBack),
        host(4096, 4096, Caching::Uncached),
    ) else {
        return Err(Refusal::NoMemory);
    };
    let instance_at = match crate::commands::vram_take(channel::INSTANCE_BYTES, 4096,
                                                       "a program's instance block") {
        Some(at) if crate::gsp::regs::pramin::fill(&card, at, channel::INSTANCE_BYTES, 0) => at,
        Some(at) => {
            crate::commands::vram_give(at);
            for b in [userd, method, page] { give_back(b); }
            return Err(Refusal::NoMemory);
        }
        None => {
            for b in [userd, method, page] { give_back(b); }
            return Err(Refusal::NoMemory);
        }
    };
    let id = slot as u32 + 1;
    let mut ch = Channel {
        owner, slot, instance_at, userd, method, page,
        tables: crate::nvmmu::Builder::new(false),
        table_memory: Vec::new(),
        root: 0, put: 0, submitted: 0, 
        memory: Vec::new(), next: 0, alias_next: 0, usermode,
        token: (runlist << 16) | id,
        context: Vec::new(), owned_context: Vec::new(), gr_class: 0, ce_class: 0, compute_class: 0,
        windows: Vec::new(),
    };
    let kernel_page: PhysFrame<Size4KiB> =
        PhysFrame::containing_address(x86_64::PhysAddr::new(ch.page.phys));
    let mapped = ch.map(KERNEL_VA, &[kernel_page]);
    match ch.tables.root() {
        Some(r) if mapped && ch.tables.resolve(KERNEL_VA) == Some(ch.page.phys) => ch.root = r,
        _ => {
            discard(ch);
            return Err(Refusal::Tables);
        }
    }
    if !ch.lay_out_the_context(&card) {
        discard(ch);
        return Err(Refusal::NoMemory);
    }

    let (space, chan, copy, gr) = handles(slot);
    let built = crate::commands::with_firmware(|fw| -> Result<(), Refusal> {
        let mut reached = 0u8;
        let mut compute = false;
        let r = (|| {
            let mut p = [0u8; vaspace::BYTES];
            let n = vaspace::build(&mut p, vaspace::IS_EXTERNALLY_OWNED).ok_or(Refusal::Tables)?;
            let s = fw.make(rm::OUR_DEVICE, space, rm::FERMI_VASPACE_A, &p[..n]);
            if s != 0 { return Err(Refusal::Firmware("the address space", s)); }
            reached = 1;
            if !fw.hand_over(ch.root, space) {
                return Err(Refusal::Firmware("the page directory", u32::MAX));
            }
            reached = 2;
            let setup = channel::Setup {
                vaspace: space,
                ring_va: KERNEL_VA + RING_AT as u64,
                ring_entries: RING_ENTRIES,
                instance_at: ch.instance_at,
                userd_at: ch.userd.phys,
                method_at: ch.method.phys,
                method_bytes: ch.method.len as u64,
                engine: ENGINE_GR,
                id,
            };
            let mut p = [0u8; channel::BYTES];
            let n = channel::build(&mut p, &setup).ok_or(Refusal::Tables)?;
            let s = fw.make(rm::OUR_DEVICE, chan, rm::AMPERE_CHANNEL_GPFIFO_A, &p[..n]);
            if s != 0 { return Err(Refusal::Firmware("the channel", s)); }
            reached = 3;
            let mut p = [0u8; copy_engine::BYTES];
            let n = copy_engine::build(&mut p, rm::ENGINE_COPY0).ok_or(Refusal::Tables)?;
            let s = fw.make(chan, copy, rm::AMPERE_DMA_COPY_B, &p[..n]);
            if s != 0 { return Err(Refusal::Firmware("the copy engine", s)); }
            reached = 4;
            // The context, promoted in one call: MAIN and PATCH by
            // physical address, to be initialised; the shared buffers by
            // address alone. Refused, it is asked again one buffer at a
            // time so the log names the one the firmware will not take -
            // for the diagnosis only; nothing is retried differently.
            {
                use crate::gsp::control::gr as g;
                let promote = |fw: &mut crate::commands::Firmware,
                               entries: &[(u16, u64, u64, u64, bool)]| -> u32 {
                    let mut p = [0u8; g::PROMOTE_BYTES];
                    if g::begin(&mut p, rm::OUR_CLIENT, chan, entries.len() as u32).is_none() {
                        return u32::MAX;
                    }
                    for (n, e) in entries.iter().enumerate() {
                        g::entry(&mut p, n, e.0, e.1, e.2, e.3, e.4);
                    }
                    fw.control(rm::OUR_SUBDEVICE, g::PROMOTE_CTX, &p).0
                };
                let entries = ch.context.clone();
                let s = promote(fw, &entries);
                if s != 0 {
                    for e in &entries {
                        let one = promote(fw, core::slice::from_ref(e));
                        crate::log_println!("  gpu: slot {} buffer {} ({} KiB at {:#x}, address \
                            {:#x}, {}) alone: {}", slot, e.0, e.3 >> 10, e.1, e.2,
                            if e.4 { "initialised" } else { "address only" },
                            crate::commands::status_name(one));
                    }
                    return Err(Refusal::Firmware("the context promote", s));
                }
            }
            // The 3D object: no parameters; the firmware builds the
            // golden context image as it makes it.
            let s = fw.make(chan, gr, rm::AMPERE_B, &[]);
            if s != 0 { return Err(Refusal::Firmware("the 3D object", s)); }
            reached = 5;
            // Compute beside it, on the same context: no parameters, as
            // the firmware-era dispatch made it (OBSERVED, 2026-12-20).
            // Refused, the channel goes on without: graphics does not
            // need it, and the driver then offers no compute pipelines.
            let s = fw.make(chan, compute_handle(slot), rm::AMPERE_COMPUTE_B, &[]);
            if s == 0 {
                compute = true;
            } else {
                crate::log_println!("  gpu: slot {} has no compute object: {}", slot,
                    crate::commands::status_name(s));
            }
            reached = 6;
            let mut p = [0u8; channel::BIND_BYTES];
            let n = channel::bind_params(&mut p, ENGINE_GR).ok_or(Refusal::Tables)?;
            let (s, _) = fw.control(chan, channel::BIND, &p[..n]);
            if s != 0 { return Err(Refusal::Firmware("the bind", s)); }
            let mut p = [0u8; channel::SCHEDULE_BYTES];
            let n = channel::schedule_params(&mut p, true).ok_or(Refusal::Tables)?;
            let (s, _) = fw.control(chan, channel::SCHEDULE, &p[..n]);
            if s != 0 { return Err(Refusal::Firmware("the schedule", s)); }
            reached = 7;
            // What a pushbuffer's SET_OBJECT says for each engine.
            let id_of = |fw: &mut crate::commands::Firmware, object: u32| {
                let mut p = [0u8; 16];
                p[..4].copy_from_slice(&object.to_le_bytes());
                match fw.control(chan, GET_CLASS_ENGINEID, &p) {
                    (0, a) if a.len() >= 8 => Ok(u32::from_le_bytes([a[4], a[5], a[6], a[7]])),
                    (s, _) => Err(Refusal::Firmware("the class-engine id", s)),
                }
            };
            ch.gr_class = id_of(fw, gr)?;
            ch.ce_class = id_of(fw, copy)?;
            if compute {
                ch.compute_class = id_of(fw, compute_handle(slot))?;
            }
            Ok(())
        })();
        if r.is_err() {
            firmware_down(fw, slot, reached, compute);
        }
        r
    });
    match built {
        Some(Ok(())) => {
            all[slot] = Some(ch);
            Ok(slot)
        }
        Some(Err(why)) => {
            discard(ch);
            Err(why)
        }
        None => {
            discard(ch);
            Err(Refusal::NoCard)
        }
    }
}

/// Everything a channel holds on the host and the card, given back. Only
/// once the firmware has let go of it, or never had it.
fn discard(ch: Channel) {
    let Channel { instance_at, userd, method, page, table_memory, memory, owner, owned_context, .. } = ch;
    for at in owned_context {
        crate::commands::vram_give(at);
    }
    let here = crate::process::current().map(|p| p.id) == Some(owner);
    for m in memory {
        if here {
            unsafe { crate::user::unmap_view(m.cpu, m.frames.len() as u64) };
        }
        for f in m.frames {
            unsafe { crate::memory::GlobalFrames.deallocate_frame(f) };
        }
    }
    for b in [userd, method, page] { give_back(b); }
    for b in table_memory { give_back(b); }
    crate::commands::vram_give(instance_at);
}

/// Pages for `owner`'s channel: (program address, card address).
pub fn memory(owner: u64, bytes: u64) -> Result<(u64, u64), Refusal> {
    if bytes == 0 || owner == KERNEL {
        return Err(Refusal::Range);
    }
    let mut all = CHANNELS.lock();
    let ch = all.iter_mut().flatten().find(|c| c.owner == owner).ok_or(Refusal::NoChannel)?;
    let pages = bytes.div_ceil(0x1000);
    if ch.next + pages * 0x1000 > MEMORY_SPAN {
        return Err(Refusal::NoMemory);
    }
    let mut frames = Vec::with_capacity(pages as usize);
    for _ in 0..pages {
        match crate::memory::GlobalFrames.allocate_frame() {
            Some(f) => {
                unsafe {
                    let at = crate::memory::phys_offset() + f.start_address().as_u64();
                    core::ptr::write_bytes(at.as_mut_ptr::<u8>(), 0, 0x1000);
                }
                frames.push(f);
            }
            None => {
                for f in frames { unsafe { crate::memory::GlobalFrames.deallocate_frame(f) }; }
                return Err(Refusal::NoMemory);
            }
        }
    }
    let cpu = MEMORY_AT + ch.next;
    let gpu = cpu - crate::process::USER_BASE + GPU_USER_BASE;
    // Marked shared in the program's tables, so the process ending does
    // not free them under the card: `close_all` does, after the channel
    // is down.
    if !unsafe { crate::user::map_frames_at(&frames, cpu) } {
        for f in frames { unsafe { crate::memory::GlobalFrames.deallocate_frame(f) }; }
        return Err(Refusal::NoMemory);
    }
    let mapped = ch.map(gpu, &frames);
    crate::log_println!("  gpu: slot {} maps {} page(s): program {:#x}, card {:#x} -> {:#x}, \
        leaf entry {:#018x}, resolves to {:x?}, {} table(s)", ch.slot, pages, cpu, gpu,
        frames[0].start_address().as_u64(), ch.leaf(gpu).unwrap_or(0),
        ch.tables.resolve(gpu), ch.tables.tables.len());
    if !mapped {
        unsafe { crate::user::unmap_view(cpu, pages) };
        for f in frames { unsafe { crate::memory::GlobalFrames.deallocate_frame(f) }; }
        return Err(Refusal::Tables);
    }
    ch.next += pages * 0x1000;
    ch.memory.push(Memory { cpu, gpu, frames, aliases: Vec::new() });
    // Mapped, but the card may hold the old tables: told before the
    // program can submit anything that uses this.
    invalidate(ch)?;
    Ok((cpu, gpu))
}

/// Wait, without the lock held across the wait, until `owner`'s fence
/// reaches `seq`. Polls the fence page; the card writes it in host
/// memory, so there is nothing to read across the bus.
///
/// A timeout of zero is a question, not a wait - `vkGetFenceStatus`,
/// and the first look `vkWaitForFences` takes - so "not yet" is the
/// answer, said to nobody. It used to go through the loop once and,
/// when the fence had not passed in that microsecond, log a timeout and
/// ask the firmware for the channel's fault record: a firmware call and
/// two lines of alarm for an ordinary "not yet" (the D3DTEST boot of
/// 2026-12-22, "fence 11 not reached in 0 ms", fault record NONE). A
/// wait that gives up after a real timeout still says so, loudly.
pub fn wait(owner: u64, seq: u32, timeout_ms: u64) -> Result<(), Refusal> {
    let began = crate::time::cycles();
    loop {
        let slot = {
            let all = CHANNELS.lock();
            let ch = all.iter().flatten().find(|c| c.owner == owner).ok_or(Refusal::NoChannel)?;
            if (ch.fence_now().wrapping_sub(seq) as i32) >= 0 {
                return Ok(());
            }
            ch.slot
        };
        if timeout_ms == 0 {
            return Err(Refusal::NotYet);
        }
        // A program that has been ended does not need its answer, and
        // the end of its process waits for this thread to come back.
        if crate::process::ending() {
            return Err(Refusal::Timeout);
        }
        if crate::time::us_since(began) > timeout_ms * 1000 {
            crate::log_println!("  gpu: slot {} fence {} not reached in {} ms", slot, seq, timeout_ms);
            say_the_fault_record(slot);
            return Err(Refusal::Timeout);
        }
        crate::thread::yield_now();
    }
}

/// Give back pages from `memory`. The card is waited for first: nothing
/// it might still be reading is freed. Then the tables change, the TLB
/// is invalidated and that is waited for, and only then do the frames
/// go back - the card can no longer reach them.
pub fn free(owner: u64, cpu: u64) -> Result<(), Refusal> {
    let seq = {
        let all = CHANNELS.lock();
        let ch = all.iter().flatten().find(|c| c.owner == owner).ok_or(Refusal::NoChannel)?;
        if !ch.memory.iter().any(|m| m.cpu == cpu) {
            return Err(Refusal::Range);
        }
        ch.submitted
    };
    wait(owner, seq, 2000)?;
    let mut all = CHANNELS.lock();
    let ch = all.iter_mut().flatten().find(|c| c.owner == owner).ok_or(Refusal::NoChannel)?;
    let i = ch.memory.iter().position(|m| m.cpu == cpu).ok_or(Refusal::Range)?;
    let m = ch.memory.remove(i);
    for p in 0..m.frames.len() as u64 {
        ch.tables.unmap(m.gpu + p * 0x1000);
    }
    for &(at, _, pages) in &m.aliases {
        for p in 0..pages {
            ch.tables.unmap(at + p * 0x1000);
        }
    }
    ch.write_tables();
    unsafe { crate::user::unmap_view(m.cpu, m.frames.len() as u64) };
    // If the card cannot be told, the frames are kept: a leak, not a
    // stranger's memory written by a translation the card still holds.
    if let Err(why) = invalidate(ch) {
        core::mem::forget(m);
        return Err(why);
    }
    for f in m.frames {
        unsafe { crate::memory::GlobalFrames.deallocate_frame(f) };
    }
    Ok(())
}

/// Where a channel's aliases go: right after the card's view of the
/// program's memory region (which starts `MEMORY_AT - USER_BASE` into
/// the card's user range), in sixteen gigabytes of their own, under a
/// terabyte like everything else.
const ALIAS_BASE: u64 = MEMORY_AT - crate::process::USER_BASE + GPU_USER_BASE + MEMORY_SPAN;
const ALIAS_SPAN: u64 = 0x4_0000_0000;
const _: () = assert!(ALIAS_BASE >= MEMORY_AT - crate::process::USER_BASE + GPU_USER_BASE + MEMORY_SPAN
                      && ALIAS_BASE + ALIAS_SPAN <= KERNEL_VA);

/// Pages of `owner`'s memory - `bytes` from program address `cpu`, both
/// whole pages - mapped again at a new card address with PTE kind
/// `kind`: the card address. What a depth image needs, which NVK binds
/// with its format's kind: the program's view, and its first card
/// address, stay as they were (generic memory), and the image is drawn
/// through the new one. Bumped like `memory`, never reused.
pub fn alias(owner: u64, cpu: u64, bytes: u64, kind: u64) -> Result<u64, Refusal> {
    if bytes == 0 || cpu % 0x1000 != 0 || !crate::nvmmu::kind_allowed(kind) {
        return Err(Refusal::Range);
    }
    let pages = bytes.div_ceil(0x1000);
    let mut all = CHANNELS.lock();
    let ch = all.iter_mut().flatten().find(|c| c.owner == owner).ok_or(Refusal::NoChannel)?;
    let i = ch.memory.iter()
        .position(|m| cpu >= m.cpu && cpu + pages * 0x1000 <= m.cpu + m.bytes())
        .ok_or(Refusal::Range)?;
    if ch.alias_next + pages * 0x1000 > ALIAS_SPAN {
        return Err(Refusal::NoMemory);
    }
    let first = (cpu - ch.memory[i].cpu) / 0x1000;
    let frames: Vec<u64> = ch.memory[i].frames[first as usize..(first + pages) as usize].iter()
        .map(|f| f.start_address().as_u64()).collect();
    let gpu = ALIAS_BASE + ch.alias_next;
    if !(ch.enter_kind(gpu, &frames, crate::nvmmu::Aperture::SystemCoherent, true, false, kind)
         && ch.write_tables())
    {
        return Err(Refusal::Tables);
    }
    ch.alias_next += pages * 0x1000;
    ch.memory[i].aliases.push((gpu, first, pages));
    crate::log_println!("  gpu: slot {} sees {} page(s) of {:#x} again at card {:#x}, kind {:#x}, leaf {:#018x}",
                        ch.slot, pages, cpu, gpu, kind, ch.leaf(gpu).unwrap_or(0));
    invalidate(ch)?;
    Ok(gpu)
}

/// An alias taken back, once the card has finished with what was
/// submitted before: its entries gone and the TLB told. The pages stay
/// the memory's.
pub fn unalias(owner: u64, gpu: u64) -> Result<(), Refusal> {
    let seq = {
        let all = CHANNELS.lock();
        let ch = all.iter().flatten().find(|c| c.owner == owner).ok_or(Refusal::NoChannel)?;
        if !ch.memory.iter().any(|m| m.aliases.iter().any(|a| a.0 == gpu)) {
            return Err(Refusal::Range);
        }
        ch.submitted
    };
    wait(owner, seq, 2000)?;
    let mut all = CHANNELS.lock();
    let ch = all.iter_mut().flatten().find(|c| c.owner == owner).ok_or(Refusal::NoChannel)?;
    let mut pages = 0;
    for m in ch.memory.iter_mut() {
        if let Some(k) = m.aliases.iter().position(|a| a.0 == gpu) {
            pages = m.aliases.remove(k).2;
        }
    }
    for p in 0..pages {
        ch.tables.unmap(gpu + p * 0x1000);
    }
    ch.write_tables();
    invalidate(ch)
}

/// Put `words` of pushbuffer at card address `gpu` on `owner`'s ring,
/// with the kernel's fence after it. No pushbuffer (`words` 0) is just
/// the fence. Returns the fence's number.
pub fn submit(owner: u64, gpu: u64, words: u32) -> Result<u32, Refusal> {
    let card = crate::commands::desktop_card().ok_or(Refusal::NoCard)?;
    let began = crate::time::cycles();
    let mut all = loop {
        let all = CHANNELS.lock();
        let ch = all.iter().flatten().find(|c| c.owner == owner).ok_or(Refusal::NoChannel)?;
        if room(ch) {
            break all;
        }
        drop(all);
        if crate::time::us_since(began) > 1_000_000 {
            return Err(Refusal::Full);
        }
        crate::thread::yield_now();
    };
    let ch = all.iter_mut().flatten().find(|c| c.owner == owner).ok_or(Refusal::NoChannel)?;
    if words != 0 {
        let end = gpu.checked_add(words as u64 * 4).ok_or(Refusal::Range)?;
        if words >= 1 << 21
            || !ch.memory.iter().any(|m| gpu >= m.gpu && end <= m.gpu + m.bytes())
        {
            return Err(Refusal::Range);
        }
    }
    Ok(ring(ch, &card, (words != 0).then_some((gpu, words)), false))
}

/// A window's swapchain into `owner`'s channel: (card address of image
/// 0, pitch in bytes, width, height, images, card bytes from one image to
/// the next). The window must be the caller's and shown on the desktop -
/// a surface is what a pane is made of. From here on its presents copy
/// nothing; the card's drawing is the picture.
pub fn map_window(owner: u64, handle: usize)
    -> Result<(u64, u32, u32, u32, u32, u64), Refusal>
{
    use x86_64::structures::paging::mapper::Translate;
    let (k, images, len, stride, width, height) =
        crate::window::surface_for(handle, owner).ok_or(Refusal::Range)?;
    let mapper = unsafe { crate::memory::page_table(crate::memory::phys_offset()) };
    let mut all_pages: Vec<Vec<u64>> = Vec::new();
    for addr in images.iter().take_while(|a| **a != 0) {
        let pages: Vec<u64> = (0..len.div_ceil(0x1000) as u64)
            .map(|p| mapper.translate_addr(x86_64::VirtAddr::new(*addr as u64 + p * 0x1000))
                .map(|a| a.as_u64()))
            .collect::<Option<Vec<u64>>>()
            .ok_or(Refusal::Tables)?;
        all_pages.push(pages);
    }
    let count = all_pages.len();
    {
        let mut all = CHANNELS.lock();
        let ch = all.iter_mut().flatten().find(|c| c.owner == owner).ok_or(Refusal::NoChannel)?;
        if !ch.windows.iter().any(|w| w.1 == k) {
            for (j, pages) in all_pages.iter().enumerate() {
                if !ch.enter(window_va(k) + j as u64 * crate::window::IMAGE_STRIDE, pages,
                             crate::nvmmu::Aperture::SystemCoherent, true, false) {
                    return Err(Refusal::Tables);
                }
            }
            if !ch.write_tables() {
                return Err(Refusal::Tables);
            }
            invalidate(ch)?;
            let pages = all_pages.first().map(|p| p.len()).unwrap_or(0) as u64;
            ch.windows.push((handle, k, pages, count));
            SEEN[k].store(0, Ordering::Relaxed);
            crate::log_println!("  gpu: slot {} draws window {} directly: surface {}, {} image(s) \
                of {} pages at card {:#x}, {}x{} at pitch {}", ch.slot, handle, k, count, pages,
                window_va(k), width, height, stride * 4);
        }
    }
    crate::window::set_gpu_drawn(handle, true);
    Ok((window_va(k), (stride * 4) as u32, width as u32, height as u32, count as u32,
        crate::window::IMAGE_STRIDE))
}

/// The window's slot and its image count, for a channel that mapped it.
fn swapchain_of(owner: u64, handle: usize) -> Result<(usize, usize), Refusal> {
    let all = CHANNELS.lock();
    let ch = all.iter().flatten().find(|c| c.owner == owner).ok_or(Refusal::NoChannel)?;
    ch.windows.iter().find(|w| w.0 == handle).map(|w| (w.1, w.3)).ok_or(Refusal::Range)
}

/// An image of `handle`'s swapchain the program may draw into now: not
/// the front, not the one the compositor is reading. With one image,
/// that image once the compositor is not reading it.
pub fn acquire(owner: u64, handle: usize, timeout_ms: u64) -> Result<usize, Refusal> {
    let (k, count) = swapchain_of(owner, handle)?;
    let began = crate::time::cycles();
    loop {
        let s = crate::window::SWAP[k].load(Ordering::Acquire);
        let (f, r) = (crate::window::front(s), crate::window::reading(s));
        if count == 1 {
            if r != 0 {
                PACE.note_acquire(began);
                return Ok(0);
            }
        } else if let Some(j) = (0..count).find(|&j| j != f && j != r) {
            PACE.note_acquire(began);
            return Ok(j);
        }
        if crate::time::us_since(began) > timeout_ms * 1000 || crate::process::ending() {
            return Err(Refusal::Timeout);
        }
        crate::thread::yield_now();
    }
}

/// `image` of `handle`'s swapchain holds a finished frame once fence
/// `fence` is reached: it becomes the front. FIFO first waits until the
/// last present has been copied, so every frame is shown; mailbox does
/// not, and the newest wins. Returns without waiting for this frame's
/// own copy - the next is drawn while it happens. The value is the
/// damage count this present made.
pub fn present(owner: u64, handle: usize, image: usize, fence: u32, fifo: bool)
    -> Result<u64, Refusal>
{
    let (k, count) = swapchain_of(owner, handle)?;
    if image >= count {
        return Err(Refusal::Range);
    }
    let t0 = crate::time::cycles();
    wait(owner, fence, 1000)?;
    let t1 = crate::time::cycles();
    if fifo {
        let last = crate::window::LAST_PRESENT[k].load(Ordering::Acquire);
        let began = crate::time::cycles();
        while last != 0 {
            let staged = crate::window::WIN_STAGED[k].load(Ordering::Acquire);
            if staged != u64::MAX && staged >= last {
                break;
            }
            if crate::time::us_since(began) > 200_000 {
                return Err(Refusal::Timeout);
            }
            crate::commands::hurry();
            crate::thread::yield_now();
        }
    }
    // The front first, the damage second: a copy chosen in between
    // carries the new image under the old count, and is copied again -
    // never the old image under the new count.
    let n = SEEN[k].fetch_add(1, Ordering::Relaxed) + 1;
    if matches!(n, 1 | 2 | 3 | 60 | 600) {
        say_the_picture(owner, handle, image, n);
    }
    let t2 = crate::time::cycles();
    crate::window::flip(k, image);
    crate::commands::hurry();
    crate::window::present(handle);
    let made = crate::window::WIN_GEN[k].load(Ordering::Acquire);
    crate::window::LAST_PRESENT[k].store(made, Ordering::Release);
    PACE.note_present(t0, t1, t2);
    Ok(made)
}

/// Presents seen on each surface since its swapchain was mapped.
static SEEN: [core::sync::atomic::AtomicU64; crate::window::SURFACES] =
    [const { core::sync::atomic::AtomicU64::new(0) }; crate::window::SURFACES];

/// What a presented frame actually holds, read back from the image once
/// its fence has passed: a corner, the centre and a point between - so a
/// window that looks empty says whether the program's clear, its draw or
/// the copy into the swapchain is what is missing. Said for a few
/// presents only; each is three reads of memory the kernel already has.
fn say_the_picture(owner: u64, handle: usize, image: usize, n: u64) {
    let Some((k, images, len, stride, width, height)) = crate::window::surface_for(handle, owner) else {
        return;
    };
    let Some(&base) = images.get(image).filter(|a| **a != 0) else { return };
    let at = |x: usize, y: usize| -> Option<u32> {
        let off = (y * stride + x) * 4;
        if x >= width || y >= height || off + 4 > len {
            return None;
        }
        Some(unsafe { core::ptr::read_volatile((base + off) as *const u32) })
    };
    let rgb = |p: Option<u32>| match p {
        Some(v) => alloc::format!("{} {} {} (a {})", (v >> 16) & 0xff, (v >> 8) & 0xff, v & 0xff, v >> 24),
        None => alloc::string::String::from("outside"),
    };
    crate::log_println!("  gpu: surface {} present {} (image {}): corner rgb {}, centre {}, a quarter in {}",
        k, n, image, rgb(at(8, 8)), rgb(at(width / 2, height / 2)), rgb(at(width / 4, height / 2)));
}

/// Where a presenting program's time goes, said in the log every five
/// seconds while it presents: how long the fence and the FIFO waits
/// took, how long acquires waited, how far apart presents were and how
/// many gaps were longer than a vblank and a half - and which core the
/// program ran on. Measured because a guess about it was wrong once.
struct Pace {
    since: core::sync::atomic::AtomicU64,
    presents: core::sync::atomic::AtomicU64,
    fence_us: core::sync::atomic::AtomicU64,
    fifo_us: core::sync::atomic::AtomicU64,
    fifo_max: core::sync::atomic::AtomicU64,
    acquire_us: core::sync::atomic::AtomicU64,
    acquire_max: core::sync::atomic::AtomicU64,
    last: core::sync::atomic::AtomicU64,
    slow_gaps: core::sync::atomic::AtomicU64,
    gap_max: core::sync::atomic::AtomicU64,
}

static PACE: Pace = Pace {
    since: core::sync::atomic::AtomicU64::new(0),
    presents: core::sync::atomic::AtomicU64::new(0),
    fence_us: core::sync::atomic::AtomicU64::new(0),
    fifo_us: core::sync::atomic::AtomicU64::new(0),
    fifo_max: core::sync::atomic::AtomicU64::new(0),
    acquire_us: core::sync::atomic::AtomicU64::new(0),
    acquire_max: core::sync::atomic::AtomicU64::new(0),
    last: core::sync::atomic::AtomicU64::new(0),
    slow_gaps: core::sync::atomic::AtomicU64::new(0),
    gap_max: core::sync::atomic::AtomicU64::new(0),
};

impl Pace {
    fn note_acquire(&self, began: u64) {
        let us = crate::time::us_since(began);
        self.acquire_us.fetch_add(us, Ordering::Relaxed);
        self.acquire_max.fetch_max(us, Ordering::Relaxed);
    }

    fn note_present(&self, t0: u64, t1: u64, t2: u64) {
        let fence = crate::time::us_since(t0).saturating_sub(crate::time::us_since(t1));
        let fifo = crate::time::us_since(t1).saturating_sub(crate::time::us_since(t2));
        self.fence_us.fetch_add(fence, Ordering::Relaxed);
        self.fifo_us.fetch_add(fifo, Ordering::Relaxed);
        self.fifo_max.fetch_max(fifo, Ordering::Relaxed);
        let now = crate::time::cycles();
        let last = self.last.swap(now, Ordering::Relaxed);
        if last != 0 {
            let gap = crate::time::us_since(last);
            self.gap_max.fetch_max(gap, Ordering::Relaxed);
            if gap > 9_100 {
                self.slow_gaps.fetch_add(1, Ordering::Relaxed);
            }
        }
        let n = self.presents.fetch_add(1, Ordering::Relaxed) + 1;
        let since = self.since.load(Ordering::Relaxed);
        if since == 0 {
            self.since.store(now, Ordering::Relaxed);
        } else if crate::time::ms_since(since) >= 5000 {
            let take = |a: &core::sync::atomic::AtomicU64| a.swap(0, Ordering::Relaxed);
            crate::log_println!("  gpu pacing: {} presents in {} ms on core {}; fence {} us \
                average; FIFO wait {} us average, {} at most; acquire {} us average, {} at \
                most; {} gaps over 9.1 ms, the longest {} us", n,
                crate::time::ms_since(since), crate::percpu::core_index(),
                take(&self.fence_us) / n, take(&self.fifo_us) / n, take(&self.fifo_max),
                take(&self.acquire_us) / n, take(&self.acquire_max),
                take(&self.slow_gaps), take(&self.gap_max));
            self.presents.store(0, Ordering::Relaxed);
            self.since.store(crate::time::cycles(), Ordering::Relaxed);
        }
    }
}

/// Surface `k` is leaving whichever window had it: every image out of
/// every channel it was mapped into, the TLB told, before the slot can
/// be anyone else's. Called by the window code with none of its own
/// locks held.
pub fn forget_surface(k: usize) {
    let mut all = CHANNELS.lock();
    for ch in all.iter_mut().flatten() {
        let Some(i) = ch.windows.iter().position(|w| w.1 == k) else { continue };
        let (_, _, pages, count) = ch.windows.remove(i);
        for j in 0..count as u64 {
            for p in 0..pages {
                ch.tables.unmap(window_va(k) + j * crate::window::IMAGE_STRIDE + p * 0x1000);
            }
        }
        ch.write_tables();
        if let Err(why) = invalidate(ch) {
            crate::log_println!("  gpu: slot {} could not drop surface {} from its TLB: {}",
                ch.slot, k, why);
        }
    }
}

/// The class-engine ids `owner`'s pushbuffers name in SET_OBJECT: the 3D
/// engine's, the copy engine's, compute's.
pub fn info(owner: u64) -> Result<(u32, u32, u32), Refusal> {
    let all = CHANNELS.lock();
    let ch = all.iter().flatten().find(|c| c.owner == owner).ok_or(Refusal::NoChannel)?;
    Ok((ch.gr_class, ch.ce_class, ch.compute_class))
}

/// Take `owner`'s channel down: the card finishes, the firmware lets
/// go, and every page comes back. When the firmware will not let go of
/// something, the memory is kept rather than freed under it.
pub fn close(owner: u64) -> Result<(), Refusal> {
    let seq = {
        let all = CHANNELS.lock();
        let ch = all.iter().flatten().find(|c| c.owner == owner).ok_or(Refusal::NoChannel)?;
        ch.submitted
    };
    // Waited for, but not required: a channel that faulted never
    // reaches its fence, and once the firmware has freed it the card
    // cannot reach its memory either way.
    let _ = wait(owner, seq, 2000);
    let ch = {
        let mut all = CHANNELS.lock();
        let s = all.iter().position(|c| c.as_ref().is_some_and(|c| c.owner == owner))
            .ok_or(Refusal::NoChannel)?;
        all[s].take().ok_or(Refusal::NoChannel)?
    };
    for (handle, _, _, _) in &ch.windows {
        crate::window::set_gpu_drawn(*handle, false);
    }
    let made = ch.compute_class != 0;
    let clean = crate::commands::with_firmware(|fw| firmware_down(fw, ch.slot, 7, made))
        .unwrap_or(false);
    if clean {
        discard(ch);
        Ok(())
    } else {
        // Something the firmware still holds may point at it: never
        // freed. Which step refused is in the log.
        core::mem::forget(ch);
        Err(Refusal::Firmware("the teardown (see the log)", u32::MAX - 2))
    }
}

/// Whatever a finished process left open. Called before its address
/// space goes, so the card stops before the pages are anyone else's.
pub fn close_all(owner: u64) {
    if CHANNELS.lock().iter().flatten().any(|c| c.owner == owner) {
        if let Err(why) = close(owner) {
            crate::log_println!("  gpu: process {}'s channel did not close cleanly: {}", owner, why);
        }
    }
}
