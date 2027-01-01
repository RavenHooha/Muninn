//! An NVMe driver.
//!
//! The controller is a bus master: it reads commands out of memory and
//! writes results back, by itself, using **physical** addresses. Nothing
//! here can hand it a pointer — every queue and every buffer has to be a
//! frame we know the physical address of, and the virtual mapping exists
//! only so that we can fill it in.
//!
//! Two queue pairs. The admin pair is how the controller is configured
//! and interrogated; the I/O pair is how data moves. Each pair is a
//! submission queue we write into and a completion queue the controller
//! writes into, with a doorbell register for each to say "there is
//! something new" or "I have consumed up to here".

use x86_64::structures::paging::{FrameAllocator, Mapper, Page, PageTableFlags, PhysFrame, Size4KiB};
use x86_64::{PhysAddr, VirtAddr};

// Controller registers, as offsets into BAR0.
const CAP: usize = 0x00;
const CC: usize = 0x14;
const CSTS: usize = 0x1C;
const AQA: usize = 0x24;
const ASQ: usize = 0x28;
const ACQ: usize = 0x30;

const QUEUE_SLOTS: usize = 64;
const SQE: usize = 64; // submission entry, bytes
const CQE: usize = 16; // completion entry, bytes

/// How many completions were waited for by giving up the core, and how
/// many by looking again. The only honest way to say whether the disk is
/// interrupt-driven: the claim is that a core is freed, and these are
/// the two things that can happen instead.
pub static SLEPT: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
pub static SPUN: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
/// So the complaint below is made once rather than every millisecond.
static SAID: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// What the disk's interrupt handler does.
///
/// Everything it is allowed to do: name the thing that happened and let
/// the scheduler sort out who cared. No lock, because this runs from an
/// interrupt on a core that may already hold any lock in the kernel, and
/// no work, because the thread that was waiting is the one with the
/// context to do it.
pub fn completion_arrived() {
    crate::thread::wake(crate::thread::Wait::Disk(1));
}

/// The admin queue pair. Used during bring-up only, by one thread, so it
/// is plain state behind `&mut`.
struct Queue {
    sq: VirtAddr,
    cq: VirtAddr,
    tail: usize,
    head: usize,
    /// Flips every time the completion queue wraps. The controller
    /// toggles a bit in each entry to match; without tracking it there
    /// is no way to tell a fresh completion from last lap's.
    phase: bool,
}

/// What one command slot of the I/O queue is doing.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Slot {
    Free,
    /// Handed to the controller, not yet answered.
    Busy,
    /// Answered with this status; waiting for the thread that issued it
    /// to collect it. The slot is not reused until then, because the
    /// command identifier is the slot number and a reused identifier is
    /// a completion delivered to the wrong waiter.
    Done(u16),
}

/// The I/O queue pair, shared by every thread that reads or writes.
///
/// Many commands in flight at once, each identified by its slot. The
/// queue holds 64 entries and at most 63 commands are ever outstanding,
/// which is what keeps both rings from overflowing without reading the
/// controller's head pointer: a submission entry is only ever occupied
/// by an outstanding command, and so is a completion entry.
struct IoQueue {
    sq: VirtAddr,
    cq: VirtAddr,
    tail: usize,
    head: usize,
    phase: bool,
    id: u16,
    /// Whether the controller raises an interrupt for this queue, which
    /// decides whether waiting means giving up the core or looking
    /// again. A queue is told at birth and cannot be told later.
    signals: bool,
    slots: [Slot; QUEUE_SLOTS],
    /// When each Busy slot was issued, in cycles. A command is judged
    /// stuck by its own age, not by how long somebody has waited.
    issued: [u64; QUEUE_SLOTS],
    /// One page per slot for the list of pages a large transfer covers.
    /// Owned by the slot, so building one needs no allocation and no
    /// lock beyond the queue's own.
    lists: [(VirtAddr, u64); QUEUE_SLOTS],
    outstanding: usize,
}

/// Most commands outstanding at once. One less than the ring, so a full
/// ring is never mistaken for an empty one.
const MOST: usize = QUEUE_SLOTS - 1;

/// Largest transfer one command carries, whatever the controller allows.
/// A list page holds 512 page addresses, and one list per command is
/// what is built; 2 MiB is also the readahead the VFS design asks for.
const LARGEST: u32 = 2 * 1024 * 1024;

const RUNNING: u8 = 0;
const STOPPING: u8 = 1;
const STOPPED: u8 = 2;

/// How old an unanswered command has to be before the controller is
/// judged stuck. Generous on purpose: a flush of a large cache, or a
/// drive waking from its deepest power state, can take seconds, and
/// stopping a healthy disk loses it until reboot.
const STUCK_MS: u64 = 30_000;

/// The deepest the I/O queue has been, for the checks and the `disk`
/// command. A number rather than a claim.
pub static PEAK: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);

pub struct Nvme {
    base: VirtAddr,
    doorbell_stride: u64,
    admin: Queue,
    io: crate::lock::Mutex<Option<IoQueue>>,
    /// RUNNING, then STOPPING while a stuck controller is being cut off
    /// the bus, then STOPPED once it provably cannot touch memory.
    /// Nothing is issued unless RUNNING; no waiter gives up its buffer
    /// before STOPPED.
    state: core::sync::atomic::AtomicU8,
    /// Where the controller sits on the bus, for cutting it off.
    at: crate::pci::Address,
    /// How long the controller may take to change state (CAP.TO), in
    /// milliseconds. Real drives say anything from half a second to tens
    /// of seconds, and a fixed guess is wrong for one or the other.
    ready_ms: u64,
    /// Blocks in the namespace. Valid addresses are below this.
    pub max_lba: u64,
    pub block_size: u32,
    pub model: [u8; 40],
    /// Bytes one command may move: the controller's limit, capped at
    /// `LARGEST`, a whole number of blocks.
    pub max_transfer: u32,
    /// Whether the drive keeps written data in a cache that a power cut
    /// loses. When it does, a write is durable only after a flush or
    /// when written with force-unit-access.
    pub volatile_cache: bool,
    /// Namespaces after the first, if the controller has any: 2 to 4.
    /// The laptop's drive has one; the emulator is given a second to
    /// carry a partitioned test disk without disturbing the first.
    pub extra: [Option<Namespace>; 3],
    /// Namespaces no write may reach, by namespace id (index 0 unused).
    /// Every one starts fenced. `decide_fences` lifts the fence from a
    /// namespace only when it proves the namespace is Muninn's own, and
    /// anything it cannot prove - a read that fails, a partition table, a
    /// volume it does not recognise - leaves the fence where it was.
    /// Checked in `start`, which every command on the I/O queue goes
    /// through, so no caller anywhere can get a write past it.
    fenced: [core::sync::atomic::AtomicBool; 5],
    /// Why each namespace is fenced or not, as decided at bring-up: a
    /// `Fence` as its number. Kept so a check, and the log, can say what
    /// the decision was rather than only what the flag is now.
    fence_reason: [core::sync::atomic::AtomicU8; 5],
    /// Writes `start` refused because of a fence. Zero on every healthy
    /// boot; the checks look at it.
    pub refused_writes: core::sync::atomic::AtomicU64,
    /// The one stretch of a fenced namespace that may be written all the
    /// same: the partition of Muninn's type on a disk that is otherwise
    /// somebody else's (`gpt::own`). The namespace (0 for none), the first
    /// block and the one after the last. Set once, by `decide_fences`,
    /// the blocks before the namespace so that a reader who sees the
    /// namespace sees its blocks; never changed after. The namespace's
    /// fence stays up: this is leave for those blocks and no others.
    own_ns: core::sync::atomic::AtomicU32,
    own_first: core::sync::atomic::AtomicU64,
    own_end: core::sync::atomic::AtomicU64,
}

/// Why a namespace is writable or not - the one decision both the write
/// fence and "is the internal disk ours" are read from.
#[derive(Clone, Copy, PartialEq, Debug)]
#[repr(u8)]
pub enum Fence {
    /// Not looked at yet. Fenced.
    Undecided = 0,
    /// Block 0 is a FAT32 volume labelled MUNINN filling the namespace
    /// from block 0, with no partition table anywhere. The only state
    /// that is writable.
    Muninn = 1,
    /// A block that had to be read to decide could not be. Fenced.
    ReadFailed = 2,
    /// Nothing recognisable as Muninn's. Fenced.
    NotMuninn = 3,
    /// Block 1 holds a GPT header. Fenced.
    PartitionTable = 4,
    /// The last block holds a GPT header (a backup table whose primary
    /// is damaged is still somebody's disk). Fenced.
    BackupTable = 5,
    /// Block 0 has MBR partition entries. Fenced.
    MbrPartitions = 6,
    /// Blocks are not 512 bytes, which the FAT code here is written for.
    /// Fenced, and not mounted.
    BlockSize = 7,
    /// A disk with a partition table, both copies of it whole and saying
    /// the same, and one partition on it of Muninn's type. Fenced, every
    /// block of it, but for the blocks of that partition.
    Partition = 8,
}

