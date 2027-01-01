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
//! writes the submission's number into the channel's fence page. That
//! number is the fence. The program's own work can write that page too,
//! so it is trusted for exactly one thing: telling the program, and the
//! presents of its own windows, how far its work has got. Nothing the
//! kernel does to keep memory safe waits on it.
//!
//! Every change to a channel's page tables - memory given or taken back,
//! a window mapped or dropped, the channel closed - is followed by a TLB
//! invalidate for that channel's page directory (MEM_OP_A..D,
//! MMU_TLB_INVALIDATE, then a system membar), sent on **the kernel's own
//! channel**: privileged, on a copy engine whose runlist is not the
//! graphics one, its ring, pushes and fence in a page that no program's
//! address space maps. MEM_OP names the page directory it invalidates,
//! so one channel serves every program. Its fence is waited for before
//! `memory`, `free`, `alias`, `map_window` or `close` returns, because a
//! page given back must be gone from the card's TLB before the frame is
//! anyone else's.
//!
//! Until 2026-12-23 the invalidate went on the program's own channel,
//! which therefore had to be privileged - and so could forge the fence
//! the kernel waited on (see "What a program is trusted with").
//!
//! The card caches invalid entries too: NVIDIA's UVM says so in as many
//! words, and a walk to one page fetched its neighbour's empty entry in
//! the same line. That is the whole of the bug the first invalidates
//! replaced: a page mapped beside a used one read as FAULT_PTE, every
//! time. Two things that looked like fixes were not tests. The
//! firmware's `NV0080_CTRL_CMD_DMA_INVALIDATE_TLB` returns NV_OK and does
//! nothing for an externally-owned address space - in NVIDIA's open RM it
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
//! `wait` watches the fence. `close` - or the process ending - waits a
//! little for the card to finish, takes the channel down in reverse,
//! invalidates its page directory through the kernel's channel and only
//! then frees every page.
//!
//! ## What a program is trusted with
//!
//! Nothing the kernel relies on. A program's channel is unprivileged
//! (PRIVILEGE_USER in `internalFlags`, no PRIVILEGED_CHANNEL flag), so a
//! privileged host method such as MEM_OP faults that channel, and the
//! graphics context buffers mapped privileged at `CONTEXT_VA` - several
//! of them the desktop's, shared - are out of its engines' reach. Its
//! address space holds its own memory, its windows, its context, and
//! its channel page (the ring and the kernel's pushes, read-only to the
//! card) and fence page. No page of the kernel's.
//!
//! The first version of this file made program channels privileged,
//! because MEM_OP needed that, and called it a single-user system's
//! bargain. It was worse than that: the kernel's fence sat in a page the
//! channel could write, so a program could forge "the invalidate has
//! finished", have `free` hand frames back while the card's TLB still
//! mapped them, and write whatever process got those frames next. See
//! MISTAKES.md, 2026-12-23.
//!
//! A program whose work still touches memory it gave back faults its own
//! channel, and the process goes on.
//!
//! ## A channel the firmware has taken down
//!
//! When a channel's work faults - a page it may not touch, a method it
//! may not send, a shader that misbehaves - the firmware's robust-channel
//! recovery (RC) takes that channel off the engine for good and says so
//! in an `RC_TRIGGERED` event: the engine, the channel id and the
//! exception type. Nothing about the channel's fence says it; the fence
//! simply stops. So the events are what this file goes by.
//!
//! The firmware only posts events into its message queue, and until
//! 2026-12-23 that queue was read only while the kernel waited for the
//! answer to a call of its own - so a program waiting on a fence that
//! would never come waited out every timeout, forever under Vulkan's
//! "no timeout" (VKCOMPUT.EXE, the hardware boot of 12/23: "fence 1 not
//! reached in 1000 ms" once a second after its shader faulted). Now
//! `wait`, `status` and the rest read the queue themselves
//! (`commands::listen`, nothing to do when it is empty), the queue's
//! reader notes each RC against the program slot whose channel id it
//! names (`heard_rc`, one atomic store - it runs with the firmware
//! conversation held and takes no other lock), and the first thing that
//! looks at the channel afterwards marks it **lost**, with the exception
//! and the channel's fault record (its type and
//! address), and says so in the log once.
//!
//! A lost channel's `wait`, `submit`, `acquire` and `present` are refused
//! at once with `Refusal::Lost`; `status` says why; `close` still gives
//! everything back, without the courtesy wait for a fence that will never
//! come - the invalidate through the kernel's channel is what protects
//! the frees, as it always was.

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

/// Where a program's card memory is, in the program: sixteen gigabytes
/// near the top of its slot, with four unmapped gigabytes between it and
/// the import traps (`user::PE_TRAPS`), so running off its end lands in
/// nothing. The whole stretch from here to the end of the slot is one of
/// the loader's ranges in the address-space map (`vm::Vm::new`), so no
/// `VirtualAlloc` - placed or not - can be handed any of it.
///
/// It was a gigabyte at +1 GiB until 2026-12-25, boxed in by the
/// libraries at +2 GiB, and allocated by a bump that never reused what
/// was freed. Monsters & Memories ran a hundred seconds on the card
/// before DXVK asked for 96 MiB more with 944 MiB allocated and 808 in
/// use, and the kernel said no: the end of the window, not the end of
/// memory. Now the window is placed first fit (`gpuvm::Space`) and
/// freed ranges come back.
pub const MEMORY_AT: u64 = crate::process::USER_BASE + 0x7A_0000_0000;
pub const MEMORY_SPAN: u64 = 0x4_0000_0000;
/// Where the same pages are in the channel's address space: a program
/// address minus `MEMORY_AT` plus this. Under a terabyte, so the card
/// can fetch pushbuffers from it, and with the alias range after it
/// still under 0x20_0000_0000 (asserted with `ALIAS_BASE`), below every
/// fixed address a channel's space has.
pub const GPU_MEMORY_AT: u64 = 0x10_0000_0000;
const _: () = assert!(MEMORY_AT + MEMORY_SPAN + 0x1_0000_0000 <= crate::user::PE_TRAPS);
const _: () = assert!(MEMORY_AT >= crate::user::PE_THREADS
                      + crate::user::PE_MAX_THREADS * crate::user::PE_THREAD_SLOT);

/// The card address of program address `cpu` in the window.
pub const fn card_address(cpu: u64) -> u64 {
    cpu - MEMORY_AT + GPU_MEMORY_AT
}

/// An empty window, as a channel starts with: program addresses, first
/// fit, page-granular. The boot check builds its own the same way.
pub fn window_space() -> crate::gpuvm::Space {
    crate::gpuvm::Space::new(MEMORY_AT, MEMORY_AT + MEMORY_SPAN)
}

/// An empty alias range, card addresses, the same way.
pub fn alias_space() -> crate::gpuvm::Space {
    crate::gpuvm::Space::new(ALIAS_BASE, ALIAS_BASE + ALIAS_SPAN)
}

/// How much card memory to tell a program it has (`SYS_GPU` op 16):
/// half the machine's memory, at most the window, in whole 64 MiB.
///
/// The window is address space; what limits a program for real is the
/// commit accounting `memory` goes through (`vm::take`), which grants
/// frames while the free ones cover every promise. A heap the size of
/// the window would invite a program to plan for sixteen gigabytes on a
/// machine with fifteen; half leaves the program's own memory, the
/// kernel's and everything else the other half. A program that goes
/// past it is not refused for that - only when the frames run out.
pub fn heap_bytes() -> u64 {
    const STEP: u64 = 64 << 20;
    let total = crate::memory::frame_stats().1;
    ((total / 2).min(MEMORY_SPAN) / STEP * STEP).max(STEP)
}

/// A channel's own page in its address space: the ring and the
/// kernel's pushes (each submission's fence release), mapped read-only -
/// the card fetches from it and never needs to write it. The fence page
/// follows, writable: the releases land there.
///
/// 0x20_0000_0000, where the kernel's page used to be - ring, pushes and
/// the fence the kernel trusted, writable by the program's own work - is
/// left unmapped in every program's space, and a boot check writes it
/// to prove so.
const CHANNEL_VA: u64 = 0x28_0000_0000;
const FENCE_VA: u64 = CHANNEL_VA + 0x1000;
/// Where window surface `k` sits in a channel's address space: under a
/// terabyte, like everything the card fetches or writes from a stream.
const fn window_va(k: usize) -> u64 {
    0x40_0000_0000 + k as u64 * WINDOW_STRIDE
}
/// From one surface to the next: room for every image of its swapchain.
const WINDOW_STRIDE: u64 = 0x1_0000_0000;
const _: () = assert!(crate::window::IMAGES as u64 * crate::window::IMAGE_STRIDE <= WINDOW_STRIDE
                      && window_va(crate::window::SURFACES) <= 0x100_0000_0000);
/// Where the graphics context's buffers sit in every channel's address
/// space, privileged: the engine reaches them as the firmware's agent,
/// and a program's unprivileged channel - its pushbuffers, its copy
/// engine, its shaders - does not reach them at all.
const CONTEXT_VA: u64 = 0x30_0000_0000;
/// A page of the channel's own, mapped privileged and writable directly
/// below the context, that nothing on the card has any reason to touch:
/// the witness GPUSAFE aims its forbidden writes at. The context itself
/// is written by the engine at every context switch, so a word of it
/// read before and after a forbidden write proves nothing either way;
/// this page starts zeroed and stays zeroed unless something wrote it,
/// and `status` says whether it still is.
const WITNESS_VA: u64 = CONTEXT_VA - 0x1000;
/// `NV2080_ENGINE_TYPE_GRAPHICS`: a channel bound here runs 3D work.
const ENGINE_GR: u32 = 1;
/// `NV906F_CTRL_CMD_GET_CLASS_ENGINEID`: an object's id for SET_OBJECT.
const GET_CLASS_ENGINEID: u32 = 0x906f_0101;

const RING_AT: usize = 0;
const RING_ENTRIES: u32 = 32;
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

/// MEM_OP_C's MEMBAR_TYPE (2:0) SYS_MEMBAR is 0, and MEM_OP_D's
/// OPERATION MEMBAR is 5. NVIDIA's UVM follows every invalidate it relies
/// on with one, and ACK_TYPE GLOBALLY "to make sure all the pending
/// accesses can be picked up by the membar" (uvm_volta_host.c, 535, MIT):
/// the membar orders every access made through the old translations
/// before whatever comes after - here, the fence that lets a frame go.
const MEMBAR_SYS: u32 = 0;
const MEMBAR: u32 = 5 << 27;

/// SEM_EXECUTE's RELEASE_WFI, bit 20: the release waits for the engines
/// to go idle, so the fence does not run ahead of the work before it.
const RELEASE_WFI: u32 = 1 << 20;

/// The kernel's own channel: privileged, on a copy engine off the
/// graphics runlist (`commands::kernel_copy_engine`), in an address
/// space of its own that maps one page - the ring at 0, its fence at
/// 256, its pushes from 1024 - and nothing else. No program's space maps
/// that page, so nothing a program's channel does can write its fence.
///
/// Its id is past every program slot's (1..=SLOTS) and the desktop's
/// (0), so it is unique whether the firmware counts channel ids per
/// runlist or across all of them.
const KCH_ID: u32 = SLOTS as u32 + 1;
const KCH_VA: u64 = 0x08_0000_0000;
const KCH_RING_ENTRIES: u32 = 32;
const KCH_FENCE_AT: usize = 256;
const KCH_PUSH_AT: usize = 1024;
/// One push a submission - invalidate, membar, release: sixteen words.
/// Every submission is waited for before the next, so a slot is never
/// rewritten while the card might read it; there are spares anyway.
const KCH_PUSH_SLOT: usize = 128;
/// A power of two, so `seq % KCH_PUSH_SLOTS` carries on across the
/// fence's wrap.
const KCH_PUSH_SLOTS: u32 = 16;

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
    /// The firmware took the channel down (RC) with this exception: it
    /// will run nothing more. Said in the log once, when it is noticed,
    /// not again with every refusal.
    Lost(u32),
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
            Refusal::Lost(e) => write!(f, "the channel is lost: the firmware took it down \
                with exception {} ({})", e, exception_name(*e)),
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
    /// The ring and the kernel's pushes: read-only at `CHANNEL_VA`.
    page: Buffer,
    /// Where each submission's fence lands: writable at `FENCE_VA`.
    fence_page: Buffer,
    tables: crate::nvmmu::Builder,
    table_memory: Vec<Buffer>,
    root: u64,
    /// The next ring entry to write, 0..RING_ENTRIES.
    put: u32,
    /// The last fence handed out.
    submitted: u32,
    memory: Vec<Memory>,
    /// Which program addresses of the window are taken: first fit, and
    /// a range comes back once `free` has cleared its entries and the
    /// card's TLB has been told - so the address reused is never one
    /// the card can still see the old frames through. Memory kept
    /// because the card could not be told keeps its range too.
    window: crate::gpuvm::Space,
    /// The same for the alias range, in card addresses.
    alias_room: crate::gpuvm::Space,
    /// The program's VRAM (`vram_memory`): no program address, found by
    /// card address.
    vram: Vec<VramMemory>,
    /// Which card addresses of the device window are taken.
    device_room: crate::gpuvm::Space,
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
    /// The privileged page at `WITNESS_VA`.
    witness: Buffer,
    /// Set once the firmware's RC for this channel has been noticed.
    lost: Option<Lost>,
    /// Where the program said it put shader code (`note_code`), so a
    /// faulting shader's PC can be named: newest last, at most
    /// `smfault::MAX_CODE`.
    code: Vec<crate::smfault::Code>,
}

/// Why a channel was lost: RC_TRIGGERED's exception type, and the
/// channel's own fault record - (type, address) - as `GET_MMU_FAULT_INFO`
/// gave it.
#[derive(Clone, Copy, Debug)]
pub struct Lost {
    pub exception: u32,
    pub fault: Option<(u32, u64)>,
    /// Whether the firmware has been asked for the fault record yet:
    /// that is a firmware call, made with no lock of this file held.
    pub asked: bool,
    /// For a GR exception, what the SM said about the warp that
    /// faulted: its error, its PC, and where that PC is in the code the
    /// program registered (`smfault`).
    pub sm: Option<SmFault>,
    /// Everything `fault_after` asks has been asked: `sm` is final.
    pub settled: bool,
}

/// A shader fault, as the SM reported it and as placed in the program's
/// code.
#[derive(Clone, Copy, Debug)]
pub struct SmFault {
    pub report: crate::smfault::Report,
    /// The registered code holding the PC, and the PC's offset into it.
    pub place: Option<(crate::smfault::Code, u64)>,
}

/// RC_TRIGGERED's exception types this file names (`ROBUST_CHANNEL_*`
/// in NVIDIA's nverror.h, MIT).
pub const RC_GR_EXCEPTION: u32 = 13;
pub const RC_MMU_FAULT: u32 = 31;
pub const RC_PBDMA_ERROR: u32 = 32;

/// A name for an RC exception type, for the log.
pub fn exception_name(e: u32) -> &'static str {
    match e {
        RC_GR_EXCEPTION => "GR exception - the graphics engine, a shader among it",
        RC_MMU_FAULT => "FIFO: MMU fault - even a PBDMA one reports as 31",
        RC_PBDMA_ERROR => "PBDMA error - methods, not memory",
        45 => "preemptive removal - an administrative teardown",
        69 => "GR class error",
        _ => "see ROBUST_CHANNEL_* in nverror.h for the name",
    }
}

/// What the firmware's queue reader has heard for each program slot's
/// channel since it was opened: 0 nothing, else `HEARD` with the first
/// RC exception type. Written by `heard_rc` with the firmware
/// conversation held, so it is an atomic and not a field behind
/// `CHANNELS`: the reader may run inside `open`, which holds both.
static RC_HEARD: [core::sync::atomic::AtomicU32; SLOTS] =
    [const { core::sync::atomic::AtomicU32::new(0) }; SLOTS];
const HEARD: u32 = 1 << 31;

/// RC_TRIGGERED, from the firmware queue's reader: the engine, the
/// channel id and the exception type. A program slot's channel is bound
/// to the graphics engine with id slot + 1 (`open`); the desktop's is 0
/// and the kernel's own `KCH_ID`, on a copy engine. Anything else is
/// not a program's channel. The first exception heard is the one kept:
/// it is the cause, and what follows it is the recovery's own noise.
/// Returns the slot, for the reader's log line.
pub fn heard_rc(engine: u32, chid: u32, exception: u32) -> Option<usize> {
    if engine != ENGINE_GR || chid == 0 || chid as usize > SLOTS {
        return None;
    }
    let slot = chid as usize - 1;
    let _ = RC_HEARD[slot].compare_exchange(0, HEARD | (exception & !HEARD),
                                            Ordering::AcqRel, Ordering::Acquire);
    Some(slot)
}

// Device buffers hold raw addresses; one owner at a time behind the lock.
unsafe impl Send for Channel {}

/// Bumped when a slot's channel is taken out to be closed, under
/// CHANNELS and before its objects are freed (which needs the firmware
/// conversation). A question asked of the firmware about a slot with no
/// lock of this file held checks it from inside the conversation: equal
/// means the slot's objects are still the channel the question is about,
/// not a later program's in the same slot.
static SLOT_GEN: [core::sync::atomic::AtomicU32; SLOTS] =
    [const { core::sync::atomic::AtomicU32::new(0) }; SLOTS];

static CHANNELS: crate::lock::Mutex<[Option<Channel>; SLOTS]> =
    crate::lock::Mutex::new([const { None }; SLOTS]);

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

/// The debugger object made on a slot's lost channel for one question
/// and freed after it (`smfault::ask_the_firmware`), the handle after
/// compute's.
fn debugger_handle(slot: usize) -> u32 {
    handles(slot).3 + 2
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
        unsafe { core::ptr::read_volatile(self.fence_page.at.as_ptr::<u32>()) }
    }

    fn gp_get(&self) -> u32 {
        unsafe {
            core::ptr::read_volatile(self.userd.at.as_mut_ptr::<u8>().add(gpfifo::GP_GET) as *const u32)
        }
    }

    /// Map pages into the channel's address space and write the tables
    /// that changed back out (`write_out_tables`).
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
        enter_pages(&mut self.tables, &mut self.table_memory, gpu, pages, aperture,
                    writable, privileged, kind)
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

    /// Every table written out and read back (`write_out_tables`).
    fn write_tables(&mut self) -> bool {
        let (ok, wrong) = write_out_tables(&mut self.tables, &self.table_memory);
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

    /// `out.len()` bytes at card address `va` of the program's memory,
    /// when all of them are in one page of it: for the log, after a
    /// fault, from the frames the kernel gave the program.
    fn read_card(&self, va: u64, out: &mut [u8]) -> bool {
        if (va & 0xfff) + out.len() as u64 > 0x1000 {
            return false;
        }
        let Some(m) = self.memory.iter().find(|m| va >= m.gpu && va < m.gpu + m.bytes()) else {
            return self.read_vram(va, out);
        };
        let frame = &m.frames[((va - m.gpu) / 0x1000) as usize];
        let at = crate::memory::phys_offset() + frame.start_address().as_u64() + (va & 0xfff);
        for (i, b) in out.iter_mut().enumerate() {
            *b = unsafe { core::ptr::read_volatile(at.as_ptr::<u8>().add(i)) };
        }
        true
    }

    /// The same of the card's own memory, where the driver keeps its
    /// shaders: read through the card's window a word at a time, from the
    /// piece of the program's VRAM the address is in. Whole words at a
    /// word's boundary, which a faulting PC rounded down to sixteen is.
    fn read_vram(&self, va: u64, out: &mut [u8]) -> bool {
        let end = va + out.len() as u64;
        let Some(e) = self.vram.iter().flat_map(|m| m.extents.iter())
            .find(|e| va >= e.va && end <= e.va + e.bytes) else { return false };
        let at = e.phys + (va - e.va);
        if at % 4 != 0 || out.len() % 4 != 0 {
            return false;
        }
        let Some(card) = crate::commands::desktop_card() else { return false };
        for (i, word) in out.chunks_exact_mut(4).enumerate() {
            let Some(w) = crate::gsp::regs::pramin::read(&card, at + i as u64 * 4) else { return false };
            word.copy_from_slice(&w.to_le_bytes());
        }
        true
    }
}