impl Fence {
    fn from_u8(v: u8) -> Fence {
        match v {
            1 => Fence::Muninn,
            2 => Fence::ReadFailed,
            3 => Fence::NotMuninn,
            4 => Fence::PartitionTable,
            5 => Fence::BackupTable,
            6 => Fence::MbrPartitions,
            7 => Fence::BlockSize,
            8 => Fence::Partition,
            _ => Fence::Undecided,
        }
    }

    pub fn why(self) -> &'static str {
        match self {
            Fence::Undecided => "not decided yet",
            Fence::Muninn => "a FAT32 volume labelled MUNINN from block 0, no partition table",
            Fence::ReadFailed => "a block needed to decide could not be read",
            Fence::NotMuninn => "not a volume of Muninn's",
            Fence::PartitionTable => "a GUID partition table (block 1)",
            Fence::BackupTable => "a backup GUID partition table (last block)",
            Fence::MbrPartitions => "MBR partition entries in block 0",
            Fence::BlockSize => "blocks other than 512 bytes",
            Fence::Partition => "a GUID partition table with one partition of Muninn's type, writable and nothing else is",
        }
    }
}

/// Muninn's partition on a namespace that is otherwise fenced: the blocks
/// `start` lets a write through to there.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Own {
    pub nsid: u32,
    /// The first block, and the one after the last.
    pub first: u64,
    pub end: u64,
}

/// One namespace's geometry.
#[derive(Clone, Copy, Debug)]
pub struct Namespace {
    pub nsid: u32,
    pub max_lba: u64,
    pub block_size: u32,
}

impl Nvme {
    #[inline]
    fn reg32(&self, off: usize) -> u32 {
        unsafe { core::ptr::read_volatile((self.base.as_u64() as usize + off) as *const u32) }
    }
    #[inline]
    fn set32(&self, off: usize, v: u32) {
        unsafe { core::ptr::write_volatile((self.base.as_u64() as usize + off) as *mut u32, v) }
    }
    #[inline]
    fn set64(&self, off: usize, v: u64) {
        unsafe { core::ptr::write_volatile((self.base.as_u64() as usize + off) as *mut u64, v) }
    }

    /// Doorbells live past the fixed registers, spaced by a stride the
    /// controller reports. Assuming the common stride works until it
    /// does not, on a controller that is then silently never rung.
    fn doorbell(&self, queue: u16, completion: bool) -> *mut u32 {
        let i = (queue as u64) * 2 + completion as u64;
        (self.base.as_u64() + 0x1000 + i * self.doorbell_stride) as *mut u32
    }
}

/// One 4KiB frame, mapped, with its physical address kept.
fn frame(
    mapper: &mut impl Mapper<Size4KiB>,
    frames: &mut (impl FrameAllocator<Size4KiB> + ?Sized),
    virt: u64,
) -> Option<(VirtAddr, u64)> {
    let f: PhysFrame<Size4KiB> = frames.allocate_frame()?;
    let page: Page<Size4KiB> = Page::containing_address(VirtAddr::new(virt));
    // Uncached: the controller writes completions by DMA, and a cached
    // read would happily return a stale line forever.
    let flags = PageTableFlags::PRESENT
        | PageTableFlags::WRITABLE
        | PageTableFlags::NO_CACHE
        | PageTableFlags::WRITE_THROUGH;
    unsafe { mapper.map_to(page, f, flags, frames).ok()?.flush() };
    let v = VirtAddr::new(virt);
    unsafe { core::ptr::write_bytes(v.as_mut_ptr::<u8>(), 0, 4096) };
    Some((v, f.start_address().as_u64()))
}

/// Where driver scratch is mapped. Far from anything else.
const SCRATCH: u64 = 0x_7777_0000_0000;

impl Nvme {
    /// # Safety
    /// `bar0` must be the controller's register window.
    pub unsafe fn new(
        bar0: u64,
        at: crate::pci::Address,
        mapper: &mut impl Mapper<Size4KiB>,
        frames: &mut (impl FrameAllocator<Size4KiB> + ?Sized),
    ) -> Option<Self> {
        // The register window, uncached — these are device registers and
        // a cached read of a status bit never changes.
        let regs = VirtAddr::new(SCRATCH);
        for i in 0..2u64 {
            let page: Page<Size4KiB> =
                Page::containing_address(VirtAddr::new(SCRATCH + i * 4096));
            let f: PhysFrame<Size4KiB> =
                PhysFrame::containing_address(PhysAddr::new(bar0 + i * 4096));
            let flags = PageTableFlags::PRESENT
                | PageTableFlags::WRITABLE
                | PageTableFlags::NO_CACHE
                | PageTableFlags::WRITE_THROUGH;
            unsafe { mapper.map_to(page, f, flags, frames).ok()?.flush() };
        }

        let (sq, sq_phys) = frame(mapper, frames, SCRATCH + 0x10000)?;
        let (cq, cq_phys) = frame(mapper, frames, SCRATCH + 0x11000)?;

        let mut d = Nvme {
            base: regs,
            doorbell_stride: 4,
            // The admin queue polls. Its vector is fixed at zero by the
            // standard and the emulator does not raise it, so a driver
            // that slept on it would wait for a backstop every time.
            admin: Queue { sq, cq, tail: 0, head: 0, phase: true },
            io: crate::lock::Mutex::new(None),
            state: core::sync::atomic::AtomicU8::new(RUNNING),
            at,
            ready_ms: 2000,
            max_lba: 0,
            block_size: 0,
            model: [0; 40],
            max_transfer: 4096,
            volatile_cache: false,
            extra: [None; 3],
            fenced: [const { core::sync::atomic::AtomicBool::new(true) }; 5],
            fence_reason: [const { core::sync::atomic::AtomicU8::new(Fence::Undecided as u8) }; 5],
            refused_writes: core::sync::atomic::AtomicU64::new(0),
            own_ns: core::sync::atomic::AtomicU32::new(0),
            own_first: core::sync::atomic::AtomicU64::new(0),
            own_end: core::sync::atomic::AtomicU64::new(0),
        };

        let cap = unsafe {
            core::ptr::read_volatile((regs.as_u64() as usize + CAP) as *const u64)
        };
        let vs = d.reg32(0x08);
        crate::diag!("nvme bar {:#x} cap {:#x} vs {:#x} csts {:#x}",
                     bar0, cap, vs, d.reg32(CSTS));
        // All ones is what an unmapped read returns, and a controller
        // that answers that way has not been reached at all - which is a
        // different problem from one that will not start.
        if cap == u64::MAX || cap == 0 {
            crate::diag!("nvme registers do not answer - the window is wrong");
            return None;
        }
        // Doorbell stride is 4 << CAP[35:32].
        d.doorbell_stride = 4u64 << ((cap >> 32) & 0xF);
        // CAP.TO, bits 31:24, in units of 500 ms: the longest the
        // controller may take to become ready or stop being ready.
        d.ready_ms = (((cap >> 24) & 0xFF) * 500).max(2000);
        // Every address handed to the controller here is a 4 KiB page,
        // and the page size it is told is 4 KiB. A controller whose
        // smallest page is larger (CAP.MPSMIN, bits 51:48) would read
        // each of those as a bigger page than the one we own.
        if (cap >> 48) & 0xF != 0 {
            crate::diag!("nvme wants pages larger than 4 KiB (mpsmin {}) - not driven",
                         (cap >> 48) & 0xF);
            return None;
        }

        // Stop it before reconfiguring. A controller mid-flight does not
        // take a new queue address.
        d.set32(CC, d.reg32(CC) & !1);
        if !d.wait_ready(false) {
            // A controller left enabled by a previous boot can sit with
            // ready still asserted. Clearing the whole register rather
            // than just the enable bit is the bigger hammer, and it is
            // the only one there is short of a function level reset.
            crate::diag!("nvme would not go idle: cc {:#x} csts {:#x} - clearing it whole",
                         d.reg32(CC), d.reg32(CSTS));
            d.set32(CC, 0);
            if !d.wait_ready(false) {
                // The controller will not go idle on its own. Reset the
                // function from the bus side - the one lever that does
                // not go through the part that is stuck - and start
                // again from the top.
                crate::diag!("nvme still busy: cc {:#x} csts {:#x} - function reset",
                             d.reg32(CC), d.reg32(CSTS));
                let device = crate::pci::Device {
                    at, vendor: 0, id: 0, class: 0x01, subclass: 0x08,
                    prog_if: 0x02, header: 0,
                };
                let mut how = "function reset";
                if !device.flr() {
                    crate::diag!("nvme has no function level reset - power cycling");
                    if !device.power_cycle() {
                        crate::diag!("nvme has no power management either");
                        return None;
                    }
                    how = "a trip through D3";
                }
                if !d.wait_ready(false) {
                    crate::diag!("nvme still busy after {}: csts {:#x}",
                                 how, d.reg32(CSTS));
                    return None;
                }
                crate::diag!("nvme recovered by {}", how);
            }
        }

        // Queue sizes are zero-based, so a 64-entry queue is written 63.
        d.set32(AQA, (((QUEUE_SLOTS - 1) as u32) << 16) | (QUEUE_SLOTS - 1) as u32);
        d.set64(ASQ, sq_phys);
        d.set64(ACQ, cq_phys);

        // Entry sizes are powers of two in the high nibbles: 6 is 64
        // bytes for submissions, 4 is 16 for completions.
        let cc = (6 << 16) | (4 << 20) | 1;
        d.set32(CC, cc);
        if !d.wait_ready(true) {
            crate::diag!("nvme would not go ready: cc {:#x} csts {:#x} aqa {:#x}",
                         d.reg32(CC), d.reg32(CSTS), d.reg32(AQA));
            return None;
        }
        Some(d)
    }

    fn wait_ready(&self, want: bool) -> bool {
        let deadline = crate::time::cycles() + crate::time::ms(self.ready_ms);
        loop {
            if (self.reg32(CSTS) & 1 != 0) == want {
                return true;
            }
            if crate::time::cycles() > deadline {
                return false;
            }
            core::hint::spin_loop();
        }
    }
}

/// A submission entry. Sixty-four bytes, mostly empty for what we do.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Command {
    opcode: u8,
    flags: u8,
    cid: u16,
    nsid: u32,
    _rsvd: [u32; 2],
    metadata: u64,
    /// Where the data goes. Up to one page, prp1 alone; up to two, prp1
    /// and prp2; beyond that prp2 is the physical address of a list of
    /// the remaining pages.
    prp1: u64,
    prp2: u64,
    cdw10: u32,
    cdw11: u32,
    cdw12: u32,
    cdw13: u32,
    cdw14: u32,
    cdw15: u32,
}

const READ: u8 = 0x02;
const WRITE: u8 = 0x01;
const FLUSH: u8 = 0x00;
/// Command dword 12, bit 30: force unit access. The write completes only
/// once the data is on media, not merely in the drive's cache.
const FUA: u32 = 1 << 30;

/// Where a command's data is.
#[derive(Clone, Copy)]
enum Data {
    None,
    /// A kernel virtual range, translated page by page.
    Virt(u64, usize),
    /// One page whose physical address is already known.
    Page(u64),
}

enum Start {
    Began(u16),
    /// Every slot is outstanding. Waiting for one frees it.
    Full,
    /// Cannot be issued at all: the controller is stopped, or the
    /// buffer has a page that is not mapped.
    Failed,
}

impl Nvme {
    /// Puts a command on the admin queue, rings the bell, waits.
    ///
    /// Bring-up only, so it spins: there is no scheduler yet to give the
    /// core to, and the admin queue has no interrupt (its vector is fixed
    /// at zero by the standard and the emulator does not raise it).
    fn admin(&mut self, mut cmd: Command) -> Option<()> {
        // Only what this driver sends: identify, create a completion
        // queue, create a submission queue, and deleting either. Anything
        // else - format, sanitize, security send (which can revert a
        // self-encrypting drive), firmware download and commit, set
        // features, namespace management - is refused here, so that not
        // sending them is a property of the driver and not of its callers.
        if !matches!(cmd.opcode, 0x06 | 0x05 | 0x01 | 0x04 | 0x00) {
            return None;
        }
        let q = &self.admin;
        let (sq, cq, mut tail, mut head, mut phase) = (q.sq, q.cq, q.tail, q.head, q.phase);
        cmd.cid = tail as u16;
        unsafe {
            core::ptr::write_volatile((sq.as_u64() as usize + tail * SQE) as *mut Command, cmd);
        }
        tail = (tail + 1) % QUEUE_SLOTS;
        unsafe { core::ptr::write_volatile(self.doorbell(0, false), tail as u32) };

        let entry = (cq.as_u64() as usize + head * CQE) as *const u32;
        let deadline = crate::time::cycles() + crate::time::ms(5000);
        let status = loop {
            let dw3 = unsafe { core::ptr::read_volatile(entry.add(3)) };
            if ((dw3 >> 16) & 1 != 0) == phase {
                break (dw3 >> 17) & 0x7FF;
            }
            if crate::time::cycles() > deadline {
                return None;
            }
            core::hint::spin_loop();
        };
        head = (head + 1) % QUEUE_SLOTS;
        if head == 0 {
            phase = !phase;
        }
        unsafe { core::ptr::write_volatile(self.doorbell(0, true), head as u32) };
        self.admin.tail = tail;
        self.admin.head = head;
        self.admin.phase = phase;
        (status == 0).then_some(())
    }

    /// Asks the controller about itself and its first namespace, which
    /// is where the capacity and the block size come from. A driver that
    /// assumes 512-byte blocks is wrong on most disks made this decade.
    pub fn identify(
        &mut self,
        mapper: &mut impl Mapper<Size4KiB>,
        frames: &mut (impl FrameAllocator<Size4KiB> + ?Sized),
    ) -> Option<()> {
        let (buf, phys) = frame(mapper, frames, SCRATCH + 0x12000)?;
        let p = buf.as_mut_ptr::<u8>();

        // CNS 1: the controller.
        self.admin(Command { opcode: 0x06, prp1: phys, cdw10: 1, ..Default::default() })?;
        unsafe {
            core::ptr::copy_nonoverlapping(p.add(24), self.model.as_mut_ptr(), 40);
            // MDTS, byte 77: the largest transfer as a power of two of the
            // smallest page, zero for no limit. The smallest page is 4 KiB
            // here - `new` refuses a controller where it is not.
            let mdts = core::ptr::read_volatile(p.add(77)) as u32;
            let limit = if mdts == 0 || mdts >= 20 { LARGEST } else { (4096u32 << mdts).min(LARGEST) };
            self.max_transfer = limit;
            // VWC, byte 525 bit 0: a volatile write cache is present.
            self.volatile_cache = core::ptr::read_volatile(p.add(525)) & 1 != 0;
        }
        // NN, bytes 516-519: how many namespaces there can be.
        let namespaces = unsafe { core::ptr::read_volatile(p.add(516) as *const u32) };

        // CNS 0: namespace 1.
        self.admin(Command { opcode: 0x06, nsid: 1, prp1: phys, cdw10: 0, ..Default::default() })?;
        unsafe {
            self.max_lba = core::ptr::read_volatile(p as *const u64);
            // Which of the sixteen LBA formats is in use, and the size
            // it describes as a power of two.
            let flbas = core::ptr::read_volatile(p.add(26));
            // The format index is bits 3:0, and from NVMe 2.0, when there
            // are more than sixteen formats, bits 6:5 above them.
            let formats = core::ptr::read_volatile(p.add(25)) as usize + 1;
            let mut index = (flbas & 0xF) as usize;
            if formats > 16 {
                index |= (((flbas >> 5) & 3) as usize) << 4;
            }
            let lbaf = core::ptr::read_volatile(p.add(128 + index * 4) as *const u32);
            let lbads = (lbaf >> 16) & 0xFF;
            // 512 bytes to 4 KiB. Anything else is a namespace that is not
            // active (it reports zero) or one this driver cannot lay out.
            if !(9..=12).contains(&lbads) {
                crate::diag!("nvme namespace block size 2^{} - not driven", lbads);
                return None;
            }
            self.block_size = 1u32 << lbads;
            // Any metadata at all is refused. Inline (FLBAS bit 4) puts
            // extra bytes between the blocks of every transfer; separate
            // metadata is moved to and from the address in the command's
            // metadata pointer, which is zero here - so every read would
            // write physical address zero and every write would read it.
            let metadata = lbaf & 0xFFFF;
            if metadata != 0 {
                crate::diag!("nvme namespace carries {} bytes of metadata per block - not driven",
                             metadata);
                return None;
            }
        }
        // Whole blocks per command, and never less than one.
        let bs = self.block_size;
        self.max_transfer = (self.max_transfer / bs).max(1) * bs;

        // The others, each only if it is active, has a block size this
        // driver lays out, and carries no metadata - the same rules as
        // the first. A namespace that fails any of them is left out, not
        // guessed at. The transfer limit stays the first namespace's,
        // rounded to whole blocks of the largest block size there is.
        for nsid in 2..=namespaces.min(4) {
            unsafe { core::ptr::write_bytes(p, 0, 4096) };
            if self.admin(Command { opcode: 0x06, nsid, prp1: phys, cdw10: 0, ..Default::default() }).is_none() {
                continue;
            }
            let (size, flbas, formats) = unsafe {
                (core::ptr::read_volatile(p as *const u64),
                 core::ptr::read_volatile(p.add(26)),
                 core::ptr::read_volatile(p.add(25)) as usize + 1)
            };
            let mut index = (flbas & 0xF) as usize;
            if formats > 16 {
                index |= (((flbas >> 5) & 3) as usize) << 4;
            }
            let lbaf = unsafe { core::ptr::read_volatile(p.add(128 + index * 4) as *const u32) };
            let lbads = (lbaf >> 16) & 0xFF;
            if size == 0 || !(9..=12).contains(&lbads) || lbaf & 0xFFFF != 0 {
                continue;
            }
            let ns = Namespace { nsid, max_lba: size, block_size: 1 << lbads };
            self.max_transfer = (self.max_transfer / ns.block_size).max(1) * ns.block_size;
            self.extra[(nsid - 2) as usize] = Some(ns);
        }
        Some(())
    }