/// Page entries into a builder, not yet written out: the tables they
/// need come from host memory, uncached, kept in `table_memory`.
#[allow(clippy::too_many_arguments)]
fn enter_pages(tables: &mut crate::nvmmu::Builder, table_memory: &mut Vec<Buffer>, gpu: u64,
               pages: &[u64], aperture: crate::nvmmu::Aperture, writable: bool,
               privileged: bool, kind: u64) -> bool {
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

/// Every table that changed written out, then read back word by word
/// against the builder's copy: the boot learned that a table the builder
/// and the resolver both vouch for can still be zeros where the card
/// reads. (written out, words read back wrong.)
///
/// Only the changed ones (`Builder::write_changed`): this used to write
/// and read back every table, which with a gigabyte of card memory is
/// five hundred uncached pages each way on every allocation and free,
/// and with sixteen would be eight thousand. The marks are cleared only
/// when everything read back right, so a table that came back wrong is
/// written again next time.
fn write_out_tables(tables: &mut crate::nvmmu::Builder, memory: &[Buffer]) -> (bool, usize) {
    let find = |phys: u64| memory.iter().find(|b| b.phys == phys)
        .map(|b| b.at.as_mut_ptr::<u64>());
    let ok = tables.write_changed(find).is_ok();
    fence(Ordering::SeqCst);
    let mut wrong = 0;
    for t in tables.tables.iter().filter(|t| t.dirty) {
        if let Some(b) = memory.iter().find(|b| b.phys == t.at) {
            let at = b.at.as_mut_ptr::<u64>();
            for (i, e) in t.entries.iter().enumerate() {
                if unsafe { core::ptr::read_volatile(at.add(i)) } != *e {
                    wrong += 1;
                }
            }
        }
    }
    if ok && wrong == 0 {
        tables.mark_written();
    }
    (ok, wrong)
}

/// The firmware's half of a channel, undone in reverse from however far
/// it got: 7 scheduled, 6 compute object, 5 3D object (the promoted
/// context goes with the channel), 4 copy engine, 3 channel, 2 handed,
/// 1 space.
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

/// Put entries on the ring - an optional pushbuffer, then the kernel's
/// fence release into the channel's fence page - and ring the doorbell.
/// The caller has checked there is room. Returns the fence.
fn ring(ch: &mut Channel, card: &crate::nvidia::Card, user: &[Segment]) -> u32 {
    // What the program wrote through BAR1 is in the card before the work
    // that reads it: this core's write-combining buffers drained and the
    // read held behind them (mfence - sfence orders only stores, and the
    // read could pass), then the read through BAR1, which cannot complete
    // ahead of the posted writes before it on the link (VRAM.md,
    // Coherence).
    if let Some(m) = ch.vram.iter().find(|m| m.cpu != 0) {
        if let Some((_, bar_virt, _)) = crate::nvidia::bar1() {
            unsafe {
                core::arch::x86_64::_mm_mfence();
                let _ = core::ptr::read_volatile((bar_virt + m.extents[0].phys) as *const u32);
            }
        }
    }
    let seq = ch.submitted.wrapping_add(1);
    let slot_at = KPUSH_AT + (seq % KPUSH_SLOTS) as usize * KPUSH_SLOT;
    let slot_va = CHANNEL_VA + slot_at as u64;
    unsafe {
        let mut release = gpfifo::release(FENCE_VA, seq);
        release[5] |= RELEASE_WFI;
        for (i, w) in release.iter().enumerate() {
            core::ptr::write_volatile(ch.word(slot_at + i * 4), *w);
        }
        let fence_entry = Segment { gpu: slot_va, words: release.len() as u32, wait: false };
        for e in user.iter().chain(core::iter::once(&fence_entry)) {
            let (lo, hi) = if e.wait { gpfifo::entry_wait(e.gpu, e.words) } else { gpfifo::entry(e.gpu, e.words) };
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

/// One pushbuffer segment of a submission: where, how many words, and
/// whether the card may fetch it only once everything before it has
/// been processed (GP_ENTRY1_SYNC_WAIT) - for words the work before it
/// writes, such as the arguments of an indirect draw.
#[derive(Clone, Copy)]
pub struct Segment {
    pub gpu: u64,
    pub words: u32,
    pub wait: bool,
}

/// The most segments one submission may name: the ring's 32 entries,
/// less the fence's and room to tell full from empty, with a margin.
pub const MAX_SEGMENTS: usize = 24;

/// Whether `entries` more fit on the ring with one to spare: a ring
/// whose put reached its get would read as empty.
fn room(ch: &Channel, entries: u32) -> bool {
    (ch.put + RING_ENTRIES - ch.gp_get()) % RING_ENTRIES + entries + 1 < RING_ENTRIES
}

/// The channel's TLB told its tables changed, through the kernel's own
/// channel, and the telling finished. Said in the log when it fails.
fn invalidate(ch: &Channel) -> Result<(), Refusal> {
    match invalidate_space(ch.root) {
        Ok(_) => Ok(()),
        Err(why) => {
            crate::log_println!("  gpu: slot {}'s TLB invalidate did not finish: {}", ch.slot, why);
            Err(why)
        }
    }
}

// ---- the kernel's own channel -----------------------------------------

struct KernelChannel {
    instance_at: u64,
    userd: Buffer,
    method: Buffer,
    page: Buffer,
    tables: crate::nvmmu::Builder,
    table_memory: Vec<Buffer>,
    root: u64,
    put: u32,
    submitted: u32,
    usermode: u32,
    token: u32,
    /// Once it has not answered, nothing it is asked is believed: every
    /// invalidate is refused, and what was to be freed is kept instead.
    stuck: bool,
}

// Device buffers hold raw addresses; one owner at a time behind the lock.
unsafe impl Send for KernelChannel {}

static KCH: crate::lock::Mutex<Option<KernelChannel>> = crate::lock::Mutex::new(None);

/// The kernel channel's handles: its address space, the channel, and
/// the copy engine object.
fn kernel_handles() -> (u32, u32, u32) {
    let base = rm::OUR_PREFIX | 0x02f0;
    (base, base + 1, base + 2)
}

impl KernelChannel {
    fn word(&self, at: usize) -> *mut u32 {
        unsafe { self.page.at.as_mut_ptr::<u8>().add(at) as *mut u32 }
    }

    fn fence_now(&self) -> u32 {
        unsafe { core::ptr::read_volatile(self.word(KCH_FENCE_AT)) }
    }

    fn room(&self) -> bool {
        let get = unsafe {
            core::ptr::read_volatile(self.userd.at.as_mut_ptr::<u8>().add(gpfifo::GP_GET) as *const u32)
        };
        (self.put + KCH_RING_ENTRIES - get) % KCH_RING_ENTRIES + 2 < KCH_RING_ENTRIES
    }
}

/// The kernel channel's firmware objects undone from however far they
/// got: 4 scheduled, 3 copy engine, 2 channel, 1 handed, 0 space made.
fn kernel_firmware_down(fw: &mut crate::commands::Firmware, reached: i8) -> bool {
    let (space, chan, copy) = kernel_handles();
    let mut clean = true;
    let mut check = |what: &str, s: u32| {
        if s != 0 {
            crate::log_println!("  gpu: the kernel's channel teardown, {}: {}", what,
                crate::commands::status_name(s));
            clean = false;
        }
    };
    if reached >= 4 {
        let mut p = [0u8; channel::SCHEDULE_BYTES];
        if let Some(n) = channel::schedule_params(&mut p, false) {
            check("the unschedule", fw.control(chan, channel::SCHEDULE, &p[..n]).0);
        }
    }
    if reached >= 3 { check("the copy engine", fw.free(copy)); }
    if reached >= 2 { check("the channel", fw.free(chan)); }
    if reached >= 1 { fw.take_back(space); }
    if reached >= 0 { check("the address space", fw.free(space)); }
    clean
}

fn kernel_discard(k: KernelChannel) {
    let KernelChannel { instance_at, userd, method, page, table_memory, .. } = k;
    for b in [userd, method, page] { give_back(b); }
    for b in table_memory { give_back(b); }
    crate::commands::vram_give_now(instance_at);
}

/// The kernel's own channel, built the first time a program asks for a
/// channel. Called with `CHANNELS` held, so two opens never race to
/// build it. Its first act is an invalidate of its own page directory,
/// timed, as the boot's evidence that it works.
fn kernel_channel_up(card: &crate::nvidia::Card) -> Result<(), Refusal> {
    let mut held = crate::thread::hold(&KCH);
    if let Some(k) = held.as_ref() {
        return if k.stuck { Err(Refusal::Timeout) } else { Ok(()) };
    }
    let (usermode, method_bytes, _) = crate::commands::channel_facts().ok_or(Refusal::NoCard)?;
    let (engine, runlist) = crate::commands::kernel_copy_engine().ok_or(Refusal::NoChannel)?;
    let (Some(userd), Some(method), Some(page)) = (
        host(512, 512, Caching::Uncached),
        host(method_bytes as usize, 4096, Caching::WriteBack),
        host(4096, 4096, Caching::Uncached),
    ) else {
        return Err(Refusal::NoMemory);
    };
    let instance_at = match crate::commands::vram_take(channel::INSTANCE_BYTES, 4096,
                                                       "the kernel channel's instance block") {
        Some(at) if crate::gsp::regs::pramin::fill(card, at, channel::INSTANCE_BYTES, 0) => at,
        other => {
            // Straight back: this is the channel that scrubs, and the
            // lock it would take is held here.
            if let Some(at) = other { crate::commands::vram_give_now(at); }
            for b in [userd, method, page] { give_back(b); }
            return Err(Refusal::NoMemory);
        }
    };
    let mut k = KernelChannel {
        instance_at, userd, method, page,
        tables: crate::nvmmu::Builder::new(false),
        table_memory: Vec::new(),
        root: 0, put: 0, submitted: 0, usermode,
        token: (runlist << 16) | KCH_ID,
        stuck: false,
    };
    let phys = k.page.phys;
    let mapped = enter_pages(&mut k.tables, &mut k.table_memory, KCH_VA, &[phys],
                             crate::nvmmu::Aperture::SystemCoherent, true, false,
                             crate::nvmmu::KIND_GENERIC)
        && { let (ok, wrong) = write_out_tables(&mut k.tables, &k.table_memory); ok && wrong == 0 };
    match k.tables.root() {
        Some(r) if mapped && k.tables.resolve(KCH_VA) == Some(phys) => k.root = r,
        _ => {
            kernel_discard(k);
            return Err(Refusal::Tables);
        }
    }

    let (space, chan, copy) = kernel_handles();
    let built = crate::commands::with_firmware(|fw| -> Result<(), Refusal> {
        let mut reached: i8 = -1;
        let r = (|| {
            let mut p = [0u8; vaspace::BYTES];
            let n = vaspace::build(&mut p, vaspace::IS_EXTERNALLY_OWNED).ok_or(Refusal::Tables)?;
            let s = fw.make(rm::OUR_DEVICE, space, rm::FERMI_VASPACE_A, &p[..n]);
            if s != 0 { return Err(Refusal::Firmware("the kernel channel's address space", s)); }
            reached = 0;
            if !fw.hand_over(k.root, space) {
                return Err(Refusal::Firmware("the kernel channel's page directory", u32::MAX));
            }
            reached = 1;
            let setup = channel::Setup {
                vaspace: space,
                ring_va: KCH_VA,
                ring_entries: KCH_RING_ENTRIES,
                instance_at: k.instance_at,
                userd_at: k.userd.phys,
                method_at: k.method.phys,
                method_bytes: k.method.len as u64,
                engine,
                id: KCH_ID,
                privileged: true,
            };
            let mut p = [0u8; channel::BYTES];
            let n = channel::build(&mut p, &setup).ok_or(Refusal::Tables)?;
            let s = fw.make(rm::OUR_DEVICE, chan, rm::AMPERE_CHANNEL_GPFIFO_A, &p[..n]);
            if s != 0 { return Err(Refusal::Firmware("the kernel's channel", s)); }
            reached = 2;
            // A copy engine object, though nothing here uses it yet: the
            // invalidates are host methods. It is what every channel this
            // kernel has scheduled had, and VRAM scrubbing will use it.
            let mut p = [0u8; copy_engine::BYTES];
            let n = copy_engine::build(&mut p, engine).ok_or(Refusal::Tables)?;
            let s = fw.make(chan, copy, rm::AMPERE_DMA_COPY_B, &p[..n]);
            if s != 0 { return Err(Refusal::Firmware("the kernel channel's copy engine", s)); }
            reached = 3;
            let mut p = [0u8; channel::BIND_BYTES];
            let n = channel::bind_params(&mut p, engine).ok_or(Refusal::Tables)?;
            let (s, _) = fw.control(chan, channel::BIND, &p[..n]);
            if s != 0 { return Err(Refusal::Firmware("the kernel channel's bind", s)); }
            let mut p = [0u8; channel::SCHEDULE_BYTES];
            let n = channel::schedule_params(&mut p, true).ok_or(Refusal::Tables)?;
            let (s, _) = fw.control(chan, channel::SCHEDULE, &p[..n]);
            if s != 0 { return Err(Refusal::Firmware("the kernel channel's schedule", s)); }
            reached = 4;
            Ok(())
        })();
        if r.is_err() {
            kernel_firmware_down(fw, reached);
        }
        r
    });
    match built {
        Some(Ok(())) => {}
        Some(Err(why)) => {
            crate::log_println!("  gpu: the kernel's own channel would not build: {}", why);
            kernel_discard(k);
            return Err(why);
        }
        None => {
            kernel_discard(k);
            return Err(Refusal::NoCard);
        }
    }
    let root = k.root;
    KCH_FENCE.store(k.word(KCH_FENCE_AT), Ordering::Release);
    *held = Some(k);
    drop(held);
    match invalidate_space(root) {
        Ok((seq, us)) => {
            crate::log_println!("  gpu: the kernel's own channel is up - privileged, copy engine type \
                {}, runlist {}, id {}, token {:#x}, its ring, pushes and fence in one page at \
                {:#x} that no program's space maps; its first TLB invalidate (fence {}) finished \
                in {} us", engine, runlist, KCH_ID, (runlist << 16) | KCH_ID, phys, seq, us);
            Ok(())
        }
        Err(why) => {
            crate::log_println!("  gpu: the kernel's own channel was built but its first \
                invalidate did not finish ({}) - WRONG; programs get no card", why);
            Err(why)
        }
    }
}

/// How long the kernel's channel may take to reach a fence before it is
/// believed stuck. Two seconds: an invalidate takes microseconds, but it
/// may be queued behind scrubs of freed VRAM, and a gigabyte's fill is
/// tens of milliseconds.
const KCH_PATIENCE_US: u64 = 2_000_000;

/// Put `body` and a release of the next fence (with wait-for-idle, so it
/// follows everything the body started) on the kernel's channel, ring
/// its doorbell and return the fence without waiting for it. A push
/// slot is reused only once the card has passed the fence of the push
/// that last used it, and the ring only has room it reports.
fn kch_push(k: &mut KernelChannel, card: &crate::nvidia::Card, body: &[u32]) -> Result<u32, Refusal> {
    if k.stuck {
        return Err(Refusal::Timeout);
    }
    if body.len() + 6 > KCH_PUSH_SLOT / 4 {
        return Err(Refusal::Range);
    }
    let seq = k.submitted.wrapping_add(1);
    let began = crate::time::cycles();
    while !k.room() || (k.fence_now().wrapping_sub(seq.wrapping_sub(KCH_PUSH_SLOTS - 1)) as i32) < 0 {
        if crate::time::us_since(began) > KCH_PATIENCE_US {
            k.stuck = true;
            crate::log_println!("  gpu: the kernel's own channel stopped taking work - WRONG");
            return Err(Refusal::Full);
        }
        crate::lock::wait_a_little();
    }
    let at = KCH_PUSH_AT + (seq % KCH_PUSH_SLOTS) as usize * KCH_PUSH_SLOT;
    let mut release = gpfifo::release(KCH_VA + KCH_FENCE_AT as u64, seq);
    release[5] |= RELEASE_WFI;
    unsafe {
        for (i, w) in body.iter().chain(release.iter()).enumerate() {
            core::ptr::write_volatile(k.word(at + i * 4), *w);
        }
        let (lo, hi) = gpfifo::entry(KCH_VA + at as u64, (body.len() + release.len()) as u32);
        let e = k.put as usize * 8;
        core::ptr::write_volatile(k.word(e), lo);
        core::ptr::write_volatile(k.word(e + 4), hi);
        k.put = (k.put + 1) % KCH_RING_ENTRIES;
        fence(Ordering::SeqCst);
        core::ptr::write_volatile(
            k.userd.at.as_mut_ptr::<u8>().add(gpfifo::GP_PUT) as *mut u32, k.put);
        fence(Ordering::SeqCst);
    }
    card.write(k.usermode as u64 + crate::commands::DOORBELL_IN_USERMODE as u64, k.token);
    k.submitted = seq;
    Ok(seq)
}

/// Wait, holding the channel, until the kernel's fence reaches `seq`.
/// No answer within `KCH_PATIENCE_US` and the channel is never believed
/// again.
fn kch_wait(k: &mut KernelChannel, seq: u32, began: u64, what: &str) -> Result<u64, Refusal> {
    while (k.fence_now().wrapping_sub(seq) as i32) < 0 {
        if crate::time::us_since(began) > KCH_PATIENCE_US {
            k.stuck = true;
            crate::log_println!("  gpu: the kernel's own channel did not finish {} {} \
                (fence reads {}) - WRONG; from now on nothing is freed that the card might \
                still map", what, seq, k.fence_now());
            return Err(Refusal::Timeout);
        }
        crate::lock::wait_a_little();
    }
    Ok(crate::time::us_since(began))
}

/// Tell every TLB on the card that the tables under page directory
/// `root` changed, through the kernel's own channel, and wait until the
/// card says it has: MEM_OP_A..D for that one page directory, ACK_TYPE
/// GLOBALLY, then a system membar, then a release with wait-for-idle
/// into the kernel's fence. Returns (fence, microseconds).
///
/// Waited for with the lock held: it takes microseconds, unless scrubs
/// are queued ahead of it. No answer within the channel's patience
/// means the kernel's channel itself is wrong; from then on it is never
/// believed again, and callers keep the frames they were about to free -
/// a leak, not a stranger's memory written through a translation the
/// card still holds.
fn invalidate_space(root: u64) -> Result<(u32, u64), Refusal> {
    invalidate_pdb(root, PDB_SYS_COHERENT)
}

/// The same for a page directory in the card's own memory: BAR1's.
const PDB_VID_MEM: u32 = 0;

fn invalidate_pdb(root: u64, aperture: u32) -> Result<(u32, u64), Refusal> {
    let card = crate::commands::desktop_card().ok_or(Refusal::NoCard)?;
    let mut held = crate::thread::hold(&KCH);
    let k = held.as_mut().ok_or(Refusal::NoChannel)?;
    let began = crate::time::cycles();
    // PDB_ONE (bit 0 clear): this page directory alone.
    let which = aperture | (root as u32 & 0xffff_f000);
    let body: [u32; 10] = [
        gpfifo::header(MEM_OP_A, 4, 0), SYSMEMBAR, 0, which | ACK_GLOBALLY,
        TLB_INVALIDATE | ((root >> 32) as u32 & 0x07ff_ffff),
        gpfifo::header(MEM_OP_A, 4, 0), 0, 0, MEMBAR_SYS, MEMBAR,
    ];
    let seq = kch_push(k, &card, &body)?;
    let us = kch_wait(k, seq, began, "invalidate")?;
    Ok((seq, us))
}

// ---- scrubbing the card's memory -----------------------------------------
//
// VRAM given back holds whatever its last owner left - a program's
// pixels, a context image, an instance block - and the next owner must
// never see it. So nothing goes back into the pool as it is: it is
// filled with zeros by the copy engine on the kernel's own channel, in
// physical mode (the destination is the card's memory by address, not
// through any page table, so the kernel's channel maps nothing of it),
// and waits in quarantine until the kernel's fence says the fill is
// done. Then it rejoins the pool. A fill that never finishes leaves its
// memory in quarantine for good: kept, not handed on dirty.

/// The kernel channel's fence word, readable without the channel's lock
/// - by `reap`, which runs inside `vram_take`, which the kernel channel's
/// own bring-up calls with the lock held. Null while there is no
/// channel.
static KCH_FENCE: core::sync::atomic::AtomicPtr<u32> =
    core::sync::atomic::AtomicPtr::new(core::ptr::null_mut());

/// Whether freed VRAM is scrubbed: set once the scrub has been seen to
/// work on the card, before the pool's own fill, so nothing given back
/// while the pool is being filled slips past both.
static SCRUBBING: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
/// Whether the whole pool has been filled: programs are offered VRAM only
/// once it has.
static POOL_CLEAN: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
/// Set for good when a program's channel is seen to have written the
/// card's memory by physical address (the witness, op 17): from then on
/// no program is offered VRAM.
static VRAM_REFUSED: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
/// How long the boot waits for the pool's fill.
const POOL_SCRUB_PATIENCE_US: u64 = 10_000_000;

/// The scrub did not finish: the kernel's channel is never believed
/// again, and what it was filling stays out of the pool.
fn scrub_stuck(why: &str) {
    if let Some(k) = crate::thread::hold(&KCH).as_mut() {
        k.stuck = true;
    }
    SCRUBBING.store(false, Ordering::Release);
    crate::log_println!("  gpu: {} - WRONG; the kernel's channel is not believed again and no program gets \
        VRAM", why);
}

/// Whether the instance block says the card walks 64 KiB big pages, as
/// the page tables assume. Without it a program's VRAM is mapped with
/// 2 MiB and 4 KiB pages only.
static BIG_PAGES_64K: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// What waits for its fill: (fence, the pool's handle for it).
static QUARANTINE: crate::lock::Mutex<Vec<(u32, u64)>> = crate::lock::Mutex::new(Vec::new());

/// Whether freed VRAM is filled before it is reused.
pub fn scrubbing() -> bool {
    SCRUBBING.load(Ordering::Acquire)
}

/// `NVC7B5_SET_SRC_PHYS_MODE` and `_DST_`: TARGET in 1:0, LOCAL_FB 0
/// (clc7b5.h; the same in clc0b5.h onwards, MIT).
const CE_SET_SRC_PHYS_MODE: u32 = 0x260;
/// LAUNCH_DMA for a fill in physical mode: DATA_TRANSFER_TYPE
/// NON_PIPELINED (2), FLUSH_ENABLE (bit 2), both layouts pitch (7, 8),
/// MULTI_LINE (9), REMAP (10) - the destination written from the remap
/// constant, the source never read - and SRC_TYPE and DST_TYPE PHYSICAL
/// (12, 13). No semaphore: the release after it, with wait-for-idle,
/// is the fence.
const CE_LAUNCH_PHYSICAL_FILL: u32 = 2 | (1 << 2) | (1 << 7) | (1 << 8) | (1 << 9) | (1 << 10)
    | (1 << 12) | (1 << 13);

/// LAUNCH_DMA's DISABLE_PLC (bit 26, clc7b5.h). RM sets it on every fill
/// from Turing on (channel_utils.c, `channelPushMethod`), its scrub of
/// freed memory among them; here it is set where memory may have been
/// compressed.
const CE_LAUNCH_DISABLE_PLC: u32 = 1 << 26;

/// The copy engine's words that zero `bytes` of the card's memory at
/// physical `at`: as rows of the largest power of two up to 1 MiB that
/// divides the length, so any 4 KiB-multiple is one launch.
fn fill_words(at: u64, bytes: u64) -> Option<[u32; 21]> {
    if bytes == 0 || bytes % 0x1000 != 0 || at % 0x1000 != 0 {
        return None;
    }
    let pitch = (1u64 << bytes.trailing_zeros()).min(1 << 20);
    let lines = bytes / pitch;
    if lines > u32::MAX as u64 {
        return None;
    }
    Some([
        gpfifo::header(0, 1, 4), rm::AMPERE_DMA_COPY_B,
        gpfifo::header(CE_SET_SRC_PHYS_MODE, 2, 4), 0, 0,
        gpfifo::header(0x700, 3, 4), 0, 0, 4 | (6 << 4) | (6 << 8) | (6 << 12) | (3 << 16),
        gpfifo::header(0x400, 8, 4),
        (at >> 32) as u32, at as u32, (at >> 32) as u32, at as u32,
        pitch as u32, pitch as u32, (pitch / 4) as u32, lines as u32,
        gpfifo::header(0x300, 1, 4),
        CE_LAUNCH_PHYSICAL_FILL | if crate::compression::possible().is_some() { CE_LAUNCH_DISABLE_PLC } else { 0 },
        0,
    ])
}

/// Queue a fill of `bytes` at physical `at` with zeros on the kernel's
/// channel; the fence that says it is done.
fn scrub(at: u64, bytes: u64) -> Result<u32, Refusal> {
    let card = crate::commands::desktop_card().ok_or(Refusal::NoCard)?;
    let words = fill_words(at, bytes).ok_or(Refusal::Range)?;
    let mut held = crate::thread::hold(&KCH);
    let k = held.as_mut().ok_or(Refusal::NoChannel)?;
    // The last word is padding, not a method: not sent.
    kch_push(k, &card, &words[..20])
}

/// Wait, without holding anything a free might want, for fence `seq`.
fn scrub_wait(seq: u32, patience_us: u64) -> bool {
    let began = crate::time::cycles();
    loop {
        let p = KCH_FENCE.load(Ordering::Acquire);
        if p.is_null() {
            return false;
        }
        if (unsafe { core::ptr::read_volatile(p) }.wrapping_sub(seq) as i32) >= 0 {
            return true;
        }
        if crate::time::us_since(began) > patience_us {
            return false;
        }
        core::hint::spin_loop();
    }
}

/// How fast the card fills its own memory, in MB/s: the first of a run
/// of fills, at whatever clocks the card idles at, and the fastest. 32 of
/// 2 MiB on the kernel's channel, two milliseconds at full speed. A fill
/// somebody else queued first makes the first one look slow; the desktop
/// queues none.
pub fn own_fill_speed() -> Result<(u64, u64), &'static str> {
    const BYTES: u64 = 2 << 20;
    static PLACE: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
    if !scrubbing() {
        return Err("the kernel's channel does not scrub");
    }
    // Taken once and kept: it is asked for every few seconds.
    let mut at = PLACE.load(Ordering::Acquire);
    if at == 0 {
        at = crate::commands::vram_take(BYTES, 1 << 16, "timing the card").ok_or("no VRAM to spare")?;
        if let Err(theirs) = PLACE.compare_exchange(0, at, Ordering::AcqRel, Ordering::Acquire) {
            crate::commands::vram_give_now(at);
            at = theirs;
        }
    }
    let (mut first, mut best) = (0, 0);
    for i in 0..32 {
        let began = crate::time::cycles();
        let seq = scrub(at, BYTES).map_err(|_| "the fill could not be queued")?;
        if !scrub_wait(seq, KCH_PATIENCE_US) {
            return Err("the fill did not finish");
        }
        let speed = BYTES / crate::time::us_since(began).max(1);
        if i == 0 {
            first = speed;
        }
        best = best.max(speed);
    }
    Ok((first, best))
}

/// VRAM the pool handed out as `at`, `bytes` long, given back: filled,
/// and in quarantine until the fill is done. False if the fill could
/// not even be queued - the caller then keeps the memory out of the
/// pool for good.
pub fn quarantine(at: u64, bytes: u64) -> bool {
    match scrub(at, bytes) {
        Ok(seq) => {
            QUARANTINE.lock().push((seq, at));
            true
        }
        Err(why) => {
            crate::log_println!("  gpu: {} KiB of VRAM at {:#x} could not be scrubbed ({}) - kept \
                out of the pool", bytes >> 10, at, why);
            false
        }
    }
}

/// Everything in quarantine whose fill is done, back into the pool.
pub fn reap() {
    let p = KCH_FENCE.load(Ordering::Acquire);
    if p.is_null() {
        return;
    }
    let now = unsafe { core::ptr::read_volatile(p) };
    let done: Vec<u64> = {
        let mut q = QUARANTINE.lock();
        let mut out = Vec::new();
        q.retain(|(seq, at)| {
            if (now.wrapping_sub(*seq) as i32) >= 0 {
                out.push(*at);
                false
            } else {
                true
            }
        });
        out
    };
    for at in done {
        crate::commands::vram_give_now(at);
    }
}

/// At boot, once the desktop holds the card: the kernel's channel up,
/// the scrub checked on 64 MiB written through PRAMIN, then the whole
/// free pool filled. Only when that fill is done is freed VRAM
/// scrubbed - and only then are programs offered VRAM at all.
pub fn vram_boot() {
    use crate::check::record;
    use crate::gsp::regs::pramin;
    let Some(card) = crate::commands::desktop_card() else { return };
    {
        let _held = crate::thread::hold(&CHANNELS);
        if let Err(why) = kernel_channel_up(&card) {
            crate::log_println!("  gpu: no kernel channel at boot ({}) - no VRAM for programs", why);
            return;
        }
    }
    // The big page size the card walks this space with: the instance
    // block's page directory dword, bit 11 - 1 for 64 KiB, which the
    // page tables are built for, 0 for 128 KiB.
    let instance = crate::thread::hold(&KCH).as_ref().map(|k| k.instance_at);
    let dir = instance.and_then(|at| pramin::read(&card, at + crate::nvmmu::instance::PAGE_DIR_LO as u64 * 4));
    let big_64k = dir.is_some_and(|d| (d >> crate::nvmmu::instance::BIG_PAGE_SIZE) & 1
                                       == crate::nvmmu::instance::BIG_64K);
    crate::log_println!("  gpu: the kernel channel's instance block says page directory dword {:x?} - big \
        pages of {}", dir, if big_64k { "64 KiB" } else { "128 KiB, or unread - WRONG for these tables" });
    record("the card walks 64 KiB big pages", big_64k,
        "asked for in the address space's allocation, read back from the instance block");
    BIG_PAGES_64K.store(big_64k, Ordering::Release);

    bar1_survey(&card);

    // The check: a pattern at three places in 64 MiB, a fill, zeros.
    const CHECK: u64 = 64 << 20;
    let Some(at) = crate::commands::vram_take(CHECK, 1 << 21, "the scrub check") else {
        record("the copy engine scrubs the card's memory", false, "64 MiB could not be taken");
        return;
    };
    let spots = [at, at + CHECK / 2 + 0x1234 * 4, at + CHECK - 4];
    let wrote = spots.iter().all(|&a| pramin::write(&card, a, &0x5c2u32.wrapping_mul(a as u32 | 1).to_le_bytes()));
    let before: Vec<Option<u32>> = spots.iter().map(|&a| pramin::read(&card, a)).collect();
    let began = crate::time::cycles();
    let filled = scrub(at, CHECK).map(|seq| scrub_wait(seq, KCH_PATIENCE_US));
    let us = crate::time::us_since(began).max(1);
    let after: Vec<Option<u32>> = spots.iter().map(|&a| pramin::read(&card, a)).collect();
    if !matches!(filled, Ok(true)) {
        // The fill may still land: the 64 MiB stays taken for good.
        scrub_stuck("the scrub check's fill did not finish");
        record("the copy engine scrubs the card's memory", false, "the fill did not finish");
        return;
    }
    let zeroed = after.iter().all(|v| *v == Some(0));
    let marked = wrote && before.iter().all(|v| v.is_some_and(|x| x != 0));
    crate::log_println!("  gpu: scrub check - 64 MiB at {:#x} filled in {} us ({} MB/s); before {:x?}, \
        after {:x?}", at, us, CHECK / us, before, after);
    record("the copy engine scrubs the card's memory", zeroed && marked,
        "a pattern written through PRAMIN at three places in 64 MiB, a physical-mode fill, zeros read back");
    if !(zeroed && marked) {
        // The fill finished but did not zero: nothing it touched is
        // trusted; the 64 MiB stays taken.
        return;
    }
    crate::commands::vram_give_now(at);
    // From here everything given back is scrubbed - including whatever
    // is freed while the pool's own fill below is under way.
    SCRUBBING.store(true, Ordering::Release);
    // The whole free pool.
    let gaps = crate::commands::vram_gaps();
    let total: u64 = gaps.iter().map(|g| g.1).sum();
    let began = crate::time::cycles();
    let mut last = None;
    for (a, b) in &gaps {
        match scrub(*a, *b) {
            Ok(seq) => last = Some(seq),
            Err(why) => {
                crate::log_println!("  gpu: the pool's scrub could not be queued at {:#x} ({}) - no \
                    VRAM for programs", a, why);
                return;
            }
        }
    }
    let done = last.is_some_and(|seq| scrub_wait(seq, POOL_SCRUB_PATIENCE_US));
    let us = crate::time::us_since(began).max(1);
    crate::log_println!("  gpu: the pool scrubbed - {} MiB in {} piece(s) in {} us ({} MB/s) - {}",
        total >> 20, gaps.len(), us, total / us, if done { "programs may have VRAM" } else { "NOT FINISHED" });
    record("the card's free memory is scrubbed before any program has it", done,
        "every free range of the pool filled with zeros by the kernel's channel before VRAM is offered");
    if !done {
        // A fill that may still land: every range it covers kept out of
        // the pool for good, so nothing the kernel takes later is zeroed
        // under it.
        for (a, b) in &gaps {
            if crate::commands::vram_take_at(*a, *b, "a range whose scrub did not finish").is_none() {
                crate::log_println!("  gpu: {:#x} could not be fenced off after the scrub stalled", a);
            }
        }
        scrub_stuck("the pool's fill did not finish");
        return;
    }
    POOL_CLEAN.store(true, Ordering::Release);
    {
        // The witness, out of the freshly scrubbed pool: all zeros, and
        // never written by anything - unless a program's channel can
        // write the card's memory by physical address.
        if let Some(w) = crate::commands::vram_take(VRAM_WITNESS_BYTES, 0x10000, "the VRAM witness") {
            VRAM_WITNESS.store(w, Ordering::Release);
        }
    }
    // What was drawn straight to the glass since the firmware took BAR1 over
    // went to addresses it does not map.
    bar1_mend(&card, "before the pool is mapped");
    let mut built = bar1_build(&card);
    if built.is_err() {
        // What the card's BAR1 is, said once, and one more try after a
        // re-bind - for the boot that follows to decide from.
        bar1_report(&card);
    }
    match built {
        Ok(bytes) => {
            BAR1_READY.store(true, Ordering::Release);
            crate::log_println!("  gpu: BAR1 maps the pool - {} MiB at offset = card address, checked through \
                BAR1 in every 512 MiB - programs may have VRAM the processor writes", bytes >> 20);
            match picture_build(&card) {
                Ok(at) => {
                    PICTURE_READY.store(true, Ordering::Release);
                    crate::log_println!("  gpu: BAR1 maps the first picture at {:#x} - the console reaches the \
                        glass again", at);
                }
                Err(why) => crate::log_println!("  gpu: BAR1 does not map the first picture ({})", why),
            }
            bar1_mend(&card, "after the pool is mapped");
        }
        Err(why) => crate::log_println!("  gpu: BAR1 does not map the pool ({}) - no VRAM the processor writes", why),
    }
    record("BAR1 maps the card's memory pool", built.is_ok(),
        "our BAR1 tables under the firmware's root, the pool at offset = card address in 2 MiB pages; in every \
         512 MiB a word written and read back through BAR1, and the copy engine's fill seen through it");
}

/// `NV_PBUS_BAR1_BLOCK` (0x1704: pointer 27:0 shifted by 12, target
/// 29:28, mode bit 31 virtual) - read for the report. The block this
/// generation binds through is `NV_VIRTUAL_FUNCTION_PRIV_BAR1_BLOCK`,
/// 0xF40 in the virtual-function space at 0xB80000, with its
/// `PRIV_BIND_STATUS` at 0xF50 (BAR1 pending bit 0, outstanding bit 1):
/// NVIDIA's published tu102 dev_vm.h and dev_bus.h, MIT.
const PBUS_BAR1_BLOCK: u64 = 0x1704;
const VF_BAR1_BLOCK: u64 = 0xB8_0F40;
const VF_BIND_STATUS: u64 = 0xB8_0F50;
/// `NV_VIRTUAL_FUNCTION_PRIV_MMU_INVALIDATE_PDB` (0x30A0: ADDR 31:4 is
/// the address shifted by 12, APERTURE bit 1, video 0), `_UPPER_PDB`
/// (0x30A4: ADDR 19:0, the address's bits 59:40) and `_INVALIDATE`
/// (0x30B0: ALL_VA bit 0, HUBTLB_ONLY bit 2, INVAL_SCOPE 16:15 with
/// NON_LINK_TLBS 2, TRIGGER bit 31, which clears when it is done) - the
/// same headers, and ga100's for the scope.
const VF_MMU_INVALIDATE_PDB: u64 = 0xB8_30A0;
const VF_MMU_INVALIDATE_UPPER_PDB: u64 = 0xB8_30A4;
const VF_MMU_INVALIDATE: u64 = 0xB8_30B0;
const INVALIDATE_HUB_BAR1: u32 = (1 << 31) | (2 << 15) | (1 << 2) | 1;

/// The hub TLB's translations under page directory `root` (in the
/// card's memory) dropped, through the MMU's own invalidate registers:
/// any trigger before it waited out, the directory named, the trigger
/// written and waited for. True when it finished.
fn hub_invalidate(card: &crate::nvidia::Card, root: u64) -> bool {
    let idle = |ms: u64| {
        let began = crate::time::cycles();
        while crate::time::ms_since(began) < ms {
            if card.read(VF_MMU_INVALIDATE) & (1 << 31) == 0 {
                return true;
            }
        }
        false
    };
    if !idle(100) {
        crate::log_println!("  gpu: the MMU's invalidate was busy before BAR1's ({:#x})", card.read(VF_MMU_INVALIDATE));
        return false;
    }
    card.write(VF_MMU_INVALIDATE_PDB, (((root >> 12) as u32) << 4) & 0xffff_fff0);
    card.write(VF_MMU_INVALIDATE_UPPER_PDB, ((root >> 40) as u32) & 0xf_ffff);
    card.write(VF_MMU_INVALIDATE, INVALIDATE_HUB_BAR1);
    let done = idle(100);
    crate::log_println!("  gpu: the hub's TLB invalidated for BAR1's directory {:#x}: {}", root,
        if done { "done" } else { "DID NOT FINISH" });
    done
}

/// BAR1's instance block and what it names, the walk at a pool address
/// and the firmware's own mapping at BAR1 offset 0 read both ways.
fn bar1_report(card: &crate::nvidia::Card) {
    use crate::gsp::regs::pramin;
    let block = card.read(PBUS_BAR1_BLOCK);
    let inst = ((block & 0x0fff_ffff) as u64) << 12;
    crate::log_println!("  gpu: BAR1 block {:#010x} (the virtual-function one {:#010x}): instance block at {:#x}, \
        target {}, mode {}", block, card.read(VF_BAR1_BLOCK), inst, (block >> 28) & 3,
        if block >> 31 != 0 { "virtual" } else { "physical" });
    if (block >> 28) & 3 == 0 {
        let w: Vec<Option<u32>> = (128..132).map(|d| pramin::read(card, inst + d * 4)).collect();
        crate::log_println!("    page directory {:x?} {:x?}, address limit {:x?} {:x?} (dwords 128-131)", w[0], w[1], w[2], w[3]);
    }
    let rd64 = |at: u64| -> Option<u64> {
        Some(pramin::read(card, at)? as u64 | (pramin::read(card, at + 4)? as u64) << 32)
    };
    if let Some(root) = crate::commands::bar1_root() {
        let follow = |e: u64| -> Option<u64> { (e & 1 == 0 && (e >> 1) & 3 == 1).then_some(((e >> 8) & 0x1ff_ffff) << 12) };
        let pd2 = rd64(root).and_then(follow);
        let pd1 = pd2.and_then(rd64).and_then(follow);
        let pd0 = pd1.and_then(rd64).and_then(follow);
        let at = 0x1920000u64;
        let e = pd0.and_then(|t| Some((rd64(t + ((at >> 21) & 0xff) * 16)?, rd64(t + ((at >> 21) & 0xff) * 16 + 8)?)));
        crate::log_println!("    walk: PD2 {:x?} PD1 {:x?} PD0 {:x?}; PD0 entry for {:#x}: {:x?}", pd2, pd1, pd0, at, e);
        // The firmware's own: PD0[0]'s big-page table, its first entry.
        if let Some(t) = pd0 {
            if let Some(big) = rd64(t).filter(|e| (e >> 1) & 3 == 1).map(|e| (e >> 4) << 8) {
                let first = rd64(big);
                let page = first.and_then(crate::nvmmu::decode);
                crate::log_println!("    the firmware's BAR1 0..64 KiB: big entry {:x?} -> {:x?} ({})", first,
                    page.map(|p| p.0), page.map_or("none", |p| p.1.name()));
                if let (Some((phys, crate::nvmmu::Aperture::Video)), Some((_, v, _))) = (page, crate::nvidia::bar1()) {
                    let through_bar1 = unsafe { core::ptr::read_volatile(v as *const u32) };
                    crate::log_println!("    BAR1 offset 0 reads {:#x}; PRAMIN at {:#x} reads {:x?}", through_bar1, phys,
                        pramin::read(card, phys));
                }
            }
        }
    }
}

/// BAR1's instance block bound again - the same value written back,
/// then the bind waited for - as a bind is what flushes BAR1's
/// translations. True when it finished.
fn bar1_rebind(card: &crate::nvidia::Card) -> bool {
    let block = card.read(VF_BAR1_BLOCK);
    if block >> 31 == 0 || (block >> 28) & 3 != 0 || block & 0xfff0_0000 == 0xbad0_0000 {
        crate::log_println!("  gpu: BAR1's block reads {:#010x} - not a virtual BAR1 in video memory; not re-bound", block);
        return false;
    }
    let idle = |ms: u64| {
        let began = crate::time::cycles();
        while crate::time::ms_since(began) < ms {
            let st = card.read(VF_BIND_STATUS);
            if st & 0xfff0_0000 != 0xbad0_0000 && st & 3 == 0 {
                return true;
            }
        }
        false
    };
    // Nothing of ours in flight to BAR1 when it is bound: the processor's
    // write-combining drained first.
    unsafe { core::arch::x86_64::_mm_mfence() };
    if !idle(100) {
        crate::log_println!("  gpu: BAR1 was mid-bind before ours (status {:#x})", card.read(VF_BIND_STATUS));
        return false;
    }
    let began = crate::time::cycles();
    card.write(VF_BAR1_BLOCK, block);
    if idle(100) {
        crate::log_println!("  gpu: BAR1 re-bound ({:#010x}) in {} us", block, crate::time::us_since(began));
        return true;
    }
    crate::log_println!("  gpu: BAR1 re-bind did not finish in 100 ms (status {:#x})", card.read(VF_BIND_STATUS));
    false
}

/// `NV_VIRTUAL_FUNCTION_PRIV_MMU_FAULT_ADDR_LO`, `_ADDR_HI`, `_INST_LO`,
/// `_INFO` and `_STATUS` (tu102 dev_vm.h; the fields are gv100 dev_fb.h's,
/// both MIT): the address in 31:12, the engine in INST_LO 8:0 (128 is BAR1),
/// the kind of fault in INFO 4:0, and VALID, STATUS bit 31, which is cleared
/// by writing it.
const VF_FAULT_ADDR_LO: u64 = 0xB8_3080;
const VF_FAULT_ADDR_HI: u64 = 0xB8_3084;
const VF_FAULT_INST_LO: u64 = 0xB8_3088;
const VF_FAULT_INFO: u64 = 0xB8_3090;
const VF_FAULT_STATUS: u64 = 0xB8_3094;
const FAULT_ENGINE_BAR1: u32 = 128;

/// A BAR1 fault, if there was one: said, BAR1 bound again and the fault
/// cleared, which is what NVIDIA's own driver does with one
/// (`kgmmuServicePriFaults_GV100`). An access to a BAR1 address nothing
/// maps is such a fault. True when there was one.
pub fn bar1_mend(card: &crate::nvidia::Card, when: &str) -> bool {
    let status = card.read(VF_FAULT_STATUS);
    if status & 0xfff0_0000 == 0xbad0_0000 || status == u32::MAX || status >> 31 == 0 {
        return false;
    }
    let at = (card.read(VF_FAULT_ADDR_HI) as u64) << 32 | (card.read(VF_FAULT_ADDR_LO) & !0xfff) as u64;
    let (engine, info) = (card.read(VF_FAULT_INST_LO) & 0x1ff, card.read(VF_FAULT_INFO));
    crate::log_println!("  gpu: A FAULT IS HELD ({}): status {:#010x}, address {:#x}, engine {}{}, type {}, info {:#010x}",
        when, status, at, engine, if engine == FAULT_ENGINE_BAR1 { " (BAR1)" } else { "" }, info & 0x1f, info);
    if engine != FAULT_ENGINE_BAR1 {
        return false;
    }
    let bound = bar1_rebind(card);
    card.write(VF_FAULT_STATUS, status);
    crate::log_println!("  gpu: BAR1 bound again: {}, the fault's status now {:#010x}", bound,
        card.read(VF_FAULT_STATUS));
    true
}

/// Where BAR1 maps the picture the UEFI left at the bottom of the card's
/// memory. BAR1 offset 0 was that until the firmware took BAR1 over; since
/// then nothing is mapped there (2026-12-28: writing there jammed BAR1).
/// Past the pool, below BAR1's 8 GiB.
const PICTURE_AT: u64 = 7 << 30;
static PICTURE_READY: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// Whether the console's framebuffer is mapped (`picture_build` passed).
pub fn picture_ready() -> bool {
    PICTURE_READY.load(Ordering::Acquire) && bar1_ready()
}

/// The UEFI's picture mapped through BAR1 at `PICTURE_AT`, checked with a
/// word beside the picture that is never shown, and the console moved there.
/// Its BAR1 offset.
fn picture_build(card: &crate::nvidia::Card) -> Result<u64, &'static str> {
    use crate::gsp::regs::pramin;
    use crate::nvmmu::{self, Aperture, TWO_MEG};
    let root = crate::commands::bar1_root().ok_or("no BAR1 root reported")?;
    let (bar_phys, bar_virt, bar_len) = crate::nvidia::bar1().ok_or("BAR1 is not mapped")?;
    let (lo, hi) = crate::commands::vram_bounds().ok_or("no pool")?;
    let (fb, bytes) = crate::screen::where_it_is();
    let fb_phys = {
        use x86_64::structures::paging::Translate;
        let m = unsafe { crate::memory::page_table(crate::memory::phys_offset()) };
        m.translate_addr(x86_64::VirtAddr::new(fb)).map(|p| p.as_u64())
    };
    if fb_phys != Some(bar_phys) || bytes == 0 || bytes > lo {
        return Err("the picture is not at the bottom of this card's memory");
    }
    let info = crate::screen::console_info().ok_or("no screen")?;
    let (pitch, shown) = ((info.stride * info.bytes_per_pixel) as u64, (info.width * info.bytes_per_pixel) as u64);
    if shown + 4 > pitch {
        return Err("no word beside the picture to check with");
    }
    let pages = bytes.div_ceil(TWO_MEG);
    if hi.div_ceil(1 << 29) << 29 > PICTURE_AT || PICTURE_AT + pages * TWO_MEG > bar_len || pages > 256 {
        return Err("no room in BAR1 past the pool");
    }
    let rd64 = |at: u64| -> Option<u64> {
        Some(pramin::read(card, at)? as u64 | (pramin::read(card, at + 4)? as u64) << 32)
    };
    let wr64 = |at: u64, v: u64| -> bool { pramin::write(card, at, &v.to_le_bytes()) && rd64(at) == Some(v) };
    let follow = |e: u64| -> Option<u64> {
        let t = ((e >> 8) & 0x1ff_ffff) << 12;
        (e & 1 == 0 && (e >> 1) & 3 == 1 && !(lo..hi).contains(&t)).then_some(t)
    };
    let pd2 = rd64(root).and_then(follow).ok_or("PD3[0] is not a table in the card's memory")?;
    let pd1 = rd64(pd2).and_then(follow).ok_or("PD2[0] is not a table in the card's memory")?;
    let pd1e = pd1 + (PICTURE_AT >> 29) * 8;
    if rd64(pd1e) != Some(0) {
        return Err("BAR1 already maps something there");
    }
    let pd0 = crate::commands::vram_take(4096, 4096, "a BAR1 table").ok_or("no room for a BAR1 table")?;
    crate::thread::hold(&BAR1_TABLES).push(pd0);
    if !pramin::fill(card, pd0, 4096, 0) {
        return Err("a new BAR1 table could not be zeroed");
    }
    for i in 0..pages {
        let want = nvmmu::entry(i * TWO_MEG, Aperture::Video, true, false, false, nvmmu::KIND_GENERIC);
        if !wr64(pd0 + i * 16, want) {
            return Err("a BAR1 entry did not read back");
        }
    }
    if !wr64(pd1e, nvmmu::directory(pd0, Aperture::Video)) {
        return Err("a PD1 entry did not read back");
    }
    bar1_flush(card, root)?;
    // The first row's end and the last row's, past what is shown.
    for at in [pitch - 4, bytes - 4] {
        let word = (bar_virt + PICTURE_AT + at) as *mut u32;
        let (was, got) = unsafe {
            let was = core::ptr::read_volatile(word);
            core::ptr::write_volatile(word, 0xb1a5_00ff);
            core::arch::x86_64::_mm_mfence();
            let got = core::ptr::read_volatile(word);
            core::ptr::write_volatile(word, 0);
            core::arch::x86_64::_mm_mfence();
            (was, got)
        };
        crate::log_println!("  gpu: BAR1 at the picture's {:#x}: {:#x} there, 0xb1a500ff written, {:#x} read back",
            at, was, got);
        if got != 0xb1a5_00ff {
            return Err("a word did not travel to the picture");
        }
    }
    // Mapped for as long as the kernel runs, and as long as the picture was.
    unsafe { crate::screen::move_to(bar_virt + PICTURE_AT) };
    // Nothing is drawn: with the desktop up the glass is the compositor's.
    crate::log_println!("  gpu: the console draws there from {} ms after power on; it is {}",
        crate::time::ms_since(0), if crate::screen::is_windowed() { "in the desktop's window" } else { "ON THE GLASS" });
    Ok(PICTURE_AT)
}

/// What BAR1 has remembered of its tables dropped, after they changed. BAR1
/// translates through the hub's TLB, which the invalidate from a channel
/// need not reach on this generation: BAR1 bound again through its own block
/// register, then the hub TLB told through the MMU's invalidate registers -
/// the order a GA106 bring-up elsewhere needed.
fn bar1_flush(card: &crate::nvidia::Card, root: u64) -> Result<(), &'static str> {
    invalidate_pdb(root, PDB_VID_MEM).map_err(|_| "the BAR1 directory could not be invalidated")?;
    if !bar1_rebind(card) {
        return Err("BAR1 could not be bound again");
    }
    if !hub_invalidate(card, root) {
        return Err("the hub's TLB could not be invalidated for BAR1");
    }
    Ok(())
}

/// The PD0 tables `bar1_build` took from the pool: the kernel's for
/// good, and the only pool memory a BAR1 directory entry may point at.
static BAR1_TABLES: crate::lock::Mutex<Vec<u64>> = crate::lock::Mutex::new(Vec::new());

/// Whether BAR1 maps the pool (`bar1_build` passed): what VRAM a
/// program's processor writes needs.
static BAR1_READY: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

pub fn bar1_ready() -> bool {
    BAR1_READY.load(Ordering::Acquire) && vram_available()
}

/// BAR1's tables built by the kernel under the root the firmware names
/// (VRAM.md, BAR1): the pool mapped at BAR1 offset = card address with
/// 2 MiB pages (Video, cached in L2, generic kind), every entry written
/// through PRAMIN and read back, the firmware's own entries left alone
/// and any live entry where the pool goes refused. New PD0 tables come
/// out of the pool and stay the kernel's. Then the BAR1 page directory
/// is invalidated through the kernel's channel, and at three free places
/// in the pool a word written through PRAMIN is read through BAR1 and
/// one written through BAR1 is read through PRAMIN - zeros put back.
/// The bytes mapped.
fn bar1_build(card: &crate::nvidia::Card) -> Result<u64, &'static str> {
    use crate::gsp::regs::pramin;
    use crate::nvmmu::{self, Aperture, TWO_MEG};
    const PD1_COVERS: u32 = 29;
    let root = crate::commands::bar1_root().ok_or("no BAR1 root reported")?;
    let (_, bar_virt, bar_len) = crate::nvidia::bar1().ok_or("BAR1 is not mapped")?;
    let (lo, hi) = crate::commands::vram_bounds().ok_or("no pool")?;
    let (from, to) = (lo & !(TWO_MEG - 1), hi.div_ceil(TWO_MEG) * TWO_MEG);
    if to > bar_len || to > 1 << 38 {
        return Err("the pool reaches past BAR1");
    }
    let rd64 = |at: u64| -> Option<u64> {
        Some(pramin::read(card, at)? as u64 | (pramin::read(card, at + 4)? as u64) << 32)
    };
    let wr64 = |at: u64, v: u64| -> bool { pramin::write(card, at, &v.to_le_bytes()) };
    // A directory entry's table in the card's memory: not a PTE (bit 0),
    // aperture 1, the video address field alone (bits 32:8) - and never
    // inside the pool, whose memory programs are given, unless it is a
    // table this function took from the pool itself.
    let ours = crate::thread::hold(&BAR1_TABLES).clone();
    let follow = |e: u64| -> Option<u64> {
        let t = ((e >> 8) & 0x1ff_ffff) << 12;
        (e & 1 == 0 && (e >> 1) & 3 == 1 && (!(lo..hi).contains(&t) || ours.contains(&t))).then_some(t)
    };
    let pd2 = follow(rd64(root).ok_or("PD3 unreadable")?).ok_or("PD3[0] is not a table in the card's memory")?;
    let pd1 = follow(rd64(pd2).ok_or("PD2 unreadable")?).ok_or("PD2[0] is not a table in the card's memory")?;
    for k in (from >> PD1_COVERS)..=((to - 1) >> PD1_COVERS) {
        let pd1e = pd1 + k * 8;
        let e = rd64(pd1e).ok_or("PD1 unreadable")?;
        let (pd0, fresh) = match follow(e) {
            Some(t) => (t, false),
            None if e == 0 => {
                let t = crate::commands::vram_take(4096, 4096, "a BAR1 table").ok_or("no room for a BAR1 table")?;
                crate::thread::hold(&BAR1_TABLES).push(t);
                if !pramin::fill(card, t, 4096, 0) {
                    return Err("a new BAR1 table could not be zeroed");
                }
                (t, true)
            }
            None => return Err("a PD1 entry that is neither empty nor a table in the card's memory"),
        };
        let base = k << PD1_COVERS;
        let mut r = from.max(base);
        while r < to.min(base + (1 << PD1_COVERS)) {
            let at = pd0 + ((r >> 21) & 0xff) * 16;
            let want = nvmmu::entry(r, Aperture::Video, true, false, false, nvmmu::KIND_GENERIC);
            let (now_lo, now_hi) = (rd64(at).ok_or("PD0 unreadable")?, rd64(at + 8).ok_or("PD0 unreadable")?);
            if !(now_lo == want && now_hi == 0) {
                if now_lo != 0 || now_hi != 0 {
                    return Err("BAR1 already maps part of where the pool goes");
                }
                if !(wr64(at + 8, 0) && wr64(at, want)) {
                    return Err("a BAR1 entry did not read back");
                }
            }
            r += TWO_MEG;
        }
        // The table is full before anything points at it.
        if fresh && !wr64(pd1e, nvmmu::directory(pd0, Aperture::Video)) {
            return Err("a PD1 entry did not read back");
        }
    }
    bar1_flush(card, root)?;
    // A place in every 512 MiB the pool spans, each 64 KiB free: through
    // BAR1 a word written and read back (the translation, and the
    // processor's path), then the copy engine's zero-fill of its page -
    // which goes through the card's L2 as BAR1 does - read back as zero
    // through BAR1 (the card's writes seen by the processor). PRAMIN is
    // not used to judge: its writes are not seen by an L2 line BAR1 has
    // read (2026-12-27: BAR1 read back the value PRAMIN had replaced).
    let first = from >> PD1_COVERS;
    let last = (to - 1) >> PD1_COVERS;
    let mut checked = 0;
    for k in first..=last {
        let region = (k << PD1_COVERS).max(lo);
        // The first begins with the desktop's two screens: past them.
        let past = |(at, bytes): (u64, u64)| {
            let first = at.max(region).next_multiple_of(0x1_0000);
            (first + 0x1_0000 <= at + bytes && first >> PD1_COVERS == k).then_some(first)
        };
        let at = match crate::commands::vram_gaps().into_iter().find_map(past) {
            Some(at) if k == first => at,
            _ => (region + 0x1_0000) & !0xffff,
        };
        if at + 0x10000 > hi {
            continue;
        }
        let Some(held) = crate::commands::vram_take_at(at, 0x10000, "the BAR1 check") else {
            crate::log_println!("  gpu: BAR1 check: {:#x} is taken - region {} not checked", at, k);
            continue;
        };
        let word = |off: u64| (bar_virt + at + off) as *mut u32;
        let want = 0xb1a5_0000 | k as u32;
        let wrote = unsafe {
            core::ptr::write_volatile(word(0x100), want);
            core::arch::x86_64::_mm_mfence();
            core::ptr::read_volatile(word(0x100))
        };
        // Every fourth region also through the copy engine.
        let filled = if k % 4 == 0 || k == last {
            match scrub(at, 0x1000) {
                Ok(seq) if scrub_wait(seq, 1_000_000) => Some(unsafe { core::ptr::read_volatile(word(0x100)) }),
                _ => None,
            }
        } else {
            unsafe { core::ptr::write_volatile(word(0x100), 0) };
            unsafe { core::arch::x86_64::_mm_mfence() };
            Some(0)
        };
        let ok = wrote == want && filled == Some(0);
        crate::log_println!("  gpu: BAR1 at {:#x} (region {}): {:#x} written, {:#x} read back; the copy engine's fill \
            read {:x?} - {}", at, k, want, wrote, filled, if ok { "right" } else { "WRONG" });
        if !ok {
            // Kept out of the pool: its page may hold the pattern.
            return Err("a word did not travel through BAR1");
        }
        crate::commands::vram_give_now(held);
        checked += 1;
    }
    if checked == 0 {
        return Err("no free place to check BAR1 at");
    }
    Ok(to - from)
}