    /// Builds the I/O queue pair.
    ///
    /// `interrupt` is which entry of the controller's message table a
    /// completion should be signalled through, or None to be told
    /// nothing and poll. The vector is part of the create command rather
    /// than something set afterwards: a completion queue is told at birth
    /// whether it interrupts and on which vector, and there is no way to
    /// change it later short of deleting the queue.
    pub fn create_io_queue(
        &mut self,
        mapper: &mut impl Mapper<Size4KiB>,
        frames: &mut (impl FrameAllocator<Size4KiB> + ?Sized),
        interrupt: Option<u16>,
    ) -> Option<()> {
        let (sq, sq_phys) = frame(mapper, frames, SCRATCH + 0x13000)?;
        let (cq, cq_phys) = frame(mapper, frames, SCRATCH + 0x14000)?;
        // A list page for every slot, well clear of the numbered scratch
        // frames other drivers take from `scratch_frame`.
        let mut lists = [(VirtAddr::zero(), 0u64); QUEUE_SLOTS];
        for (i, l) in lists.iter_mut().enumerate() {
            *l = frame(mapper, frames, SCRATCH + 0x10_0000 + i as u64 * 4096)?;
        }
        let slots = (QUEUE_SLOTS - 1) as u32;

        // 0x05 create completion queue. Bit 0 of cdw11 says the queue
        // is physically contiguous, which ours is because it is one
        // frame; bit 1 says it raises an interrupt; the top half is
        // which entry of the message table to raise it through.
        let cdw11 = match interrupt {
            Some(entry) => ((entry as u32) << 16) | 0b11,
            None => 1,
        };
        self.admin(Command {
            opcode: 0x05, prp1: cq_phys,
            cdw10: (slots << 16) | 1, cdw11, ..Default::default()
        })?;

        // 0x01 create submission queue, pointed at completion queue 1.
        self.admin(Command {
            opcode: 0x01, prp1: sq_phys,
            cdw10: (slots << 16) | 1, cdw11: (1 << 16) | 1, ..Default::default()
        })?;

        let queue = IoQueue {
            sq, cq, tail: 0, head: 0, phase: true, id: 1,
            signals: interrupt.is_some(),
            slots: [Slot::Free; QUEUE_SLOTS],
            issued: [0; QUEUE_SLOTS],
            lists,
            outstanding: 0,
        };
        self.locked(|held| *held = Some(queue));
        Some(())
    }

    /// Takes every completion the controller has posted and files each
    /// under its slot. Whoever is waiting on that slot finds it there.
    fn reap(&self, q: &mut IoQueue) {
        let mut took = false;
        loop {
            let entry = (q.cq.as_u64() as usize + q.head * CQE) as *const u32;
            let dw3 = unsafe { core::ptr::read_volatile(entry.add(3)) };
            if ((dw3 >> 16) & 1 != 0) != q.phase {
                break;
            }
            let cid = (dw3 & 0xFFFF) as usize;
            let status = ((dw3 >> 17) & 0x7FF) as u16;
            if cid < QUEUE_SLOTS && q.slots[cid] == Slot::Busy {
                q.slots[cid] = Slot::Done(status);
            } else {
                // A completion for a command nobody issued. The controller
                // and this driver disagree about something, and saying so
                // is worth more than any guess about what.
                crate::serial_println!("  nvme: completion for slot {} that was not outstanding", cid);
            }
            q.head = (q.head + 1) % QUEUE_SLOTS;
            if q.head == 0 {
                q.phase = !q.phase;
            }
            took = true;
        }
        if took {
            unsafe { core::ptr::write_volatile(self.doorbell(q.id, true), q.head as u32) };
        }
    }

    /// Runs `f` with the queue locked and this core's interrupts off.
    ///
    /// Off, because the lock is a spin lock: a holder preempted inside
    /// it leaves every other thread on that core spinning for a lock
    /// whose owner cannot run, and a thread that came in through a
    /// system call (interrupts off) would spin there for good. The
    /// sections are a few dozen instructions; nothing waits inside one.
    fn locked<T>(&self, f: impl FnOnce(&mut Option<IoQueue>) -> T) -> T {
        x86_64::instructions::interrupts::without_interrupts(|| f(&mut self.io.lock()))
    }

    /// Issues one command without waiting for it.
    fn start(&self, mut cmd: Command, data: Data) -> Start {
        use core::sync::atomic::{fence, Ordering};
        // What this driver sends and nothing else: read and flush
        // anywhere, write only to a namespace the boot decided is
        // Muninn's or to the blocks of Muninn's partition on one that is
        // not. Write zeroes, deallocate, compare-and-write, write
        // uncorrectable and every opcode not yet invented are refused
        // everywhere - adding one is a deliberate change here.
        //
        // The blocks are read out of the command itself, as the drive
        // will read them, and not taken from whoever built it.
        let lba = cmd.cdw10 as u64 | (cmd.cdw11 as u64) << 32;
        let allowed = match cmd.opcode {
            READ | FLUSH => true,
            WRITE => self.may_write(cmd.nsid, lba, (cmd.cdw12 & 0xFFFF) as u64 + 1),
            _ => false,
        };
        if !allowed {
            self.refused_writes.fetch_add(1, Ordering::Relaxed);
            crate::serial_println!("  nvme: refused command {:#04x} to namespace {} at block {}, {} blocks - not Muninn's to write",
                                   cmd.opcode, cmd.nsid, lba, (cmd.cdw12 & 0xFFFF) as u64 + 1);
            return Start::Failed;
        }
        self.locked(|held| {
            if self.state.load(Ordering::Acquire) != RUNNING {
                return Start::Failed;
            }
            let Some(q) = held.as_mut() else { return Start::Failed };
            self.reap(q);
            if q.outstanding >= MOST {
                return Start::Full;
            }
            let Some(slot) = q.slots.iter().position(|s| *s == Slot::Free) else {
                return Start::Full;
            };
            match data {
                Data::None => {}
                Data::Page(phys) => cmd.prp1 = phys,
                Data::Virt(virt, len) => match prps(q.lists[slot], virt, len) {
                    Some((one, two)) => {
                        cmd.prp1 = one;
                        cmd.prp2 = two;
                    }
                    None => return Start::Failed,
                },
            }
            cmd.cid = slot as u16;
            unsafe {
                core::ptr::write_volatile((q.sq.as_u64() as usize + q.tail * SQE) as *mut Command, cmd);
            }
            q.tail = (q.tail + 1) % QUEUE_SLOTS;
            q.slots[slot] = Slot::Busy;
            q.issued[slot] = crate::time::cycles();
            q.outstanding += 1;
            PEAK.fetch_max(q.outstanding, Ordering::Relaxed);
            // Everything the command names - the caller's data for a
            // write, the entry, the list page - has to be in memory
            // before the controller is told to look. x86 keeps stores in
            // order and the queue pages are uncached, so the hardware
            // needs nothing; the fence is for the compiler, which may
            // otherwise sink the caller's ordinary stores below this
            // volatile one.
            fence(Ordering::Release);
            unsafe { core::ptr::write_volatile(self.doorbell(q.id, false), q.tail as u32) };
            Start::Began(slot as u16)
        })
    }