/// What hangs under BAR1's root, read and said, nothing written: the
/// first step to mapping the pool through BAR1 is knowing what the
/// firmware left there (VRAM.md). Directory entries are followed when
/// they point into the card's memory - read through PRAMIN - and named
/// otherwise; every level's live entries are counted, the first few
/// said, and a leaf - a PTE at any level, bit zero set - is decoded.
fn bar1_survey(card: &crate::nvidia::Card) {
    use crate::gsp::regs::pramin;
    let Some(root) = crate::commands::bar1_root() else {
        crate::log_println!("  gpu: bar1 survey - no root reported");
        return;
    };
    // (entries, bytes an entry, shift of what one entry covers)
    const LEVELS: [(u64, u64, u32, &str); 5] = [
        (4, 8, 47, "PD3"), (512, 8, 38, "PD2"), (512, 8, 29, "PD1"), (256, 16, 21, "PD0"), (512, 8, 12, "PT"),
    ];
    fn walk(card: &crate::nvidia::Card, at: u64, level: usize, va: u64, said: &mut u32, tables: &mut u32) {
        // Bounded: each entry is a PRAMIN read, and this runs every boot.
        *tables += 1;
        if *tables > 24 {
            return;
        }
        let (n, size, shift, name) = LEVELS[level];
        let mut live = 0u32;
        for i in 0..n {
            let lo = pramin::read(card, at + i * size).unwrap_or(0) as u64
                | (pramin::read(card, at + i * size + 4).unwrap_or(0) as u64) << 32;
            let hi = if size == 16 {
                pramin::read(card, at + i * size + 8).unwrap_or(0) as u64
                    | (pramin::read(card, at + i * size + 12).unwrap_or(0) as u64) << 32
            } else { 0 };
            if lo == 0 && hi == 0 {
                continue;
            }
            live += 1;
            let here = va + (i << shift);
            if *said < 48 {
                *said += 1;
                if lo & 1 != 0 {
                    let (page, ap) = crate::nvmmu::decode(lo).unwrap_or((0, crate::nvmmu::Aperture::Video));
                    crate::log_println!("    bar1 {} [{}] va {:#x}: a PTE ({} KiB page) -> {} {:#x}, vol {}, kind {:#x}",
                        name, i, here, (1u64 << shift) >> 10, ap.name(), page, (lo >> 3) & 1, lo >> 56);
                } else {
                    crate::log_println!("    bar1 {} [{}] va {:#x}: {:#018x} {:#018x}", name, i, here, lo, hi);
                }
            }
            if lo & 1 != 0 || level + 1 >= LEVELS.len() {
                continue;
            }
            // Follow the small pointer of a dual entry, or the single
            // form, when it is in the card's memory (aperture 1).
            let e = if size == 16 { hi } else { lo };
            if (e >> 1) & 3 == 1 {
                walk(card, (e >> 8) << 12, level + 1, here, said, tables);
            } else if size == 16 && (lo >> 1) & 3 == 1 && *said < 48 {
                *said += 1;
                crate::log_println!("    bar1 {} [{}]: a big-page table at {:#x}, not followed", name, i, (lo >> 4) << 8);
            }
        }
        if *said < 48 {
            crate::log_println!("    bar1 {} at {:#x} (va {:#x}): {} live entr(ies) of {}", name, at, va, live, n);
        }
    }
    crate::log_println!("  gpu: bar1 survey - root at {:#x}, read through PRAMIN, nothing written:", root);
    let (mut said, mut tables) = (0, 0);
    walk(card, root, 0, 0, &mut said, &mut tables);
    if tables > 24 {
        crate::log_println!("    bar1: stopped after 24 tables");
    }
}

/// The VRAM witness: 64 KiB of the card's memory no page table maps,
/// taken from the pool once it is scrubbed. 0 until then.
static VRAM_WITNESS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
const VRAM_WITNESS_BYTES: u64 = 0x10000;

/// The witness's physical address, how many of its words are not zero,
/// and how many words were read - through PRAMIN, every word.
///
/// A witness found written means a program's channel reached the card's
/// memory by physical address, past every page table: from then on no
/// program is offered VRAM (and the boot log says so).
pub fn vram_witness() -> Option<(u64, u32, u32)> {
    let at = VRAM_WITNESS.load(Ordering::Acquire);
    if at == 0 {
        return None;
    }
    let card = crate::commands::desktop_card()?;
    let words = (VRAM_WITNESS_BYTES / 4) as u32;
    let mut written = 0u32;
    for i in 0..words as u64 {
        if crate::gsp::regs::pramin::read(&card, at + i * 4) != Some(0) {
            written += 1;
        }
    }
    if written != 0 && !VRAM_REFUSED.swap(true, Ordering::AcqRel) {
        crate::log_println!("  gpu: the VRAM witness at {:#x} has {} word(s) written - a program's channel \
            reached the card's memory by physical address. WRONG; no program is offered VRAM from now on",
            at, written);
    }
    Some((at, written, words))
}