    /// Waits until `ready` says yes about the queue, giving up the core
    /// while it waits if the queue interrupts and there is a scheduler.
    ///
    /// The order is arm, check, sleep, and it is not interchangeable:
    /// checking first and arming after loses a completion that lands in
    /// between, and the thread then sleeps on a condition that is
    /// already true. `thread::sleep` has a backstop for that anyway, so
    /// a lost wake costs a millisecond rather than the machine - but the
    /// ordering is what makes the backstop never needed.
    ///
    /// Several threads can wait at once, each for its own slot. Every
    /// completion interrupts, and the interrupt wakes them all, so a
    /// thread whose completion another thread reaped still wakes and
    /// finds it filed under its slot.
    ///
    /// There is no deadline on the wait itself. What is judged is each
    /// command's own age: one unanswered for `STUCK_MS` stops the
    /// controller, whoever happens to notice. A wait for room in a full
    /// queue is not a stuck command and never stops anything.
    fn wait_until<T>(&self, mut ready: impl FnMut(&mut IoQueue) -> Option<T>) -> Option<T> {
        use core::sync::atomic::{fence, Ordering};
        let started = crate::time::cycles();
        loop {
            match self.state.load(Ordering::Acquire) {
                // Only once the controller provably cannot touch memory
                // does a waiter give up - its buffer is freed the moment
                // it returns.
                STOPPED => return None,
                _ => {}
            }
            let (signals, qid) = self.locked(|held| {
                held.as_ref().map_or((false, 1), |q| (q.signals, q.id))
            });
            let waiting = signals && crate::thread::can_wait();
            if waiting {
                crate::thread::arm(crate::thread::Wait::Disk(qid));
            }
            let (got, stuck) = self.locked(|held| {
                let Some(q) = held.as_mut() else { return (None, false) };
                self.reap(q);
                let now = crate::time::cycles();
                let limit = crate::time::ms(STUCK_MS);
                let stuck = q.slots.iter().zip(q.issued.iter())
                    .any(|(s, t)| *s == Slot::Busy && now.saturating_sub(*t) > limit);
                (ready(q), stuck)
            });
            if let Some(v) = got {
                if waiting {
                    crate::thread::disarm();
                }
                // The data the controller wrote is read after this; the
                // compiler must not hoist those reads above the
                // completion that says it is there.
                fence(Ordering::Acquire);
                return Some(v);
            }
            if stuck {
                if waiting {
                    crate::thread::disarm();
                }
                self.stop("a command went unanswered for thirty seconds");
                continue;
            }
            // A wait that goes on far longer than any disk takes is the
            // shape a deadlock has here, and one that prints nothing
            // costs a boot to find. Said once, with what is needed to
            // tell the two failure modes apart: a completion that never
            // arrives, or a thread never scheduled back to see one that
            // did.
            if crate::time::cycles() > started + crate::time::ms(500)
                && !SAID.swap(true, Ordering::Relaxed)
            {
                crate::serial_println!(
                    "  a disk wait has passed half a second on queue {} - slept {}, \
spun {}, interrupts seen {}, preemptible {}",
                    qid,
                    SLEPT.load(Ordering::Relaxed),
                    SPUN.load(Ordering::Relaxed),
                    crate::interrupts::firings(crate::interrupts::DEVICE_FIRST),
                    crate::thread::preemption_allowed()
                );
            }
            if waiting {
                SLEPT.fetch_add(1, Ordering::Relaxed);
                crate::thread::sleep();
            } else {
                SPUN.fetch_add(1, Ordering::Relaxed);
                crate::lock::wait_a_little();
            }
        }
    }

    /// Waits for one command and frees its slot. The status, zero for
    /// success; None if the controller had to be stopped.
    fn finish(&self, slot: u16) -> Option<u16> {
        self.wait_until(|q| match q.slots[slot as usize] {
            Slot::Done(status) => {
                q.slots[slot as usize] = Slot::Free;
                q.outstanding -= 1;
                Some(status)
            }
            _ => None,
        })
    }

    /// Waits until a slot is free, for a thread that found the queue full
    /// of other threads' commands.
    fn room(&self) -> bool {
        self.wait_until(|q| (q.outstanding < MOST).then_some(())).is_some()
    }

    /// Cuts a stuck controller off for good.
    ///
    /// A command that never completes still belongs to the controller,
    /// and the buffer it names is handed back to the heap the moment its
    /// caller gives up - after which a late transfer writes into
    /// somebody else's memory. So the order is: take away the
    /// controller's right to touch memory at all (bus master enable, in
    /// its PCI command register - with that clear it cannot issue a
    /// single write, interrupt messages included), then disable it and
    /// wait out the time it says it may take, and only then let waiters
    /// go. Until STOPPED is published every waiter keeps waiting.
    fn stop(&self, why: &str) {
        use core::sync::atomic::Ordering;
        if self.state.compare_exchange(RUNNING, STOPPING, Ordering::AcqRel, Ordering::Acquire).is_err() {
            return;
        }
        let command = self.at.read(0x04) & 0xFFFF;
        self.at.write(0x04, command & !(1 << 2));
        self.set32(CC, 0);
        let idle = self.wait_ready(false);
        self.state.store(STOPPED, Ordering::Release);
        crate::serial_println!("  nvme: {} - cut off the bus and stopped ({}); the disk is gone until reboot",
                               why, if idle { "it went idle" } else { "it never reported idle" });
        crate::thread::wake(crate::thread::Wait::Disk(1));
    }

    /// One command, issued and waited for.
    fn one(&self, cmd: Command, data: Data) -> bool {
        loop {
            match self.start(cmd, data) {
                Start::Began(slot) => return self.finish(slot) == Some(0),
                Start::Full => {
                    if !self.room() {
                        return false;
                    }
                }
                Start::Failed => return false,
            }
        }
    }

    /// Moves `len` bytes between `virt` and the disk at `lba`, split into
    /// commands no larger than the controller takes, with as many of them
    /// outstanding at once as the queue holds.
    ///
    /// Every command issued is waited for before this returns, success or
    /// not: the caller's buffer is only theirs again once the controller
    /// has finished with all of it.
    fn transfer(&self, op: u8, lba: u64, virt: u64, len: usize, fua: bool) -> bool {
        self.transfer_ns(op, 1, lba, virt, len, fua)
    }

    /// The geometry of a namespace this driver drives, by id.
    pub fn namespace(&self, nsid: u32) -> Option<Namespace> {
        if nsid == 1 {
            return Some(Namespace { nsid: 1, max_lba: self.max_lba, block_size: self.block_size });
        }
        self.extra.get(nsid.checked_sub(2)? as usize).copied().flatten()
    }

    /// Every namespace this driver drives, the first first.
    pub fn namespaces(&self) -> alloc::vec::Vec<Namespace> {
        (1..=4).filter_map(|n| self.namespace(n)).collect()
    }

    /// `transfer`, on any namespace.
    fn transfer_ns(&self, op: u8, nsid: u32, lba: u64, virt: u64, len: usize, fua: bool) -> bool {
        let Some(ns) = self.namespace(nsid) else { return false };
        let bs = ns.block_size as usize;
        if bs == 0 || len == 0 || len % bs != 0 || virt & 3 != 0 {
            return false;
        }
        // Bounds first. A read past the end is an error from the drive; a
        // write past the end of a partition is a bug the drive cannot see.
        let blocks = (len / bs) as u64;
        if lba.checked_add(blocks).is_none_or(|end| end > ns.max_lba) {
            return false;
        }
        let chunk = self.max_transfer as usize;
        let mut pending = [0u16; QUEUE_SLOTS];
        let (mut first, mut count) = (0usize, 0usize);
        let mut at = 0usize;
        let mut ok = true;
        loop {
            while ok && at < len && count < MOST {
                let n = chunk.min(len - at);
                let here = lba + (at / bs) as u64;
                let cmd = Command {
                    opcode: op,
                    nsid,
                    cdw10: here as u32,
                    cdw11: (here >> 32) as u32,
                    cdw12: (n / bs - 1) as u32 | if fua { FUA } else { 0 },
                    ..Default::default()
                };
                match self.start(cmd, Data::Virt(virt + at as u64, n)) {
                    Start::Began(slot) => {
                        pending[(first + count) % QUEUE_SLOTS] = slot;
                        count += 1;
                        at += n;
                    }
                    Start::Full => break,
                    Start::Failed => ok = false,
                }
            }
            if count == 0 {
                if !ok || at >= len {
                    return ok;
                }
                // The queue is full of other threads' commands.
                if !self.room() {
                    return false;
                }
                continue;
            }
            let slot = pending[first];
            first = (first + 1) % QUEUE_SLOTS;
            count -= 1;
            if self.finish(slot) != Some(0) {
                ok = false;
            }
        }
    }