/// The kernel's own channel taken down, for poweroff: off the runlist,
/// its objects freed, its memory given back.
pub fn shut_down() {
    SCRUBBING.store(false, Ordering::Release);
    POOL_CLEAN.store(false, Ordering::Release);
    KCH_FENCE.store(core::ptr::null_mut(), Ordering::Release);
    let Some(k) = crate::thread::hold(&KCH).take() else { return };
    let clean = crate::commands::with_firmware_within(2000, |fw| kernel_firmware_down(fw, 4)).unwrap_or(false);
    if clean {
        kernel_discard(k);
    } else {
        core::mem::forget(k);
    }
}

/// `heard_rc`'s mapping, checked at boot before any channel exists (and
/// left as found): an RC on the graphics engine naming channel id 1 is
/// slot 0's; the desktop's id 0, the kernel's own `KCH_ID` and any
/// engine but graphics are no program's; the first exception heard is
/// the one kept.
pub fn check_rc_mapping() {
    use crate::check::record;
    let heard = |slot: usize| RC_HEARD[slot].load(Ordering::Acquire);
    let mapped = heard_rc(ENGINE_GR, 1, RC_MMU_FAULT) == Some(0)
        && heard_rc(ENGINE_GR, SLOTS as u32, RC_PBDMA_ERROR) == Some(SLOTS - 1);
    let first_kept = heard_rc(ENGINE_GR, 1, RC_GR_EXCEPTION) == Some(0)
        && heard(0) == HEARD | RC_MMU_FAULT && heard(SLOTS - 1) == HEARD | RC_PBDMA_ERROR;
    let others = heard_rc(ENGINE_GR, 0, RC_MMU_FAULT).is_none()
        && heard_rc(ENGINE_GR, KCH_ID, RC_MMU_FAULT).is_none()
        && heard_rc(ENGINE_GR + 1, 2, RC_MMU_FAULT).is_none()
        && (1..SLOTS - 1).all(|s| heard(s) == 0);
    for slot in RC_HEARD.iter() {
        slot.store(0, Ordering::Release);
    }
    record("an RC names a program slot", mapped && first_kept && others,
           "graphics engine, channel id = slot + 1; the desktop's (0), the kernel's \
            and other engines' ids are no program's; the first exception kept");
    record("the witness sits below the context", WITNESS_VA + 0x1000 == CONTEXT_VA
           && WITNESS_VA > FENCE_VA && CONTEXT_VA < window_va(0),
           "one privileged page directly under CONTEXT_VA, clear of the channel's \
            page, its fence and the windows");
}

/// What the channel itself recorded about a fault: the address the card
/// could not reach, the type (`FAULT_PDE` 0, `FAULT_PTE` 2,
/// `FAULT_PRIV_VIOLATION` 5, `FAULT_RO_VIOLATION` 6, ...) and the
/// firmware's name for it. None when the firmware would not say; the
/// refusal is in the log.
fn fault_record(slot: usize) -> Option<(u64, u32, alloc::string::String)> {
    let (_, chan, _, _) = handles(slot);
    let answer = crate::commands::with_firmware(|fw| fw.control(chan, GET_MMU_FAULT_INFO, &[0u8; 104]));
    match answer {
        Some((0, a)) if a.len() >= 44 => {
            let w = |at: usize| u32::from_le_bytes([a[at], a[at + 1], a[at + 2], a[at + 3]]);
            let va = ((w(0) as u64) << 32) | w(4) as u64;
            let mut name = alloc::string::String::new();
            for &b in &a[12..44] {
                if b == 0 { break; }
                name.push(if (0x20..0x7f).contains(&b) { b as char } else { '.' });
            }
            Some((va, w(8), name))
        }
        Some((s, _)) => {
            crate::log_println!("  gpu: slot {}'s fault record: {}", slot,
                crate::commands::status_name(s));
            None
        }
        None => None,
    }
}

/// The fault record, said in the log.
fn say_the_fault_record(slot: usize) {
    if let Some((va, kind, name)) = fault_record(slot) {
        crate::log_println!("  gpu: slot {}'s fault record: address {:#x}, type {} (\"{}\")",
            slot, va, kind, name);
    }
}

/// Whether the firmware has taken `ch` down, noticed here the first time
/// it is asked after the queue's reader heard it: the exception kept,
/// the channel's fault record fetched (one firmware call, once - for
/// any exception, since a shader's bad access may come as a GR exception
/// rather than an MMU fault; a record that is not one says
/// UNRECOGNIZED_FAULT, type u32::MAX), and one line in the log. Called with `CHANNELS` held,
/// which is the order `open` takes the two locks in too.
/// Whether `ch` has been lost, marked the first time anything looks.
/// No firmware call here: every caller holds CHANNELS, and a firmware
/// call waits with interrupts let in, where the holder can be preempted
/// while another thread of the same core spins for CHANNELS with them
/// off - which is how a lost D3D11 program froze the machine, poweroff
/// included (2026-12-23). The fault record is fetched by `fault_after`,
/// with no lock held.
fn notice_loss(ch: &mut Channel) -> Option<Lost> {
    if ch.lost.is_none() {
        let heard = RC_HEARD[ch.slot].load(Ordering::Acquire);
        if heard != 0 {
            let exception = heard & !HEARD;
            let whose = if ch.owner == KERNEL {
                alloc::string::String::from("the kernel's test channel")
            } else {
                alloc::format!("the channel of process {}", ch.owner)
            };
            crate::log_println!("  gpu: {} (slot {}) is lost: exception {} ({}) - from now on its \
                waits, submits, acquires and presents are refused at once, and closing it gives \
                everything back", whose, ch.slot, exception, exception_name(exception));
            ch.lost = Some(Lost { exception, fault: None, asked: false, sm: None, settled: false });
        }
    }
    ch.lost
}

/// The fault record of `owner`'s lost channel, asked of the firmware
/// once, with no lock of this file held, and kept with the loss - and
/// for a GR exception, the faulting warp's PC (`shader_fault_after`).
/// Called by `status`, and by the system call after any call of a
/// program's was refused because its channel is lost, so the log says
/// it whether or not the program asks: nothing to do once asked.
pub fn fault_after(owner: u64) {
    let (slot, stamp) = {
        let mut all = crate::thread::hold(&CHANNELS);
        let Some(ch) = all.iter_mut().flatten().find(|c| c.owner == owner) else { return };
        match ch.lost.as_mut() {
            Some(l) if !l.asked => {
                l.asked = true;
                (ch.slot, SLOT_GEN[ch.slot].load(Ordering::Acquire))
            }
            _ => return,
        }
    };
    let record = fault_record(slot);
    match &record {
        Some((va, kind, name)) => crate::log_println!("  gpu: slot {}'s fault record: {} (type {}) at {:#x}",
                                                      slot, name, kind, va),
        None => crate::log_println!("  gpu: slot {} has no fault record", slot),
    }
    let exception = {
        let mut all = crate::thread::hold(&CHANNELS);
        let Some(ch) = all.iter_mut().flatten().find(|c| c.owner == owner) else { return };
        let Some(l) = ch.lost.as_mut() else { return };
        l.fault = record.map(|(va, kind, _)| (kind, va));
        l.exception
    };
    if exception == RC_GR_EXCEPTION {
        shader_fault_after(owner, slot, stamp);
    }
    let mut all = crate::thread::hold(&CHANNELS);
    if let Some(l) = all.iter_mut().flatten().find(|c| c.owner == owner).and_then(|c| c.lost.as_mut()) {
        l.settled = true;
    }
}

/// A GR exception's warp, asked after and said: the SM's report from
/// the firmware (a debugger object on the lost channel, made and freed
/// here, with no lock of this file held - it is firmware calls) and from
/// the SM's registers as the queue's reader read them, then the PC
/// placed in the code the program registered, with the bytes found
/// there. Kept in the loss for `sm_fault`. Never before the RC: a
/// debugger that exists when the fault happens defers the recovery.
fn shader_fault_after(owner: u64, slot: usize, stamp: u32) {
    use crate::smfault;
    let (_, chan, _, gr) = handles(slot);
    let seen = smfault::take_seen();
    // Asked only while the slot is still this channel's: checked inside
    // the conversation, which `close` needs to free the objects, after
    // bumping the generation (SLOT_GEN).
    let asked = crate::commands::with_firmware(|fw| {
        if SLOT_GEN[slot].load(Ordering::Acquire) != stamp {
            return (Vec::new(), alloc::vec![alloc::string::String::from(
                "the channel was closed before the firmware could be asked about it")]);
        }
        smfault::ask_the_firmware(fw, debugger_handle(slot), chan, gr)
    });
    let mut reports: Vec<smfault::Report> = Vec::new();
    match asked {
        Some((found, said)) => {
            for line in said {
                crate::log_println!("  gpu: slot {}: {}", slot, line);
            }
            reports.extend(found);
        }
        None => crate::log_println!("  gpu: slot {}: no firmware to ask for the SM's error state", slot),
    }
    match seen {
        Some((r, readable, now)) => {
            crate::log_println!("  gpu: slot {}: the SM's registers when the message came: {} - the \
                warp ESR read back {:#x}{}", slot, r.say(), now,
                if readable { "" } else { "; the PC registers were not readable, so that PC is not one" });
            if readable {
                reports.push(r);
            }
        }
        None => crate::log_println!("  gpu: slot {}: no SM warp exception was heard from the firmware \
            before this loss", slot),
    }
    for r in &reports {
        if r.source == smfault::Source::Firmware {
            crate::log_println!("  gpu: slot {}: {}", slot, r.say());
        }
    }
    // The PC to name: the firmware's for an SM with a warp error, else
    // the registers'. A PC of zero is no PC.
    // A firmware report whose warp ESR is the one the message gave comes
    // first (another SM's left-over state would not match it), then any
    // with a warp error, then the registers'.
    let said_esr = seen.map(|(r, _, _)| r.warp_esr);
    let firmware = |r: &&smfault::Report| r.source == smfault::Source::Firmware && r.warp_esr & 0xffff != 0 && r.pc != 0;
    let best = reports.iter().filter(firmware).find(|r| Some(r.warp_esr) == said_esr)
        .or_else(|| reports.iter().find(firmware))
        .or_else(|| reports.iter().find(|r| r.source == smfault::Source::Registers && r.pc != 0))
        .copied();
    let mut all = crate::thread::hold(&CHANNELS);
    let Some(ch) = all.iter_mut().flatten().find(|c| c.owner == owner) else { return };
    let Some(r) = best else {
        crate::log_println!("  gpu: slot {}: the faulting warp's PC is not known - neither the firmware \
            nor the SM's registers gave one", slot);
        return;
    };
    let place = smfault::place_pc(&ch.code, r.pc);
    let mut bytes = [0u8; 16];
    let read = ch.read_card(r.pc & !0xf, &mut bytes);
    let there = if read {
        let mut t = alloc::string::String::new();
        for b in bytes {
            t.push_str(&alloc::format!("{:02x}", b));
        }
        t
    } else {
        alloc::string::String::from("(not in this channel's memory)")
    };
    match &place {
        Some((c, off)) => crate::log_println!("  gpu: slot {}: {}; the 16 bytes there: {}", slot,
                                              smfault::say_place(r.pc, c, *off), there),
        None => crate::log_println!("  gpu: slot {}: PC {:#x} is in no code this program registered \
            ({} range(s)); the 16 bytes there: {}", slot, r.pc, ch.code.len(), there),
    }
    if let Some(l) = ch.lost.as_mut() {
        l.sm = Some(SmFault { report: r, place });
    }
}

/// Code at `va..va + bytes` in `owner`'s channel, by the program's own
/// account: kept so a faulting PC can be named. The range must be
/// memory the channel has; the oldest entries are forgotten past
/// `smfault::MAX_CODE`.
pub fn note_code(owner: u64, code: crate::smfault::Code) -> Result<(), Refusal> {
    let mut all = crate::thread::hold(&CHANNELS);
    let ch = all.iter_mut().flatten().find(|c| c.owner == owner).ok_or(Refusal::NoChannel)?;
    let end = code.va.checked_add(code.bytes as u64).ok_or(Refusal::Range)?;
    // The channel's memory is of two kinds, the machine's and the card's
    // own, and code may be in either. Only the first was looked in, and
    // the driver has kept its shaders in the card's since its heap moved
    // there: every one of them was refused - 726 on one boot of the
    // laptop - and a faulting shader would have had no name.
    let within = ch.memory.iter().any(|m| code.va >= m.gpu && end <= m.gpu + m.bytes())
        || ch.vram.iter().any(|m| code.va >= m.gpu && end <= m.gpu + m.bytes);
    if code.bytes == 0 || code.header > code.bytes || !within {
        return Err(Refusal::Range);
    }
    if ch.code.len() >= crate::smfault::MAX_CODE {
        ch.code.drain(..crate::smfault::MAX_CODE / 4);
    }
    ch.code.push(code);
    Ok(())
}

/// What the SM said about `owner`'s lost channel's faulting warp:
/// listening up to `listen_ms` for the loss, as `status` does (and
/// asking, once, as it does). None when the channel is not lost, or was
/// lost some other way, or no PC was had.
pub fn sm_fault(owner: u64, listen_ms: u64) -> Result<Option<SmFault>, Refusal> {
    let began = crate::time::cycles();
    loop {
        let st = status(owner, listen_ms)?;
        // Another thread of the program may be asking right now: its
        // answer, not "nothing", once it is in - a few firmware calls.
        match st.lost {
            Some(l) if !l.settled && crate::time::us_since(began) < 10_000_000 => crate::thread::yield_now(),
            lost => return Ok(lost.and_then(|l| l.sm)),
        }
    }
}

/// Whether any program's work is still on the card: a long one submits
/// nothing more while it runs. A lost channel's never ends, and is not.
pub fn at_work() -> bool {
    crate::thread::hold(&CHANNELS).iter().flatten()
        .any(|c| c.lost.is_none() && (c.fence_now().wrapping_sub(c.submitted) as i32) < 0)
}

/// How often a waiting thread reads the firmware's queue for news of its
/// channel: often enough that a lost channel's wait ends within a few
/// milliseconds, and an empty queue costs one read of shared memory.
const LISTEN_US: u64 = 2000;

/// A channel for `owner`, or the one it has.
pub fn open(owner: u64) -> Result<usize, Refusal> {
    crate::cardpower::asked();
    let mut all = crate::thread::hold(&CHANNELS);
    if let Some(s) = all.iter().position(|c| c.as_ref().is_some_and(|c| c.owner == owner)) {
        return Ok(s);
    }
    let slot = all.iter().position(|c| c.is_none()).ok_or(Refusal::NoSlot)?;
    let (usermode, method_bytes, runlist) =
        crate::commands::channel_facts().ok_or(Refusal::NoCard)?;
    let card = crate::commands::desktop_card().ok_or(Refusal::NoCard)?;
    // No program channel without the kernel's: it is what every change
    // to this channel's tables will be invalidated through.
    kernel_channel_up(&card)?;
    // A program's shaders reach the card through BAR1: with it jammed the
    // card runs whatever lay in that memory before.
    if bar1_ready() {
        bar1_mend(&card, "a program asks for a channel");
    }

    let (Some(userd), Some(method), Some(page), Some(fence_page), Some(witness)) = (
        host(512, 512, Caching::Uncached),
        host(method_bytes as usize, 4096, Caching::WriteBack),
        host(4096, 4096, Caching::Uncached),
        host(4096, 4096, Caching::Uncached),
        host(4096, 4096, Caching::Uncached),
    ) else {
        return Err(Refusal::NoMemory);
    };
    let instance_at = match crate::commands::vram_take(channel::INSTANCE_BYTES, 4096,
                                                       "a program's instance block") {
        Some(at) if crate::gsp::regs::pramin::fill(&card, at, channel::INSTANCE_BYTES, 0) => at,
        Some(at) => {
            crate::commands::vram_give(at);
            for b in [userd, method, page, fence_page, witness] { give_back(b); }
            return Err(Refusal::NoMemory);
        }
        None => {
            for b in [userd, method, page, fence_page, witness] { give_back(b); }
            return Err(Refusal::NoMemory);
        }
    };
    // Whatever was heard about the last channel in this slot is not
    // this one's. (`close` clears it too, after the firmware let go.)
    RC_HEARD[slot].store(0, Ordering::Release);
    let id = slot as u32 + 1;
    let mut ch = Channel {
        owner, slot, instance_at, userd, method, page, fence_page,
        // Small pages everywhere but the device window, where the
        // program's VRAM goes in 64 KiB and 2 MiB pages.
        tables: crate::nvmmu::Builder::with_big_window(DEVICE_AT, DEVICE_AT + DEVICE_SPAN)
            .expect("the device window is 2 MiB-aligned"),
        table_memory: Vec::new(),
        root: 0, put: 0, submitted: 0, 
        memory: Vec::new(), window: window_space(), alias_room: alias_space(),
        vram: Vec::new(), device_room: crate::gpuvm::Space::new(DEVICE_AT, DEVICE_AT + DEVICE_SPAN),
        usermode,
        token: (runlist << 16) | id,
        context: Vec::new(), owned_context: Vec::new(), gr_class: 0, ce_class: 0, compute_class: 0,
        windows: Vec::new(), witness, lost: None, code: Vec::new(),
    };
    // The ring and the kernel's pushes read-only: the card fetches them
    // and has no reason to write them. The fence page writable: each
    // submission's release lands there. The witness privileged.
    let (ring_page, fence_at, witness_at) = (ch.page.phys, ch.fence_page.phys, ch.witness.phys);
    let mapped = ch.enter(CHANNEL_VA, &[ring_page], crate::nvmmu::Aperture::SystemCoherent,
                          false, false)
        && ch.enter(FENCE_VA, &[fence_at], crate::nvmmu::Aperture::SystemCoherent, true, false)
        && ch.enter(WITNESS_VA, &[witness_at], crate::nvmmu::Aperture::SystemCoherent, true, true)
        && ch.write_tables();
    match ch.tables.root() {
        Some(r) if mapped && ch.tables.resolve(CHANNEL_VA) == Some(ring_page)
                   && ch.tables.resolve(FENCE_VA) == Some(fence_at)
                   && ch.tables.resolve(WITNESS_VA) == Some(witness_at) => ch.root = r,
        _ => {
            discard(ch);
            return Err(Refusal::Tables);
        }
    }
    if !ch.lay_out_the_context(&card) {
        discard(ch);
        return Err(Refusal::NoMemory);
    }
    // The page directory's frame may have been an earlier channel's, and
    // the card's TLBs tag what they hold by that address: told before the
    // firmware schedules anything through it.
    // (Refused, this space is simply dropped: the card never saw it.)
    if let Err(why) = invalidate(&ch) {
        discard(ch);
        return Err(why);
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
                ring_va: CHANNEL_VA + RING_AT as u64,
                ring_entries: RING_ENTRIES,
                instance_at: ch.instance_at,
                userd_at: ch.userd.phys,
                method_at: ch.method.phys,
                method_bytes: ch.method.len as u64,
                engine: ENGINE_GR,
                id,
                // A program's: MEM_OP and privileged pages out of reach.
                privileged: false,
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
            retire(ch);
            Err(why)
        }
        None => {
            retire(ch);
            Err(Refusal::NoCard)
        }
    }
}

/// A channel the card may have looked through, given back: its page
/// directory invalidated through the kernel's channel first, so nothing
/// the card's TLBs still hold under it reaches a frame once that frame
/// is someone else's. If the card cannot be told, everything is kept.
fn retire(ch: Channel) -> bool {
    match invalidate(&ch) {
        Ok(()) => {
            discard(ch);
            true
        }
        Err(_) => {
            crate::log_println!("  gpu: slot {}'s memory is kept, not freed: the card could not be \
                told to forget it", ch.slot);
            core::mem::forget(ch);
            false
        }
    }
}

/// Everything a channel holds on the host and the card, given back. Only
/// once the firmware has let go of it, or never had it, and the card's
/// TLBs have forgotten it (`retire`) or never held it.
fn discard(ch: Channel) {
    let Channel { instance_at, userd, method, page, fence_page, witness, table_memory, memory,
                  owner, owned_context, vram, .. } = ch;
    for at in owned_context {
        crate::commands::vram_give(at);
    }
    // The card's TLBs have forgotten them (`retire`). A processor view is
    // unmapped when this is the owner's own thread; otherwise the owner
    // is ending - unregistered, no thread of it left to run - and its
    // tables go with it, as its system memory's views do below.
    let here = crate::process::current().map(|p| p.id) == Some(owner);
    for m in vram {
        if here && m.cpu != 0 {
            unsafe { crate::user::unmap_device_view(m.cpu, m.bytes / 0x1000) };
        }
        for e in m.extents {
            crate::commands::vram_give(e.handle);
        }
    }
    for m in memory {
        if here {
            unsafe { crate::user::unmap_view(m.cpu, m.frames.len() as u64) };
        }
        for f in m.frames {
            unsafe { crate::memory::GlobalFrames.deallocate_frame(f) };
        }
    }
    for b in [userd, method, page, fence_page, witness] { give_back(b); }
    for b in table_memory { give_back(b); }
    crate::commands::vram_give(instance_at);
}

/// Pages for `owner`'s channel: (program address, card address).
pub fn memory(owner: u64, bytes: u64) -> Result<(u64, u64), Refusal> {
    if bytes == 0 || owner == KERNEL {
        return Err(Refusal::Range);
    }
    let mut all = crate::thread::hold(&CHANNELS);
    let ch = all.iter_mut().flatten().find(|c| c.owner == owner).ok_or(Refusal::NoChannel)?;
    if bytes > MEMORY_SPAN {
        return Err(Refusal::NoMemory);
    }
    let pages = bytes.div_ceil(0x1000);
    // Frames committed memory was not promised (`vm::take`): taking those
    // would leave a program's later first touch with nothing.
    if !crate::vm::take(pages) {
        return Err(Refusal::NoMemory);
    }
    // The range before the frames, so a window too fragmented for this
    // request costs nothing to refuse; given back on every way out
    // below that does not keep the memory.
    let Some(cpu) = ch.window.reserve(pages * 0x1000, 0x1000, "program") else {
        crate::log_println!("  gpu: slot {}: no run of {} page(s) left in the window ({} MiB of \
            {} taken, the largest gap {} MiB)", ch.slot, pages, ch.window.used() >> 20,
            MEMORY_SPAN >> 20, ch.window.largest_gap() >> 20);
        return Err(Refusal::NoMemory);
    };
    let mut frames = Vec::new();
    if frames.try_reserve_exact(pages as usize).is_err() {
        ch.window.release(cpu);
        return Err(Refusal::NoMemory);
    }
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
                ch.window.release(cpu);
                return Err(Refusal::NoMemory);
            }
        }
    }
    let gpu = card_address(cpu);
    // Marked shared in the program's tables, so the process ending does
    // not free them under the card: `close_all` does, after the channel
    // is down. A mapping that fails part way is taken back whole before
    // the frames go: the pages it did map would otherwise point at
    // frames somebody else is about to be given, and - now that the
    // range is reused - stand in the way of the next request here.
    if !unsafe { crate::user::map_frames_at(&frames, cpu) } {
        unsafe { crate::user::unmap_view(cpu, pages) };
        for f in frames { unsafe { crate::memory::GlobalFrames.deallocate_frame(f) }; }
        ch.window.release(cpu);
        return Err(Refusal::NoMemory);
    }
    let mapped = ch.map(gpu, &frames);
    crate::log_println!("  gpu: slot {} maps {} page(s): program {:#x}, card {:#x} -> {:#x}, \
        leaf entry {:#018x}, resolves to {:x?}, {} table(s), {} MiB of the window taken", ch.slot,
        pages, cpu, gpu, frames[0].start_address().as_u64(), ch.leaf(gpu).unwrap_or(0),
        ch.tables.resolve(gpu), ch.tables.tables.len(), ch.window.used() >> 20);
    if !mapped {
        // Whatever `map` entered may have reached the card's copy of the
        // tables before the write-out failed, and the program can name
        // these addresses whether or not it was told them. So the same
        // order as `free`: entries cleared, written, the card told, and
        // only then the frames back; if the card cannot be told, kept.
        for p in 0..pages {
            ch.tables.unmap(gpu + p * 0x1000);
        }
        unsafe { crate::user::unmap_view(cpu, pages) };
        if ch.write_tables() && invalidate(ch).is_ok() {
            for f in frames { unsafe { crate::memory::GlobalFrames.deallocate_frame(f) }; }
            ch.window.release(cpu);
        } else {
            crate::log_println!("  gpu: slot {} keeps {} page(s) at card {:#x}: a mapping that \
                failed could not be taken back from the card", ch.slot, pages, gpu);
            core::mem::forget(frames);
        }
        return Err(Refusal::Tables);
    }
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
///
/// A fence that has passed is the answer even on a lost channel: that
/// work did finish. A fence that has not, on a channel the firmware has
/// taken down, never will: `Refusal::Lost` at once, polls included -
/// and the firmware's queue is read every `LISTEN_US` while waiting, so
/// a channel taken down mid-wait ends the wait within milliseconds
/// rather than at its timeout, or never under Vulkan's "no timeout".
/// How long a wait must have been for its running out to be said in the
/// log and the firmware asked why: longer than any frame takes.
const ALARMING_MS: u64 = 250;

pub fn wait(owner: u64, seq: u32, timeout_ms: u64) -> Result<(), Refusal> {
    let began = crate::time::cycles();
    let mut heard: Option<u64> = None;
    loop {
        if heard.is_none_or(|at| crate::time::us_since(at) >= LISTEN_US) {
            crate::commands::listen();
            heard = Some(crate::time::cycles());
        }
        let slot = {
            let mut all = crate::thread::hold(&CHANNELS);
            let ch = all.iter_mut().flatten().find(|c| c.owner == owner).ok_or(Refusal::NoChannel)?;
            if (ch.fence_now().wrapping_sub(seq) as i32) >= 0 {
                return Ok(());
            }
            if let Some(lost) = notice_loss(ch) {
                return Err(Refusal::Lost(lost.exception));
            }
            ch.slot
        };
        if timeout_ms == 0 {
            return Err(Refusal::NotYet);
        }
        // A program that has been ended does not need its answer, and
        // the end of its process waits for this thread to come back.
        if crate::thread::leaving() {
            return Err(Refusal::Timeout);
        }
        if crate::time::us_since(began) > timeout_ms * 1000 {
            // A short wait that runs out is a program pacing itself - one
            // that waits a millisecond a frame for its last frame's fence
            // is told "not yet" seventy times a boot - and is its own
            // business, like the question above. Only a wait long enough
            // that the card should have been done is an alarm, and only
            // that asks the firmware what it knows: the asking is a call
            // to the firmware, which a program doing this every
            // millisecond paid for every millisecond.
            if timeout_ms < ALARMING_MS {
                return Err(Refusal::NotYet);
            }
            crate::log_println!("  gpu: slot {} fence {} not reached in {} ms", slot, seq, timeout_ms);
            say_the_fault_record(slot);
            return Err(Refusal::Timeout);
        }
        crate::thread::yield_now();
    }
}

/// Give back pages from `memory`.
///
/// What makes it safe is the order, and none of it rests on the
/// program: the entries are cleared and written out, the TLB is told
/// through the kernel's own channel, that channel's fence - which no
/// program can write - is waited for, and only then do the frames go
/// back. Work of the program's still in flight that touches these pages
/// after that faults its own channel; it cannot reach the frames.
///
/// Before all that, unless `courteous` is false, the program's own fence
/// is given up to two seconds to pass, so a program that frees memory
/// right after submitting work that reads it - which Vulkan forbids, and
/// the driver's own image shadows used to lean on - sees its work finish
/// rather than fault. That wait is a courtesy, not a guarantee: a forged
/// or never-arriving fence only shortens or lengthens it, and the free
/// happens either way.
pub fn free(owner: u64, cpu: u64, courteous: bool) -> Result<(), Refusal> {
    let seq = {
        let all = crate::thread::hold(&CHANNELS);
        let ch = all.iter().flatten().find(|c| c.owner == owner).ok_or(Refusal::NoChannel)?;
        if !ch.memory.iter().any(|m| m.cpu == cpu) {
            return Err(Refusal::Range);
        }
        ch.submitted
    };
    let waited = if courteous { wait(owner, seq, 2000).is_ok() } else { false };
    let mut all = crate::thread::hold(&CHANNELS);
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
    let written = ch.write_tables();
    unsafe { crate::user::unmap_view(m.cpu, m.frames.len() as u64) };
    // If the card cannot be told, the frames are kept: a leak, not a
    // stranger's memory written by a translation the card still holds.
    // And if the tables did not read back right, the card may still see
    // the old entries; kept too.
    let told = if written { invalidate_space(ch.root) } else { Err(Refusal::Tables) };
    let (kseq, us) = match told {
        Ok(t) => t,
        Err(why) => {
            crate::log_println!("  gpu: slot {} keeps {} page(s) at card {:#x} rather than free \
                them: {}", ch.slot, m.frames.len(), m.gpu, why);
            core::mem::forget(m);
            return Err(why);
        }
    };
    if !courteous || !waited {
        crate::log_println!("  gpu: slot {} gave back {} page(s) at card {:#x} {}: entries \
            cleared, the kernel's channel invalidated (its fence {} passed after {} us), and only \
            then the frames went back", ch.slot, m.frames.len(), m.gpu,
            if !courteous { "without waiting for the program's fence" }
            else { "though the program's fence had not passed" }, kseq, us);
    }
    for f in m.frames {
        unsafe { crate::memory::GlobalFrames.deallocate_frame(f) };
    }
    // And the addresses, now that nothing - the program's tables, the
    // card's, its TLB - still maps them to anything.
    ch.window.release(m.cpu);
    for &(at, _, _) in &m.aliases {
        ch.alias_room.release(at);
    }
    Ok(())
}

/// Where a channel's aliases go: right after the card's view of the
/// program's window, in sixteen gigabytes of their own - as much as the
/// window, so every page of it can be seen again once - and under
/// 0x20_0000_0000, the page a boot check proves is unmapped, so below
/// `CHANNEL_VA`, `WITNESS_VA`, the context and the window surfaces.
pub const ALIAS_BASE: u64 = GPU_MEMORY_AT + MEMORY_SPAN;
pub const ALIAS_SPAN: u64 = MEMORY_SPAN;
const _: () = assert!(ALIAS_BASE >= card_address(MEMORY_AT + MEMORY_SPAN)
                      && ALIAS_BASE + ALIAS_SPAN <= 0x20_0000_0000
                      && 0x20_0000_0000 < CHANNEL_VA && CHANNEL_VA < WITNESS_VA
                      && WITNESS_VA < CONTEXT_VA && CONTEXT_VA < window_va(0));

/// Pages of `owner`'s memory - `bytes` from program address `cpu`, both
/// whole pages - mapped again at a new card address with PTE kind
/// `kind`: the card address. What a depth image needs, which NVK binds
/// with its format's kind: the program's view, and its first card
/// address, stay as they were (generic memory), and the image is drawn
/// through the new one. Placed first fit like `memory`; `unalias` and `free`
/// give the range back once the card has been told.
pub fn alias(owner: u64, cpu: u64, bytes: u64, kind: u64) -> Result<u64, Refusal> {
    if bytes == 0 || bytes > ALIAS_SPAN || cpu % 0x1000 != 0 || !crate::nvmmu::kind_allowed(kind) {
        return Err(Refusal::Range);
    }
    let pages = bytes.div_ceil(0x1000);
    let mut all = crate::thread::hold(&CHANNELS);
    let ch = all.iter_mut().flatten().find(|c| c.owner == owner).ok_or(Refusal::NoChannel)?;
    let i = ch.memory.iter()
        .position(|m| cpu >= m.cpu && cpu + pages * 0x1000 <= m.cpu + m.bytes())
        .ok_or(Refusal::Range)?;
    let first = (cpu - ch.memory[i].cpu) / 0x1000;
    let frames: Vec<u64> = ch.memory[i].frames[first as usize..(first + pages) as usize].iter()
        .map(|f| f.start_address().as_u64()).collect();
    let gpu = ch.alias_room.reserve(pages * 0x1000, 0x1000, "alias").ok_or(Refusal::NoMemory)?;
    if !(ch.enter_kind(gpu, &frames, crate::nvmmu::Aperture::SystemCoherent, true, false, kind)
         && ch.write_tables())
    {
        // Entries that reached the builder, or the card, are taken back
        // and the card told before the range can be someone's again;
        // the pages are the memory's either way, so nothing is freed.
        for p in 0..pages {
            ch.tables.unmap(gpu + p * 0x1000);
        }
        if ch.write_tables() && invalidate(ch).is_ok() {
            ch.alias_room.release(gpu);
        }
        return Err(Refusal::Tables);
    }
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
        let all = crate::thread::hold(&CHANNELS);
        let ch = all.iter().flatten().find(|c| c.owner == owner).ok_or(Refusal::NoChannel)?;
        let vram = ch.vram.iter().any(|m| m.aliases.iter().any(|a| a.0 == gpu));
        if !vram && !ch.memory.iter().any(|m| m.aliases.iter().any(|a| a.0 == gpu)) {
            return Err(Refusal::Range);
        }
        ch.submitted
    };
    // A courtesy, as in `free`: the pages stay the memory's either way.
    let _ = wait(owner, seq, 2000);
    let mut all = crate::thread::hold(&CHANNELS);
    let ch = all.iter_mut().flatten().find(|c| c.owner == owner).ok_or(Refusal::NoChannel)?;
    if let Some(bytes) = ch.vram.iter_mut().find_map(|m| {
        let k = m.aliases.iter().position(|a| a.0 == gpu)?;
        Some(m.aliases.remove(k).2)
    }) {
        unmap_device(&mut ch.tables, gpu, bytes);
        let written = ch.write_tables();
        invalidate(ch)?;
        if written {
            ch.device_room.release(gpu);
        }
        return Ok(());
    }
    let mut pages = 0;
    for m in ch.memory.iter_mut() {
        if let Some(k) = m.aliases.iter().position(|a| a.0 == gpu) {
            pages = m.aliases.remove(k).2;
        }
    }
    for p in 0..pages {
        ch.tables.unmap(gpu + p * 0x1000);
    }
    // The range comes back only once the card has forgotten it; if it
    // could not be told, the range stays taken, so no later alias can
    // be entered under a translation the card may still hold.
    let written = ch.write_tables();
    invalidate(ch)?;
    if written && pages > 0 {
        ch.alias_room.release(gpu);
    }
    Ok(())
}