    /// Reads whole blocks of any namespace into a kernel buffer.
    pub fn read_ns(&self, nsid: u32, lba: u64, into: &mut [u8]) -> bool {
        self.transfer_ns(READ, nsid, lba, into.as_mut_ptr() as u64, into.len(), false)
    }

    /// Writes whole blocks of any namespace. Not public: the two things
    /// that write are in this file, the first namespace when it is
    /// Muninn's whole (`write_from`) and Muninn's partition (`Shim`), and
    /// `start` refuses anything else whoever sends it.
    fn write_ns(&self, nsid: u32, lba: u64, from: &[u8]) -> bool {
        self.transfer_ns(WRITE, nsid, lba, from.as_ptr() as u64, from.len(), false)
    }

    /// `flush`, for the namespace that was written.
    fn flush_ns(&self, nsid: u32) -> bool {
        self.one(Command { opcode: FLUSH, nsid, ..Default::default() }, Data::None)
    }

    /// Whether a write of `blocks` blocks at `lba` on namespace `nsid`
    /// would be let through: the range inside the namespace, and either
    /// the namespace unfenced or every block of the range inside Muninn's
    /// partition. Asks what `start` asks, by the same function, without
    /// sending anything - which is how a check can prove the fence covers
    /// a disk without trying to write to it.
    pub fn write_allowed(&self, nsid: u32, lba: u64, blocks: u64) -> bool {
        let Some(ns) = self.namespace(nsid) else { return false };
        blocks > 0 && lba.checked_add(blocks).is_some_and(|end| end <= ns.max_lba)
            && self.may_write(nsid, lba, blocks)
    }

    /// The one answer to "may these blocks be written", for `start` and
    /// for everything that asks ahead of it. A namespace that is Muninn's
    /// whole; or, on one that is not, a write that lies entirely inside
    /// Muninn's partition - one block of it outside and the whole write is
    /// refused, not trimmed.
    fn may_write(&self, nsid: u32, lba: u64, blocks: u64) -> bool {
        if !self.is_fenced(nsid) {
            return true;
        }
        match self.own() {
            Some(own) => own.nsid == nsid && blocks > 0 && lba >= own.first
                && lba.checked_add(blocks).is_some_and(|end| end <= own.end),
            None => false,
        }
    }

    /// Muninn's partition on a disk that is otherwise somebody else's, if
    /// the boot proved there is one.
    pub fn own(&self) -> Option<Own> {
        use core::sync::atomic::Ordering;
        let nsid = self.own_ns.load(Ordering::Acquire);
        if nsid == 0 {
            return None;
        }
        let (first, end) = (self.own_first.load(Ordering::Acquire), self.own_end.load(Ordering::Acquire));
        (first < end).then_some(Own { nsid, first, end })
    }

    fn is_fenced(&self, nsid: u32) -> bool {
        use core::sync::atomic::Ordering;
        // An id outside the table is fenced: nothing this driver knows
        // about is there, so nothing it sends should be either.
        self.fenced.get(nsid as usize).is_none_or(|f| f.load(Ordering::Acquire))
    }

    /// What the boot decided about a namespace, and so why it is or is not
    /// fenced.
    pub fn fence_reason(&self, nsid: u32) -> Fence {
        self.fence_reason
            .get(nsid as usize)
            .map_or(Fence::Undecided, |r| Fence::from_u8(r.load(core::sync::atomic::Ordering::Acquire)))
    }

    /// Whether a namespace is Muninn's own - the only kind anything may
    /// write, and the only kind the internal FAT volume is mounted from.
    pub fn is_ours(&self, nsid: u32) -> bool {
        self.fence_reason(nsid) == Fence::Muninn && !self.is_fenced(nsid)
    }

    /// Decides, once, which namespaces may be written - and says so, a
    /// line each, on every boot. Run as soon as the I/O queue exists and
    /// before anything else can write; until it has run every namespace
    /// is fenced.
    ///
    /// It fails closed. A namespace is unfenced only when all of this is
    /// read and true: 512-byte blocks; no GPT header in block 1 or in the
    /// last block; no MBR partition entries in block 0; and block 0 a
    /// FAT32 volume labelled MUNINN that fits the namespace. In the
    /// emulator that is the scratch image `tools/mkfat32.py` makes.
    ///
    /// A namespace with a partition table is never unfenced. What it can
    /// have is one stretch that is let through the fence: the partition of
    /// Muninn's type, when `gpt::own` can hold the table to everything it
    /// asks - both copies whole and the same, one such partition, sharing
    /// no block with another. On the laptop that is the partition its
    /// owner made for Muninn beside Windows, and every other block of the
    /// disk is refused as before. A table that cannot be held to it gives
    /// no leave at all, and the line in the log says which part failed.
    pub fn decide_fences(&self) {
        use core::sync::atomic::Ordering;
        for ns in self.namespaces() {
            let mut reason = self.judge(ns);
            if reason == Fence::PartitionTable {
                match crate::gpt::own(ns.block_size, ns.max_lba, &mut |lba, into| self.read_ns(ns.nsid, lba, into)) {
                    Ok(Some(own)) if self.own_ns.load(Ordering::Acquire) == 0 => {
                        self.own_first.store(own.first, Ordering::Release);
                        self.own_end.store(own.end, Ordering::Release);
                        self.own_ns.store(ns.nsid, Ordering::Release);
                        reason = Fence::Partition;
                        crate::serial_println!(
                            "  nvme: namespace {} partition {} is Muninn's: blocks {} to {}, {} MiB [{}]",
                            ns.nsid, own.index + 1, own.first, own.end - 1,
                            (own.end - own.first) * ns.block_size as u64 >> 20,
                            crate::gpt::guid_text(&own.unique));
                    }
                    Ok(Some(_)) => crate::serial_println!(
                        "  nvme: namespace {} has a partition of Muninn's type too - one is all that is taken", ns.nsid),
                    Ok(None) => {}
                    Err(why) => crate::serial_println!(
                        "  nvme: namespace {} - no partition of it is taken as Muninn's: {}", ns.nsid, why),
                }
            }
            if let Some(r) = self.fence_reason.get(ns.nsid as usize) {
                r.store(reason as u8, Ordering::Release);
            }
            if reason == Fence::Muninn {
                if let Some(f) = self.fenced.get(ns.nsid as usize) {
                    f.store(false, Ordering::Release);
                }
            }
            crate::serial_println!("  nvme: namespace {} {} - {}", ns.nsid,
                match reason {
                    Fence::Muninn => "writable",
                    Fence::Partition => "fenced but for Muninn's partition",
                    _ => "fenced, read-only",
                }, reason.why());
        }
    }

    fn judge(&self, ns: Namespace) -> Fence {
        let mut b0 = [0u64; 64];
        let mut b1 = [0u64; 64];
        let mut last = [0u64; 64];
        let bytes = |b: &mut [u64; 64]| -> &mut [u8] {
            unsafe { core::slice::from_raw_parts_mut(b.as_mut_ptr() as *mut u8, 512) }
        };
        let ok = ns.block_size == 512 && ns.max_lba >= 2;
        let r0 = ok && self.read_ns(ns.nsid, 0, bytes(&mut b0));
        let r1 = ok && self.read_ns(ns.nsid, 1, bytes(&mut b1));
        let rl = ok && self.read_ns(ns.nsid, ns.max_lba - 1, bytes(&mut last));
        let (b0, b1, last) = (bytes(&mut b0).to_vec(), bytes(&mut b1).to_vec(), bytes(&mut last).to_vec());
        classify(
            ns.block_size,
            r0.then_some(&b0[..]),
            r1.then_some(&b1[..]),
            rl.then_some(&last[..]),
            || {
                let mut dev = ReadOnlyBlocks { nvme: self, nsid: ns.nsid };
                crate::fat::Fat::mount_at(&mut dev, 0).map(|fs| fs.label == "MUNINN" && fs.end() <= ns.max_lba)
            },
        )
    }


    /// Reads whole blocks into a kernel buffer, by DMA straight into it.
    pub fn read_into(&self, lba: u64, into: &mut [u8]) -> bool {
        self.transfer(READ, lba, into.as_mut_ptr() as u64, into.len(), false)
    }

    /// Writes whole blocks from a kernel buffer. With `fua`, it returns
    /// only once the data is on media.
    pub fn write_from(&self, lba: u64, from: &[u8], fua: bool) -> bool {
        self.transfer(WRITE, lba, from.as_ptr() as u64, from.len(), fua)
    }