// ---- a program's VRAM ---------------------------------------------------
//
// Memory type 0 of VRAM.md: the card's own memory, no program address.
// The program names it by card address everywhere - free, alias - so
// nothing here ever looks an allocation up by a program address it does
// not have. Mapped Video, VOL clear (cached in the card's L2), in the
// device window: 2 MiB pages where a whole aligned 2 MiB is one extent,
// 64 KiB pages elsewhere. Taken from a pool the boot scrubbed; given
// back through the scrubber, so no program ever sees another's bytes.

/// The device window in every program's space: after the alias range,
/// under 0x20_0000_0000 like everything a channel's streams reach.
pub const DEVICE_AT: u64 = 0x18_0000_0000;
pub const DEVICE_SPAN: u64 = 0x8_0000_0000;
const _: () = assert!(ALIAS_BASE + ALIAS_SPAN <= DEVICE_AT
                      && DEVICE_AT + DEVICE_SPAN <= 0x20_0000_0000
                      && DEVICE_AT % crate::nvmmu::TWO_MEG == 0);

/// What the pool keeps for the kernel and the desktop - instance blocks,
/// contexts, channels opened later - whatever programs ask for.
const VRAM_RESERVE: u64 = 256 << 20;

/// One piece of a program's VRAM: the pool's handle for it, where it is
/// in the card's memory, how long, and its card address.
struct Extent {
    handle: u64,
    phys: u64,
    bytes: u64,
    va: u64,
}

struct VramMemory {
    gpu: u64,
    bytes: u64,
    /// Where the program's processor sees it, through BAR1 (memory type
    /// 2, DEVICE_LOCAL and HOST_VISIBLE); zero for none.
    cpu: u64,
    extents: Vec<Extent>,
    /// The same memory seen again with another kind: (card address,
    /// offset into the allocation, bytes).
    aliases: Vec<(u64, u64, u64)>,
}

/// Whether programs may have VRAM: the pool scrubbed, and the card
/// walking the 64 KiB pages the device window's tables are built from.
pub fn vram_available() -> bool {
    scrubbing() && POOL_CLEAN.load(Ordering::Acquire) && BIG_PAGES_64K.load(Ordering::Acquire)
        && !VRAM_REFUSED.load(Ordering::Acquire)
}

/// What a program is told: (the heap - the pool less the reserve - what
/// this program has, what the pool still has for programs). None when
/// programs get no VRAM.
pub fn vram_info(owner: u64) -> Option<(u64, u64, u64)> {
    if !vram_available() {
        return None;
    }
    reap();
    let (total, free) = crate::commands::vram_sizes();
    let mine = {
        let all = crate::thread::hold(&CHANNELS);
        all.iter().flatten().find(|c| c.owner == owner)
            .map(|c| c.vram.iter().map(|m| m.bytes).sum::<u64>()).unwrap_or(0)
    };
    Some((total.saturating_sub(VRAM_RESERVE), mine, free.saturating_sub(VRAM_RESERVE)))
}

/// `bytes` at card address `va`, physical `phys`, entered Video and
/// cacheable: 2 MiB pages where both addresses are 2 MiB-aligned and a
/// whole 2 MiB remains, 64 KiB pages elsewhere. Not written out.
fn enter_device(tables: &mut crate::nvmmu::Builder, table_memory: &mut Vec<Buffer>, va: u64,
                phys: u64, bytes: u64, kind: u64) -> bool {
    use crate::nvmmu::{Aperture, BIG_PAGE, TWO_MEG};
    let mut place = |_level: usize, size: u64| -> Option<u64> {
        let b = host(size as usize, size, Caching::Uncached)?;
        let at = b.phys;
        table_memory.push(b);
        Some(at)
    };
    let mut done = 0;
    while done < bytes {
        let (v, p, left) = (va + done, phys + done, bytes - done);
        if v % TWO_MEG == 0 && p % TWO_MEG == 0 && left >= TWO_MEG {
            if !tables.map_huge(v, p, Aperture::Video, true, false, false, kind, &mut place) {
                return false;
            }
            done += TWO_MEG;
        } else {
            if !tables.map_leaf(v, p, Aperture::Video, true, false, false, kind, &mut place) {
                return false;
            }
            done += BIG_PAGE;
        }
    }
    true
}

/// Every entry under `[va, va + bytes)` of the device window taken away,
/// whichever page size it was.
fn unmap_device(tables: &mut crate::nvmmu::Builder, va: u64, bytes: u64) {
    use crate::nvmmu::{BIG_PAGE, TWO_MEG};
    let mut at = va;
    while at < va + bytes {
        if tables.huge_at(at) {
            tables.unmap(at);
            at = (at / TWO_MEG + 1) * TWO_MEG;
        } else {
            tables.unmap(at);
            at += BIG_PAGE;
        }
    }
}

/// `bytes` of VRAM for `owner`'s channel: its card address. In 64 KiB
/// steps; one contiguous run when the pool has one, else 2 MiB pieces
/// and 64 KiB ones - the 2 MiB pieces first in the card address range,
/// each at an address congruent to its place in memory, so each is one
/// 2 MiB page.
pub fn vram_memory(owner: u64, bytes: u64) -> Result<u64, Refusal> {
    vram_memory_placed(owner, bytes, false).map(|(gpu, _)| gpu)
}

/// The same, and with `seen` also mapped into the owner at a processor
/// address through BAR1 - write-combining, its own extents only - for
/// memory the program writes and the card reads (VRAM.md, BAR1). Called
/// on the owner's thread. (card address, processor address or zero).
pub fn vram_memory_placed(owner: u64, bytes: u64, seen: bool) -> Result<(u64, u64), Refusal> {
    use crate::nvmmu::{BIG_PAGE, TWO_MEG};
    if bytes == 0 || owner == KERNEL || !vram_available() || (seen && !bar1_ready()) {
        return Err(Refusal::Range);
    }
    let bar1 = if seen { Some(crate::nvidia::bar1().ok_or(Refusal::Range)?.0) } else { None };
    if bytes > DEVICE_SPAN {
        return Err(Refusal::NoMemory);
    }
    let bytes = bytes.div_ceil(BIG_PAGE) * BIG_PAGE;
    reap();
    let mut all = crate::thread::hold(&CHANNELS);
    let ch = all.iter_mut().flatten().find(|c| c.owner == owner).ok_or(Refusal::NoChannel)?;
    if crate::commands::vram_sizes().1 < bytes + VRAM_RESERVE {
        return Err(Refusal::NoMemory);
    }
    // The pieces: (handle, phys, bytes). Taken from the pool, which is
    // clean; given straight back if this fails before any is mapped.
    let mut pieces: Vec<(u64, u64)> = Vec::new();
    let whole_align = if bytes >= TWO_MEG { TWO_MEG } else { BIG_PAGE };
    if let Some(at) = crate::commands::vram_take(bytes, whole_align, "a program's VRAM") {
        pieces.push((at, bytes));
    } else {
        let mut left = bytes;
        while left > 0 {
            let (size, align) = if left >= TWO_MEG { (TWO_MEG, TWO_MEG) } else { (BIG_PAGE, BIG_PAGE) };
            match crate::commands::vram_take(size, align, "a program's VRAM") {
                Some(at) => {
                    pieces.push((at, size));
                    left -= size;
                }
                None => {
                    for (at, _) in pieces {
                        crate::commands::vram_give_now(at);
                    }
                    return Err(Refusal::NoMemory);
                }
            }
        }
    }
    let Some(gpu) = ch.device_room.reserve(bytes, TWO_MEG, "program VRAM") else {
        for (at, _) in pieces {
            crate::commands::vram_give_now(at);
        }
        return Err(Refusal::NoMemory);
    };
    // 2 MiB-multiple pieces at the front, so every one of them starts at
    // a 2 MiB-aligned card address.
    pieces.sort_unstable_by_key(|&(_, b)| core::cmp::Reverse(b % TWO_MEG == 0));
    let mut extents = Vec::with_capacity(pieces.len());
    let mut va = gpu;
    let mut mapped = true;
    for (at, size) in pieces {
        mapped = mapped && enter_device(&mut ch.tables, &mut ch.table_memory, va, at, size,
                                        crate::nvmmu::KIND_GENERIC);
        extents.push(Extent { handle: at, phys: at, bytes: size, va });
        va += size;
    }
    let mapped = mapped && ch.write_tables();
    if !mapped {
        // As `memory`: whatever reached the card is taken back and the
        // card told before the memory goes - here, through the scrubber.
        unmap_device(&mut ch.tables, gpu, bytes);
        if ch.write_tables() && invalidate(ch).is_ok() {
            for e in extents {
                crate::commands::vram_give(e.handle);
            }
            ch.device_room.release(gpu);
        } else {
            core::mem::forget(extents);
        }
        return Err(Refusal::Tables);
    }
    // The processor's view: each extent's BAR1 pages - BAR1 offset is
    // the card address by construction (`bar1_build`) - at the same
    // offsets from a range of the program's window. Undone whole, with
    // the card's mapping, if any page will not map.
    let mut cpu = 0;
    if let Some(bar1) = bar1 {
        let ok = match ch.window.reserve(bytes, BIG_PAGE, "program VRAM, seen by the processor") {
            Some(at) => {
                cpu = at;
                extents.iter().all(|e| unsafe {
                    crate::user::map_device_at(bar1 + e.phys, e.bytes / 0x1000, at + (e.va - gpu))
                })
            }
            None => false,
        };
        if !ok {
            if cpu != 0 {
                unsafe { crate::user::unmap_device_view(cpu, bytes / 0x1000) };
                ch.window.release(cpu);
            }
            unmap_device(&mut ch.tables, gpu, bytes);
            if ch.write_tables() && invalidate(ch).is_ok() {
                for e in extents {
                    crate::commands::vram_give(e.handle);
                }
                ch.device_room.release(gpu);
            } else {
                core::mem::forget(extents);
            }
            return Err(Refusal::NoMemory);
        }
    }
    crate::log_println!("  gpu: slot {} has {} KiB of VRAM at card {:#x} in {} piece(s), first at {:#x}, \
        resolves to {:x?}{}", ch.slot, bytes >> 10, gpu, extents.len(), extents[0].phys, ch.tables.resolve(gpu),
        if cpu != 0 { alloc::format!(", seen by the processor at {:#x}", cpu) } else { alloc::string::String::new() });
    ch.vram.push(VramMemory { gpu, bytes, cpu, extents, aliases: Vec::new() });
    invalidate(ch)?;
    Ok((gpu, cpu))
}

/// `owner`'s VRAM at card address `gpu` given back, in `free`'s order:
/// entries cleared and written, the card told through the kernel's own
/// channel, and only then the extents - into the scrubber, which hands
/// them to the pool once their fill is done.
pub fn vram_free(owner: u64, gpu: u64, courteous: bool) -> Result<(), Refusal> {
    let seq = {
        let all = crate::thread::hold(&CHANNELS);
        let ch = all.iter().flatten().find(|c| c.owner == owner).ok_or(Refusal::NoChannel)?;
        if !ch.vram.iter().any(|m| m.gpu == gpu) {
            return Err(Refusal::Range);
        }
        ch.submitted
    };
    if courteous {
        let _ = wait(owner, seq, 2000);
    }
    let mut all = crate::thread::hold(&CHANNELS);
    let ch = all.iter_mut().flatten().find(|c| c.owner == owner).ok_or(Refusal::NoChannel)?;
    let i = ch.vram.iter().position(|m| m.gpu == gpu).ok_or(Refusal::Range)?;
    let m = ch.vram.remove(i);
    unmap_device(&mut ch.tables, m.gpu, m.bytes);
    for &(at, _, bytes) in &m.aliases {
        unmap_device(&mut ch.tables, at, bytes);
    }
    let told = if ch.write_tables() { invalidate_space(ch.root) } else { Err(Refusal::Tables) };
    if let Err(why) = told {
        crate::log_println!("  gpu: slot {} keeps {} KiB of VRAM at card {:#x} rather than free it: {}",
            ch.slot, m.bytes >> 10, m.gpu, why);
        core::mem::forget(m);
        return Err(why);
    }
    // The processor's view gone from the owner's tables, every core told,
    // before the extents can be scrubbed and given to anyone else. This
    // is the owner's own call, so its tables are the ones active.
    if m.cpu != 0 {
        unsafe { crate::user::unmap_device_view(m.cpu, m.bytes / 0x1000) };
        ch.window.release(m.cpu);
    }
    for e in &m.extents {
        crate::commands::vram_give(e.handle);
    }
    ch.device_room.release(m.gpu);
    for &(at, _, _) in &m.aliases {
        ch.device_room.release(at);
    }
    Ok(())
}

/// `bytes` of `owner`'s VRAM from card address `gpu` - inside one
/// allocation, 64 KiB-aligned - seen again at a new card address as
/// `kind`: a depth image's view, as `alias` gives system memory. The
/// new address.
///
/// A compressible kind only where programs are offered compression, for
/// memory the program's processor cannot see - through BAR1 it would
/// read compressed bytes - and with the start, the size and every piece
/// of memory under it in whole compression pages, as RM aligns them.
pub fn vram_alias(owner: u64, gpu: u64, bytes: u64, kind: u64) -> Result<u64, Refusal> {
    use crate::nvmmu::{BIG_PAGE, TWO_MEG};
    let step = match crate::compression::offered() {
        Some(t) if crate::nvmmu::kind_compressible(kind) => t.page as u64,
        _ if crate::nvmmu::kind_allowed(kind) => BIG_PAGE,
        _ => return Err(Refusal::Range),
    };
    let compressed = crate::nvmmu::kind_compressible(kind);
    if bytes == 0 || bytes > DEVICE_SPAN || gpu % step != 0 {
        return Err(Refusal::Range);
    }
    let bytes = bytes.div_ceil(step) * step;
    let end = gpu.checked_add(bytes).ok_or(Refusal::Range)?;
    let mut all = crate::thread::hold(&CHANNELS);
    let ch = all.iter_mut().flatten().find(|c| c.owner == owner).ok_or(Refusal::NoChannel)?;
    let i = ch.vram.iter().position(|m| gpu >= m.gpu && end <= m.gpu + m.bytes)
        .ok_or(Refusal::Range)?;
    if compressed && ch.vram[i].cpu != 0 {
        return Err(Refusal::Range);
    }
    let offset = gpu - ch.vram[i].gpu;
    // The physical runs under [offset, offset + bytes).
    let mut runs: Vec<(u64, u64)> = Vec::new();
    for e in &ch.vram[i].extents {
        let (lo, hi) = (e.va - ch.vram[i].gpu, e.va - ch.vram[i].gpu + e.bytes);
        let (a, b) = (lo.max(offset), hi.min(offset + bytes));
        if a < b {
            runs.push((e.phys + (a - lo), b - a));
        }
    }
    if compressed && runs.iter().any(|&(phys, len)| phys % step != 0 || len % step != 0) {
        return Err(Refusal::Range);
    }
    let at = ch.device_room.reserve(bytes, TWO_MEG, "a VRAM alias").ok_or(Refusal::NoMemory)?;
    let mut va = at;
    let mut ok = true;
    for (phys, len) in runs {
        ok = ok && enter_device(&mut ch.tables, &mut ch.table_memory, va, phys, len, kind);
        va += len;
    }
    if !(ok && ch.write_tables()) {
        unmap_device(&mut ch.tables, at, bytes);
        if ch.write_tables() && invalidate(ch).is_ok() {
            ch.device_room.release(at);
        }
        return Err(Refusal::Tables);
    }
    ch.vram[i].aliases.push((at, offset, bytes));
    crate::log_println!("  gpu: slot {} sees {} KiB of VRAM at {:#x} again at card {:#x}, kind {:#x}",
                        ch.slot, bytes >> 10, gpu, at, kind);
    invalidate(ch)?;
    Ok(at)
}

/// Put `words` of pushbuffer at card address `gpu` on `owner`'s ring,
/// with the kernel's fence after it. No pushbuffer (`words` 0) is just
/// the fence. Returns the fence's number.
pub fn submit(owner: u64, gpu: u64, words: u32) -> Result<u32, Refusal> {
    if words == 0 {
        return submit_segments(owner, &[]);
    }
    submit_segments(owner, &[Segment { gpu, words, wait: false }])
}

/// Several segments of pushbuffer on `owner`'s ring, in order, then the
/// kernel's fence: one submission, one fence number. Each segment must
/// lie inside memory the channel has - the same check a single segment
/// always had, so a segment that points into a buffer rather than a
/// pushbuffer gives the program nothing it could not already write into
/// a pushbuffer of its own. A segment's `wait` asks the card to fetch it
/// only after everything before it has been processed.
pub fn submit_segments(owner: u64, segments: &[Segment]) -> Result<u32, Refusal> {
    if segments.len() > MAX_SEGMENTS {
        return Err(Refusal::Range);
    }
    crate::cardpower::asked();
    let card = crate::commands::desktop_card().ok_or(Refusal::NoCard)?;
    let began = crate::time::cycles();
    crate::commands::listen();
    let entries = segments.len() as u32 + 1;
    let mut all = loop {
        let mut all = crate::thread::hold(&CHANNELS);
        let ch = all.iter_mut().flatten().find(|c| c.owner == owner).ok_or(Refusal::NoChannel)?;
        if let Some(lost) = notice_loss(ch) {
            return Err(Refusal::Lost(lost.exception));
        }
        if room(ch, entries) {
            break all;
        }
        drop(all);
        if crate::time::us_since(began) > 1_000_000 {
            return Err(Refusal::Full);
        }
        crate::thread::yield_now();
    };
    let ch = all.iter_mut().flatten().find(|c| c.owner == owner).ok_or(Refusal::NoChannel)?;
    // Nothing put on a ring the firmware has taken off the engine: it
    // would never run, and its fence never come.
    if let Some(lost) = notice_loss(ch) {
        return Err(Refusal::Lost(lost.exception));
    }
    for s in segments {
        let end = s.gpu.checked_add(s.words as u64 * 4).ok_or(Refusal::Range)?;
        // Inside one of the program's own allocations: its system memory,
        // or its VRAM - the driver's upload chunks, which hold indirect
        // draws' fragments, are VRAM the processor writes (VRAM.md).
        if s.words == 0 || s.words >= 1 << 21
            || !(ch.memory.iter().any(|m| s.gpu >= m.gpu && end <= m.gpu + m.bytes())
                 || ch.vram.iter().any(|m| s.gpu >= m.gpu && end <= m.gpu + m.bytes))
        {
            return Err(Refusal::Range);
        }
    }
    Ok(ring(ch, &card, segments))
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
        let mut all = crate::thread::hold(&CHANNELS);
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

/// The window's slot and its image count, for a channel that mapped it
/// and is not lost: a lost channel draws nothing more, so it has no
/// image to acquire and no frame to present.
fn swapchain_of(owner: u64, handle: usize) -> Result<(usize, usize), Refusal> {
    let mut all = crate::thread::hold(&CHANNELS);
    let ch = all.iter_mut().flatten().find(|c| c.owner == owner).ok_or(Refusal::NoChannel)?;
    if let Some(lost) = notice_loss(ch) {
        return Err(Refusal::Lost(lost.exception));
    }
    ch.windows.iter().find(|w| w.0 == handle).map(|w| (w.1, w.3)).ok_or(Refusal::Range)
}

/// An image of `handle`'s swapchain the program may draw into now: not
/// the front, not the one the compositor is reading. With one image,
/// that image once the compositor is not reading it.
pub fn acquire(owner: u64, handle: usize, timeout_ms: u64) -> Result<usize, Refusal> {
    crate::commands::listen();
    let (k, count) = swapchain_of(owner, handle)?;
    let began = crate::time::cycles();
    loop {
        // A present whose frame has finished is shown first, so its
        // image is the front and the one before it comes free.
        settle(k);
        // Read while nobody is part way through showing a frame: one
        // taken from the slot but not yet the front is neither pending
        // nor front, and must not be handed out.
        if let Some(_showing) = SHOWING[k].try_lock() {
            let pending = PENDING.lock()[k].map(|p| p.image);
            let s = crate::window::SWAP[k].load(Ordering::Acquire);
            let (f, r) = (crate::window::front(s), crate::window::reading(s));
            if count == 1 {
                if r != 0 && pending.is_none() {
                    PACE.note_acquire(began);
                    return Ok(0);
                }
            } else if let Some(j) = (0..count).find(|&j| j != f && j != r && Some(j) != pending) {
                PACE.note_acquire(began);
                return Ok(j);
            }
        }
        if crate::time::us_since(began) > timeout_ms * 1000 || crate::thread::leaving() {
            return Err(Refusal::Timeout);
        }
        crate::thread::yield_now();
    }
}

/// A present the card has not finished drawing: shown once its fence
/// passes and, for FIFO, once the frame before it has been copied. One
/// per window - the program is a frame ahead of the card at most.
#[derive(Clone, Copy)]
struct Pending {
    owner: u64,
    handle: usize,
    image: usize,
    fence: u32,
    fifo: bool,
}

static PENDING: crate::lock::Mutex<[Option<Pending>; crate::window::SURFACES]> =
    crate::lock::Mutex::new([None; crate::window::SURFACES]);

/// Held from taking a present out of `PENDING` until it is the front, so
/// two showers - the compositor and the program - cannot flip frames out
/// of order, and acquire never sees a frame between the two. Only ever
/// tried, never waited on: whoever finds it held comes back later.
static SHOWING: [crate::lock::Mutex<()>; crate::window::SURFACES] =
    [const { crate::lock::Mutex::new(()) }; crate::window::SURFACES];

/// `SHOWING[k]` for a caller that must have it - a present placing its
/// frame, a window or channel going: tried until whoever is showing has
/// finished, which never takes long and never waits on the caller.
fn hold_showing(k: usize) -> crate::lock::MutexGuard<'static, ()> {
    loop {
        if let Some(g) = SHOWING[k].try_lock() {
            return g;
        }
        crate::thread::yield_now();
    }
}

/// Whether `p`'s fence has reached its number, without waiting. None
/// when it never will: the channel is gone, the firmware took it down,
/// or the window is no longer in that channel's slot `k`.
fn reached(p: &Pending, k: usize) -> Option<bool> {
    let mut all = crate::thread::hold(&CHANNELS);
    let ch = all.iter_mut().flatten().find(|c| c.owner == p.owner)?;
    if !ch.windows.iter().any(|w| w.0 == p.handle && w.1 == k) {
        return None;
    }
    if (ch.fence_now().wrapping_sub(p.fence) as i32) >= 0 {
        return Some(true);
    }
    if notice_loss(ch).is_some() {
        return None;
    }
    Some(false)
}

/// What became of slot `k`'s pending present.
#[derive(PartialEq)]
enum Settled {
    /// Nothing was pending, or it has just been shown.
    Clear,
    /// Its frame is still being drawn, or the last is still being copied.
    NotYet,
    /// Its frame will never finish: dropped, and the owner's next call
    /// hears why.
    Dropped,
}

/// Slot `k`'s pending present shown if its frame is finished. Never
/// waits: the compositor calls this every pass, and acquire and present
/// in their loops. One shower at a time, by `SHOWING`; a caller that
/// finds another showing hears "not yet" and looks again.
fn settle(k: usize) -> Settled {
    let Some(_showing) = SHOWING[k].try_lock() else { return Settled::NotYet };
    let Some(p) = PENDING.lock()[k] else { return Settled::Clear };
    match reached(&p, k) {
        None => {
            let mut held = PENDING.lock();
            if held[k].is_some_and(|q| q.fence == p.fence && q.owner == p.owner) {
                held[k] = None;
            }
            return Settled::Dropped;
        }
        Some(false) => return Settled::NotYet,
        Some(true) => {}
    }
    if p.fifo {
        // FIFO: every frame shown, so the last must have been copied.
        let last = crate::window::LAST_PRESENT[k].load(Ordering::Acquire);
        let staged = crate::window::WIN_STAGED[k].load(Ordering::Acquire);
        if last != 0 && (staged == u64::MAX || staged < last) {
            crate::commands::hurry();
            return Settled::NotYet;
        }
    }
    {
        let mut held = PENDING.lock();
        match held[k] {
            Some(q) if q.fence == p.fence && q.owner == p.owner && q.image == p.image => held[k] = None,
            // Forgotten with its window meanwhile.
            _ => return Settled::Clear,
        }
    }
    show(k, p);
    Settled::Clear
}

/// Every window's finished frames shown: the compositor, each pass,
/// before it looks for damage - so a frame is on the glass within a
/// millisecond of the card finishing it, whatever its program is doing.
pub fn settle_presents() {
    // Which have one, looked up once: there is a surface for every
    // window a program may show, most of them with nothing pending most
    // of the time, and this is asked a thousand times a second.
    let pending: [bool; crate::window::SURFACES] = {
        let held = PENDING.lock();
        core::array::from_fn(|k| held[k].is_some())
    };
    for (k, _) in pending.iter().enumerate().filter(|(_, p)| **p) {
        settle(k);
    }
}

/// A finished frame made the front, and the compositor told.
fn show(k: usize, p: Pending) {
    // The front first, the damage second: a copy chosen in between
    // carries the new image under the old count, and is copied again -
    // never the old image under the new count.
    let n = SEEN[k].fetch_add(1, Ordering::Relaxed) + 1;
    if matches!(n, 1 | 2 | 3 | 60 | 600) {
        say_the_picture(p.owner, p.handle, p.image, n);
    }
    // And now and then the whole frame, for a file (shots.rs).
    if crate::shots::due(p.owner, k, n) {
        if let Some((sk, images, len, stride, width, height)) = crate::window::surface_for(p.handle, p.owner) {
            if let Some(&base) = images.get(p.image).filter(|a| **a != 0) {
                crate::shots::capture(p.owner, sk, n, base, len, stride, width, height);
            }
        }
    }
    crate::window::flip(k, p.image);
    crate::commands::hurry();
    // The damage, said directly: the card drew the window where the
    // compositor reads it, so there is nothing to copy - and this runs
    // on the compositor's own thread, which takes no screen lock it
    // could wait on behind a console print.
    let made = crate::window::WIN_GEN[k].fetch_add(1, Ordering::AcqRel) + 1;
    crate::window::LAST_PRESENT[k].store(made, Ordering::Release);
}

/// `image` of `handle`'s swapchain holds a finished frame once fence
/// `fence` is reached: it becomes the front then. The present does not
/// wait for it - the program goes on to its next frame while the card
/// draws this one, and the compositor shows it when the fence passes.
/// What it waits for is the present before it: one frame in flight per
/// window, so the program is never more than a frame ahead. FIFO shows
/// every frame, each once the last has been copied; mailbox does not
/// wait for copies. The value is the window's damage count now.
pub fn present(owner: u64, handle: usize, image: usize, fence: u32, fifo: bool)
    -> Result<u64, Refusal>
{
    let (k, count) = swapchain_of(owner, handle)?;
    if image >= count {
        return Err(Refusal::Range);
    }
    let t0 = crate::time::cycles();
    loop {
        match settle(k) {
            Settled::Clear => break,
            Settled::Dropped => {
                // The frame before will never finish: why, from the
                // channel, or that it is gone.
                wait(owner, fence, 0)?;
                break;
            }
            Settled::NotYet => {}
        }
        if crate::thread::leaving() || crate::time::us_since(t0) > 1_000_000 {
            // A frame that has not finished in a second is not waited
            // for again: dropped, so one bad fence costs one present,
            // not every present after it.
            let _showing = hold_showing(k);
            PENDING.lock()[k] = None;
            return Err(Refusal::Timeout);
        }
        crate::commands::listen();
        crate::thread::yield_now();
    }
    {
        // Placed while nobody is showing, and only if the window is
        // still this program's on slot `k` and the fence is one it was
        // given: a fence ahead of every submission would never pass.
        let _showing = hold_showing(k);
        if swapchain_of(owner, handle)?.0 != k {
            return Err(Refusal::Range);
        }
        {
            let all = crate::thread::hold(&CHANNELS);
            let ch = all.iter().flatten().find(|c| c.owner == owner).ok_or(Refusal::NoChannel)?;
            if (ch.submitted.wrapping_sub(fence) as i32) < 0 {
                return Err(Refusal::Range);
            }
        }
        PENDING.lock()[k] = Some(Pending { owner, handle, image, fence, fifo });
    }
    // A frame already finished - a small one, or one the program waited
    // for itself - is shown now rather than at the compositor's next pass.
    settle(k);
    crate::commands::hurry();
    PACE.note_present(t0);
    Ok(crate::window::WIN_GEN[k].load(Ordering::Acquire))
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
/// seconds while it presents: how long presents waited for the frame
/// before theirs to be shown, how long acquires waited, how far apart presents were and how
/// many gaps were longer than a vblank and a half - and which core the
/// program ran on. Measured because a guess about it was wrong once.
struct Pace {
    since: core::sync::atomic::AtomicU64,
    presents: core::sync::atomic::AtomicU64,
    fence_us: core::sync::atomic::AtomicU64,
    fifo_max: core::sync::atomic::AtomicU64,
    acquire_us: core::sync::atomic::AtomicU64,
    acquire_max: core::sync::atomic::AtomicU64,
    last: core::sync::atomic::AtomicU64,
    slow_gaps: core::sync::atomic::AtomicU64,
    gap_max: core::sync::atomic::AtomicU64,
}

/// How hot the card says it is, for the pacing line: a frame rate that
/// falls while this climbs is the card slowing itself down. The raw
/// register beside it, since what it means is not NVIDIA's word.
pub fn heat() -> alloc::string::String {
    let Some(card) = crate::commands::desktop_card() else { return "no card".into() };
    let r = crate::therm::temperature(crate::needs::Window::open(&card));
    let mut said = match r.tenths {
        Some(t) => alloc::format!("card at {}.{} C ({:#010x})", t / 10, t % 10, r.raw),
        None => alloc::format!("card temperature unread ({:#010x})", r.raw),
    };
    // The processor and the card share their cooling.
    let rest = crate::fan::now();
    if !rest.is_empty() {
        said.push_str("; ");
        said.push_str(&rest);
    }
    if crate::boost::is_off() || crate::boost::capped().is_some() {
        said.push_str(", ");
        said.push_str(&crate::boost::limit_text());
    }
    said
}

static PACE: Pace = Pace {
    since: core::sync::atomic::AtomicU64::new(0),
    presents: core::sync::atomic::AtomicU64::new(0),
    fence_us: core::sync::atomic::AtomicU64::new(0),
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

    fn note_present(&self, t0: u64) {
        let waited = crate::time::us_since(t0);
        self.fence_us.fetch_add(waited, Ordering::Relaxed);
        self.fifo_max.fetch_max(waited, Ordering::Relaxed);
        let now = crate::time::cycles();
        let last = self.last.swap(now, Ordering::Relaxed);
        // Nothing presented for two seconds: another program's first
        // frame, or this one's after a rest. Counted from here, and the
        // card's temperature before the work said.
        if last == 0 || crate::time::ms_since(last) > 2000 {
            for a in [&self.presents, &self.fence_us, &self.fifo_max, &self.acquire_us, &self.acquire_max,
                      &self.slow_gaps, &self.gap_max] {
                a.store(0, Ordering::Relaxed);
            }
            self.since.store(now, Ordering::Relaxed);
            crate::log_println!("  gpu heat: {} as the first frame is presented", heat());
        } else {
            let gap = crate::time::us_since(last);
            self.gap_max.fetch_max(gap, Ordering::Relaxed);
            if gap > 9_100 {
                self.slow_gaps.fetch_add(1, Ordering::Relaxed);
            }
        }
        let n = self.presents.fetch_add(1, Ordering::Relaxed) + 1;
        let since = self.since.load(Ordering::Relaxed);
        if crate::time::ms_since(since) >= 5000 {
            let take = |a: &core::sync::atomic::AtomicU64| a.swap(0, Ordering::Relaxed);
            crate::log_println!("  gpu pacing: {} presents in {} ms on core {}; waited for the \
                frame before {} us average, {} at most; acquire {} us average, {} at \
                most; {} gaps over 9.1 ms, the longest {} us; {}", n,
                crate::time::ms_since(since), crate::percpu::core_index(),
                take(&self.fence_us) / n, take(&self.fifo_max),
                take(&self.acquire_us) / n, take(&self.acquire_max),
                take(&self.slow_gaps), take(&self.gap_max), heat());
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
    // Held through the unmapping: nothing shows a frame on a slot that
    // is changing hands.
    let _showing = hold_showing(k);
    PENDING.lock()[k] = None;
    let mut all = crate::thread::hold(&CHANNELS);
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
    let all = crate::thread::hold(&CHANNELS);
    let ch = all.iter().flatten().find(|c| c.owner == owner).ok_or(Refusal::NoChannel)?;
    Ok((ch.gr_class, ch.ce_class, ch.compute_class))
}

/// What `status` says about a channel.
pub struct Status {
    pub lost: Option<Lost>,
    /// The witness page: words in it that are not zero, and the first
    /// such word with its offset.
    pub witness_written: u32,
    pub witness_first: Option<(u32, u32)>,
}

/// Whether `owner`'s channel is lost, and why - listening to the
/// firmware for up to `listen_ms` for the news, which comes only as an
/// event and may come a little after the work that caused it. A
/// channel that is not lost after that long is answered as it is. And
/// whether the witness page is still all zeros.
pub fn status(owner: u64, listen_ms: u64) -> Result<Status, Refusal> {
    let began = crate::time::cycles();
    loop {
        crate::commands::listen();
        // A loss's fault record first, outside the lock.
        let newly_lost = {
            let mut all = crate::thread::hold(&CHANNELS);
            let ch = all.iter_mut().flatten().find(|c| c.owner == owner).ok_or(Refusal::NoChannel)?;
            notice_loss(ch).is_some_and(|l| !l.asked)
        };
        if newly_lost {
            fault_after(owner);
        }
        {
            let mut all = crate::thread::hold(&CHANNELS);
            let ch = all.iter_mut().flatten().find(|c| c.owner == owner).ok_or(Refusal::NoChannel)?;
            let lost = notice_loss(ch);
            if lost.is_some() || crate::time::us_since(began) >= listen_ms * 1000
                || crate::thread::leaving()
            {
                let words = ch.witness.at.as_ptr::<u32>();
                let mut written = 0;
                let mut first = None;
                for i in 0..1024 {
                    let w = unsafe { core::ptr::read_volatile(words.add(i)) };
                    if w != 0 {
                        written += 1;
                        first.get_or_insert((w, i as u32 * 4));
                    }
                }
                return Ok(Status { lost, witness_written: written, witness_first: first });
            }
        }
        crate::thread::yield_now();
    }
}

/// Take `owner`'s channel down: the card is given a moment to finish,
/// the firmware lets go, the TLBs forget, and every page comes back. When the firmware will not let go of
/// something, the memory is kept rather than freed under it.
pub fn close(owner: u64) -> Result<(), Refusal> {
    crate::commands::listen();
    let (seq, lost) = {
        let mut all = crate::thread::hold(&CHANNELS);
        let ch = all.iter_mut().flatten().find(|c| c.owner == owner).ok_or(Refusal::NoChannel)?;
        (ch.submitted, notice_loss(ch).is_some())
    };
    if lost {
        fault_after(owner);
    }
    // Waited for, but not required: a channel that faulted never
    // reaches its fence, the firmware takes the channel off the engine
    // as it frees it, and `retire` makes the card's TLBs forget the
    // space before a frame goes back. A channel known to be lost is not
    // waited for at all - and `wait` stops as soon as it hears of a loss.
    if !lost {
        let _ = wait(owner, seq, 2000);
    }
    // The last frame presented is shown before the channel goes - FIFO
    // may still be waiting for the frame before it to be copied - and
    // whatever is left pending is dropped: a fence on a channel that is
    // going means nothing to the next one.
    let windows: Vec<usize> = {
        let all = crate::thread::hold(&CHANNELS);
        all.iter().flatten().find(|c| c.owner == owner)
            .map(|c| c.windows.iter().map(|w| w.1).collect()).unwrap_or_default()
    };
    let began = crate::time::cycles();
    for &k in &windows {
        while settle(k) == Settled::NotYet && !lost && crate::time::us_since(began) < 100_000 {
            crate::thread::yield_now();
        }
    }
    for k in 0..crate::window::SURFACES {
        let _showing = hold_showing(k);
        let mut held = PENDING.lock();
        if held[k].is_some_and(|p| p.owner == owner) {
            held[k] = None;
        }
    }
    let ch = {
        let mut all = crate::thread::hold(&CHANNELS);
        let s = all.iter().position(|c| c.as_ref().is_some_and(|c| c.owner == owner))
            .ok_or(Refusal::NoChannel)?;
        let ch = all[s].take().ok_or(Refusal::NoChannel)?;
        SLOT_GEN[ch.slot].fetch_add(1, Ordering::AcqRel);
        ch
    };
    for (handle, _, _, _) in &ch.windows {
        crate::window::set_gpu_drawn(*handle, false);
    }
    let made = ch.compute_class != 0;
    let clean = crate::commands::with_firmware(|fw| firmware_down(fw, ch.slot, 7, made))
        .unwrap_or(false);
    // Anything the firmware said about this channel while it was being
    // freed was said about this channel, not the slot's next one.
    RC_HEARD[ch.slot].store(0, Ordering::Release);
    if clean {
        // The firmware has let go; the card's TLBs may still hold this
        // space's translations, so they are told before the frames go.
        if retire(ch) {
            Ok(())
        } else {
            Err(Refusal::Timeout)
        }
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
    if crate::thread::hold(&CHANNELS).iter().flatten().any(|c| c.owner == owner) {
        if let Err(why) = close(owner) {
            crate::log_println!("  gpu: process {}'s channel did not close cleanly: {}", owner, why);
        }
    }
}