    /// Makes everything written so far durable: the drive's volatile
    /// cache, if it has one, is written to media before this returns.
    ///
    /// Sent whether or not the drive reports a cache. On one without, a
    /// flush is defined and costs nothing, and not depending on the bit
    /// is one less thing to get wrong.
    pub fn flush(&self) -> bool {
        self.one(Command { opcode: FLUSH, nsid: 1, ..Default::default() }, Data::None)
    }

    /// Reads blocks into one page whose physical address is known. For
    /// bring-up, where the buffers are frames rather than heap.
    pub fn read(&self, lba: u64, blocks: u16, phys: u64) -> Option<()> {
        self.page(READ, lba, blocks, phys, false)
    }

    pub fn write(&self, lba: u64, blocks: u16, phys: u64) -> Option<()> {
        self.page(WRITE, lba, blocks, phys, false)
    }

    pub fn write_through(&self, lba: u64, blocks: u16, phys: u64) -> Option<()> {
        self.page(WRITE, lba, blocks, phys, true)
    }

    fn page(&self, op: u8, lba: u64, blocks: u16, phys: u64, fua: bool) -> Option<()> {
        let bs = self.block_size.max(512) as u64;
        if blocks == 0 || blocks as u64 * bs > 4096 - (phys & 0xFFF) {
            return None;
        }
        if lba.checked_add(blocks as u64).is_none_or(|end| end > self.max_lba) {
            return None;
        }
        let cmd = Command {
            opcode: op, nsid: 1,
            cdw10: lba as u32, cdw11: (lba >> 32) as u32,
            cdw12: (blocks - 1) as u32 | if fua { FUA } else { 0 },
            ..Default::default()
        };
        self.one(cmd, Data::Page(phys)).then_some(())
    }

    /// Whether the controller was stopped after a command failed to
    /// complete.
    pub fn is_dead(&self) -> bool {
        self.state.load(core::sync::atomic::Ordering::Acquire) != RUNNING
    }

    /// Stop the controller, so the next boot does not find it running.
    ///
    /// A warm reboot out of a kernel that left this enabled comes back
    /// to a drive whose ready bit will not clear, and that reads from
    /// the next boot as hardware that has broken.
    ///
    /// Told to shut down first (CC.SHN = normal), and given until it
    /// reports shutdown complete (CSTS.SHST = 10b): that is when the drive
    /// has emptied its cache and recorded a clean stop. Pulling the enable
    /// bit straight away is what the drive counts as an unsafe shutdown.
    pub fn quiesce(&self) {
        self.set32(CC, (self.reg32(CC) & !(3 << 14)) | (1 << 14));
        let deadline = crate::time::cycles() + crate::time::ms(self.ready_ms);
        while (self.reg32(CSTS) >> 2) & 3 != 2 && crate::time::cycles() < deadline {
            core::hint::spin_loop();
        }
        self.set32(CC, 0);
        let _ = self.wait_ready(false);
    }

    pub fn scratch_frame(
        mapper: &mut impl Mapper<Size4KiB>,
        frames: &mut (impl FrameAllocator<Size4KiB> + ?Sized),
        n: u64,
    ) -> Option<(VirtAddr, u64)> {
        frame(mapper, frames, SCRATCH + 0x20000 + n * 4096)
    }
}

/// The two page pointers a command carries, for `len` bytes at `virt`.
///
/// The first may start anywhere dword-aligned in its page; every page
/// after it starts at a page boundary, which is what the list format
/// requires and what a contiguous virtual range gives for free. Each page
/// is translated on its own, because a range that is contiguous to the
/// processor need not be contiguous on the bus.
fn prps(list: (VirtAddr, u64), virt: u64, len: usize) -> Option<(u64, u64)> {
    let first = crate::memory::phys_of(VirtAddr::try_new(virt).ok()?)?;
    let room = 4096 - (virt & 0xFFF) as usize;
    if len <= room {
        return Some((first, 0));
    }
    let next = (virt & !0xFFF) + 4096;
    let pages = (len - room).div_ceil(4096);
    if pages == 1 {
        return Some((first, crate::memory::phys_of(VirtAddr::try_new(next).ok()?)?));
    }
    // One list page: 512 entries. `LARGEST` keeps every command inside
    // that, and this refuses rather than overrun if it ever does not.
    if pages > 512 {
        return None;
    }
    let entries = list.0.as_mut_ptr::<u64>();
    for i in 0..pages {
        let page = crate::memory::phys_of(VirtAddr::try_new(next + i as u64 * 4096).ok()?)?;
        unsafe { core::ptr::write_volatile(entries.add(i), page) };
    }
    Some((first, list.1))
}

// ---- the one disk, where anyone can reach it ------------------------

/// The internal disk, after bring-up.
///
/// It used to be a local in `main`, passed down by reference to
/// everything that wanted it. That works for code the boot calls and
/// not at all for a system call, which arrives from ring 3 with no
/// borrow of anything.
///
/// Set once and never taken away, so it needs no lock of its own: the
/// driver locks its queue for the few instructions it takes to put a
/// command on it, and nothing else. It was a mutex held for the whole of
/// every file operation, which made every disk access in the machine
/// wait for every other one.
static DISK: spin::Once<Nvme> = spin::Once::new();

pub fn install(disk: Nvme) {
    DISK.call_once(|| disk);
}

pub fn disk() -> Option<&'static Nvme> {
    DISK.get()
}

pub fn present() -> bool {
    DISK.get().is_some_and(|d| !d.is_dead())
}

/// Runs `f` with block access to the internal disk, if there is one.
///
/// Only on 512-byte blocks. Everything above this - FAT, the volume
/// table - counts in 512-byte sectors, and `Shim` passes those numbers
/// to the drive as block numbers: on a 4 KiB-block namespace every
/// address would be eight times too far. Refused rather than translated
/// until something needs it.
pub fn with_blocks<T>(f: impl FnOnce(&mut dyn crate::fat::Blocks) -> T) -> Option<T> {
    let nvme = DISK.get()?;
    if nvme.block_size != 512 {
        return None;
    }
    let mut shim = Shim::whole(nvme);
    Some(f(&mut shim))
}

/// The same for Muninn's partition of a disk that is otherwise somebody
/// else's, if the boot proved there is one: a disk of its own, whose
/// block 0 is the partition's first and which ends where it does.
pub fn with_own<T>(f: impl FnOnce(&mut dyn crate::fat::Blocks) -> T) -> Option<T> {
    let nvme = DISK.get()?;
    let own = nvme.own()?;
    if nvme.namespace(own.nsid)?.block_size != 512 {
        return None;
    }
    let mut shim = Shim { nvme, nsid: own.nsid, base: own.first, blocks: own.end - own.first };
    Some(f(&mut shim))
}

/// Block access over the controller.
///
/// Reads and writes go straight between the caller's buffer and the
/// disk. A buffer that is not whole blocks, or not aligned the way the
/// controller requires, goes through an aligned copy instead; a write
/// that covers part of a block reads that block first, so the rest of it
/// survives.
///
/// Of a stretch of one namespace: all of the first, or Muninn's
/// partition. Blocks are counted from the start of the stretch, and one
/// that is not inside it is refused here, before the controller - where
/// `start` would refuse a write to it again, by the blocks themselves.
pub struct Shim<'a> {
    nvme: &'a Nvme,
    nsid: u32,
    /// The stretch's first block on the namespace, and how many it has.
    base: u64,
    blocks: u64,
}

/// A buffer of whole blocks, aligned for the controller.
fn aligned(bytes: usize) -> alloc::vec::Vec<u64> {
    // At most what one transfer moves.
    alloc::vec![0u64; bytes.div_ceil(8)]
}

fn as_bytes(v: &mut [u64]) -> &mut [u8] {
    unsafe { core::slice::from_raw_parts_mut(v.as_mut_ptr() as *mut u8, v.len() * 8) }
}

impl<'a> Shim<'a> {
    /// All of the first namespace.
    pub fn whole(nvme: &'a Nvme) -> Shim<'a> {
        Shim { nvme, nsid: 1, base: 0, blocks: nvme.max_lba }
    }

    fn bs(&self) -> usize {
        self.nvme.block_size.max(512) as usize
    }

    /// Where `bytes` from block `lba` of the stretch are on the namespace,
    /// if all of them are inside the stretch.
    fn place(&self, lba: u64, bytes: usize) -> Option<u64> {
        let count = bytes.div_ceil(self.bs()) as u64;
        (lba.checked_add(count)? <= self.blocks).then(|| self.base + lba)
    }

    fn get(&self, lba: u64, into: &mut [u8]) -> bool {
        self.place(lba, into.len()).is_some_and(|at| self.nvme.read_ns(self.nsid, at, into))
    }

    fn put(&self, lba: u64, from: &[u8]) -> bool {
        self.place(lba, from.len()).is_some_and(|at| self.nvme.write_ns(self.nsid, at, from))
    }

    /// Reads enough blocks from `lba` to fill `into`; a part block at the
    /// end is read whole and cut.
    fn read_bytes(&mut self, lba: u64, into: &mut [u8]) -> bool {
        let bs = self.bs();
        let whole = into.len() / bs * bs;
        let direct = into.as_ptr() as usize & 3 == 0;
        if whole > 0 && direct {
            if !self.get(lba, &mut into[..whole]) {
                return false;
            }
        } else if whole > 0 {
            let mut tmp = aligned(whole);
            let tmp = as_bytes(&mut tmp);
            if !self.get(lba, &mut tmp[..whole]) {
                return false;
            }
            into[..whole].copy_from_slice(&tmp[..whole]);
        }
        let rest = into.len() - whole;
        if rest > 0 {
            let mut tmp = aligned(bs);
            let tmp = as_bytes(&mut tmp);
            if !self.get(lba + (whole / bs) as u64, &mut tmp[..bs]) {
                return false;
            }
            into[whole..].copy_from_slice(&tmp[..rest]);
        }
        true
    }

    fn write_bytes(&mut self, lba: u64, from: &[u8]) -> bool {
        let bs = self.bs();
        let whole = from.len() / bs * bs;
        let direct = from.as_ptr() as usize & 3 == 0;
        if whole > 0 && direct {
            if !self.put(lba, &from[..whole]) {
                return false;
            }
        } else if whole > 0 {
            let mut tmp = aligned(whole);
            let tmp = as_bytes(&mut tmp);
            tmp[..whole].copy_from_slice(&from[..whole]);
            if !self.put(lba, &tmp[..whole]) {
                return false;
            }
        }
        let rest = from.len() - whole;
        if rest > 0 {
            // Read, patch, write back: writing a block of mostly zeros
            // over the part the caller did not mention is how a
            // filesystem loses it.
            let at = lba + (whole / bs) as u64;
            let mut tmp = aligned(bs);
            let tmp = as_bytes(&mut tmp);
            if !self.get(at, &mut tmp[..bs]) {
                return false;
            }
            tmp[..rest].copy_from_slice(&from[whole..]);
            if !self.put(at, &tmp[..bs]) {
                return false;
            }
        }
        true
    }
}

impl crate::fat::Blocks for Shim<'_> {
    /// One block, as the trait has always meant it: a buffer longer than
    /// a block gets the first block and the rest is left alone.
    fn read(&mut self, lba: u64, into: &mut [u8]) -> bool {
        let n = into.len().min(self.bs());
        self.read_bytes(lba, &mut into[..n])
    }

    fn write(&mut self, lba: u64, from: &[u8]) -> bool {
        let n = from.len().min(self.bs());
        self.write_bytes(lba, &from[..n])
    }

    fn read_many(&mut self, lba: u64, into: &mut [u8]) -> bool {
        self.read_bytes(lba, into)
    }

    fn write_many(&mut self, lba: u64, from: &[u8]) -> bool {
        self.write_bytes(lba, from)
    }

    fn flush(&mut self) -> bool {
        self.nvme.flush_ns(self.nsid)
    }

    fn block_size(&self) -> u32 {
        self.nvme.block_size.max(512)
    }
}

// ---- a partition that can only be read ------------------------------

/// A partition of an NVMe namespace, readable and nothing else.
///
/// This is what the NTFS driver is handed for the Windows volume. It has
/// no write method, does not implement `fat::Blocks` (whose trait has
/// one), and the only device call it can make is `read_ns`: read-only is
/// a type, not a flag the filesystem above could forget. Under it, the
/// namespace is fenced in `start` as well, so even code that bypassed
/// this type and reached the controller could not write there.
///
/// Every read is bounds-checked against the partition before the
/// controller sees it, so a filesystem bug can at worst read the wrong
/// part of its own partition.
#[derive(Clone, Copy)]
pub struct ReadOnlyPart {
    nvme: &'static Nvme,
    nsid: u32,
    /// First block of the partition on the namespace, and its length.
    base: u64,
    blocks: u64,
    block_size: u32,
}

impl ReadOnlyPart {
    pub fn new(nvme: &'static Nvme, nsid: u32, base: u64, blocks: u64) -> Option<Self> {
        let ns = nvme.namespace(nsid)?;
        if base.checked_add(blocks).is_none_or(|end| end > ns.max_lba) || blocks == 0 {
            return None;
        }
        Some(ReadOnlyPart { nvme, nsid, base, blocks, block_size: ns.block_size })
    }
    pub fn nsid(&self) -> u32 {
        self.nsid
    }
    pub fn base(&self) -> u64 {
        self.base
    }
}

impl crate::ntfs::Sectors for ReadOnlyPart {
    fn read(&mut self, lba: u64, into: &mut [u8]) -> bool {
        let bs = self.block_size as usize;
        if into.is_empty() || into.len() % bs != 0 {
            return false;
        }
        let n = (into.len() / bs) as u64;
        if lba.checked_add(n).is_none_or(|end| end > self.blocks) {
            return false;
        }
        // A megabyte per call: large enough that a sequential read is a
        // few commands in flight, small enough that one caller does not
        // hold the queue for a whole file. A buffer the controller can't
        // address directly (not dword-aligned) goes through a copy.
        const PIECE: usize = 1 << 20;
        let piece = (PIECE / bs).max(1) * bs;
        let direct = into.as_ptr() as usize & 3 == 0;
        let mut at = lba + self.base;
        for chunk in into.chunks_mut(piece) {
            let ok = if direct {
                self.nvme.read_ns(self.nsid, at, chunk)
            } else {
                let mut tmp = aligned(chunk.len());
                let tmp = as_bytes(&mut tmp);
                let ok = self.nvme.read_ns(self.nsid, at, &mut tmp[..chunk.len()]);
                chunk.copy_from_slice(&tmp[..chunk.len()]);
                ok
            };
            if !ok {
                return false;
            }
            at += (chunk.len() / bs) as u64;
        }
        true
    }
    fn sector_size(&self) -> u32 {
        self.block_size
    }
    fn sectors(&self) -> u64 {
        self.blocks
    }
}

/// A namespace read through the FAT driver's trait during the fence
/// decision - with a write that always fails, so that even looking at a
/// volume to decide whether it is ours cannot change it.
struct ReadOnlyBlocks<'a> {
    nvme: &'a Nvme,
    nsid: u32,
}

impl crate::fat::Blocks for ReadOnlyBlocks<'_> {
    fn read(&mut self, lba: u64, into: &mut [u8]) -> bool {
        let mut tmp = [0u64; 64];
        let block = unsafe { core::slice::from_raw_parts_mut(tmp.as_mut_ptr() as *mut u8, 512) };
        if !self.nvme.read_ns(self.nsid, lba, block) {
            return false;
        }
        let n = into.len().min(512);
        into[..n].copy_from_slice(&block[..n]);
        true
    }
    fn write(&mut self, _: u64, _: &[u8]) -> bool {
        false
    }
    fn block_size(&self) -> u32 {
        512
    }
}

/// The fence decision on what was read, kept apart from the reading so a
/// check can put every case to it: block 0, block 1 and the last block
/// (None where the read failed), and a way to ask the FAT driver whether
/// block 0 is a MUNINN volume that fits (None if no FAT volume mounts).
/// Every path that is not all-true ends fenced.
pub fn classify(
    block_size: u32,
    b0: Option<&[u8]>,
    b1: Option<&[u8]>,
    last: Option<&[u8]>,
    muninn_fat: impl FnOnce() -> Option<bool>,
) -> Fence {
    if block_size != 512 {
        return Fence::BlockSize;
    }
    let (Some(b0), Some(b1), Some(last)) = (b0, b1, last) else {
        return Fence::ReadFailed;
    };
    if b0.len() < 512 {
        return Fence::ReadFailed;
    }
    if crate::gpt::looks_like_gpt(b1) {
        return Fence::PartitionTable;
    }
    if crate::gpt::looks_like_gpt(last) {
        return Fence::BackupTable;
    }
    // Four sixteen-byte entries at 0x1BE; a type byte that is not zero is
    // an entry. A FAT32 boot sector Muninn made has nothing there; one
    // whose boot code reaches into that space is not one Muninn made.
    if (0..4).any(|i| b0[0x1BE + i * 16 + 4] != 0) {
        return Fence::MbrPartitions;
    }
    match muninn_fat() {
        Some(true) => Fence::Muninn,
        _ => Fence::NotMuninn,
    }
}
