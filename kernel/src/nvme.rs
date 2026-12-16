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

pub struct Queue {
    sq: VirtAddr,
    cq: VirtAddr,
    sq_phys: u64,
    cq_phys: u64,
    tail: usize,
    head: usize,
    /// Flips every time the completion queue wraps. The controller
    /// toggles a bit in each entry to match; without tracking it there
    /// is no way to tell a fresh completion from last lap's.
    phase: bool,
    id: u16,
    /// Whether the controller raises an interrupt for this queue, which
    /// decides whether waiting means giving up the core or looking
    /// again. A queue is told at birth and cannot be told later.
    signals: bool,
}

pub struct Nvme {
    base: VirtAddr,
    doorbell_stride: u64,
    admin: Queue,
    io: Option<Queue>,
    pub max_lba: u64,
    pub block_size: u32,
    pub model: [u8; 40],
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
            admin: Queue {
                sq, cq, sq_phys, cq_phys, tail: 0, head: 0, phase: true, id: 0,
                signals: false,
            },
            io: None,
            max_lba: 0,
            block_size: 0,
            model: [0; 40],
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
        let deadline = crate::time::cycles() + crate::time::ms(2000);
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
    /// Where the data goes. For anything up to one page, prp1 alone;
    /// up to two pages, prp1 and prp2. Beyond that the controller wants
    /// a list, which is why reads here are capped at a page.
    prp1: u64,
    prp2: u64,
    cdw10: u32,
    cdw11: u32,
    cdw12: u32,
    cdw13: u32,
    cdw14: u32,
    cdw15: u32,
}

impl Nvme {
    /// Puts a command on a queue, rings the bell, waits for the answer.
    ///
    /// Synchronous on purpose: there are no interrupts wired up for this
    /// controller, and a driver that polls is honest about that rather
    /// than pretending to be asynchronous while spinning anyway.
    fn submit(&mut self, admin: bool, mut cmd: Command) -> Option<u32> {
        // Everything the queue needs is copied out first. Holding a
        // mutable borrow of it across a call that reads self is what
        // the borrow checker is for, and splitting it here costs six
        // locals and no cycles.
        let (sq, cq, mut tail, mut head, mut phase, qid, signals) = {
            let q = if admin { &self.admin } else { self.io.as_ref()? };
            (q.sq, q.cq, q.tail, q.head, q.phase, q.id, q.signals)
        };

        cmd.cid = tail as u16;
        unsafe {
            core::ptr::write_volatile((sq.as_u64() as usize + tail * SQE) as *mut Command, cmd);
        }
        tail = (tail + 1) % QUEUE_SLOTS;
        unsafe { core::ptr::write_volatile(self.doorbell(qid, false), tail as u32) };

        // Wait for an entry whose phase bit matches ours. Without the
        // phase there is no way to tell a fresh completion from the one
        // that sat in that slot last time round.
        //
        // How it waits is the interesting part. If this queue was given
        // an interrupt vector, the controller will say when it is done,
        // so the thread can give up the core and be woken - and
        // something else runs while the disk works. Without a vector,
        // and during bring-up when there is no scheduler to come back
        // from, there is nothing to do but look again.
        //
        // The order is arm, check, sleep, and it is not interchangeable:
        // checking first and arming after loses a completion that lands
        // in between, and the thread then sleeps on a condition that is
        // already true. `thread::sleep` has a backstop for that anyway,
        // so a lost wake costs a millisecond rather than the machine -
        // but the ordering is what makes the backstop never needed.
        let entry = (cq.as_u64() as usize + head * CQE) as *const u32;
        let started = crate::time::cycles();
        let deadline = started + crate::time::ms(5000);
        let arrived = |phase: bool| -> Option<u32> {
            let dw3 = unsafe { core::ptr::read_volatile(entry.add(3)) };
            if ((dw3 >> 16) & 1 != 0) == phase {
                Some((dw3 >> 17) & 0x7FF)
            } else {
                None
            }
        };
        let status = loop {
            // A wait that goes on far longer than any disk takes is the
            // shape a deadlock has here, and one that prints nothing
            // costs a boot to find. Said once, at the top of the loop so
            // that a thread stuck anywhere below still reports, with
            // what is needed to tell the two failure modes apart: a
            // completion that never arrives, or a thread never scheduled
            // back to see one that did.
            //
            // The time is tested before the say-once flag, because `&&`
            // evaluates left to right and `swap` is a side effect: with
            // the flag first, the very first pass through here spent the
            // token while no time had passed, and the report could never
            // fire again. It did exactly that, and cost a boot.
            if crate::time::cycles() > started + crate::time::ms(500)
                && !SAID.swap(true, core::sync::atomic::Ordering::Relaxed)
            {
                crate::serial_println!(
                    "  a disk wait has passed half a second on queue {} - slept {}, \
spun {}, interrupts seen {}, preemptible {}",
                    qid,
                    SLEPT.load(core::sync::atomic::Ordering::Relaxed),
                    SPUN.load(core::sync::atomic::Ordering::Relaxed),
                    crate::interrupts::firings(crate::interrupts::DEVICE_FIRST),
                    crate::thread::preemption_allowed()
                );
            }
            let waiting = signals && crate::thread::can_wait();
            if waiting {
                crate::thread::arm(crate::thread::Wait::Disk(qid));
            }
            if let Some(status) = arrived(phase) {
                if waiting {
                    crate::thread::disarm();
                }
                break status;
            }
            if crate::time::cycles() > deadline {
                if waiting {
                    crate::thread::disarm();
                }
                return None;
            }
            if waiting {
                SLEPT.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
                crate::thread::sleep();
                // A wait that goes on far longer than any disk takes is
                // the shape a deadlock has here, and a deadlock that
                // prints nothing costs a boot to find. Said once, with
                // what would be needed to tell which of the two things
                // went wrong: the completion never arriving, or the
                // thread never being scheduled back to see it.
            } else {
                SPUN.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
                core::hint::spin_loop();
            }
        };

        head = (head + 1) % QUEUE_SLOTS;
        if head == 0 {
            phase = !phase;
        }
        unsafe { core::ptr::write_volatile(self.doorbell(qid, true), head as u32) };

        let q = if admin { &mut self.admin } else { self.io.as_mut()? };
        q.tail = tail;
        q.head = head;
        q.phase = phase;

        if status != 0 {
            return None;
        }
        Some(status)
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
        self.submit(true, Command {
            opcode: 0x06, prp1: phys, cdw10: 1, ..Default::default()
        })?;
        unsafe {
            core::ptr::copy_nonoverlapping(p.add(24), self.model.as_mut_ptr(), 40);
        }

        // CNS 0: namespace 1.
        self.submit(true, Command {
            opcode: 0x06, nsid: 1, prp1: phys, cdw10: 0, ..Default::default()
        })?;
        unsafe {
            self.max_lba = core::ptr::read_volatile(p as *const u64);
            // Which of the sixteen LBA formats is in use, and the size
            // it describes as a power of two.
            let flbas = core::ptr::read_volatile(p.add(26)) & 0xF;
            let lbaf = core::ptr::read_volatile(
                p.add(128 + flbas as usize * 4) as *const u32);
            self.block_size = 1u32 << ((lbaf >> 16) & 0xFF);
        }
        Some(())
    }

    /// One queue pair for data. The completion queue has to exist before
    /// the submission queue that reports into it.
    /// Builds the I/O queue pair.
    ///
    /// `interrupt` is which entry of the controller's message table a
    /// completion should be signalled through, or None to be told
    /// nothing and poll - which is what this did until there was a table
    /// to point at. The vector is part of the create command rather than
    /// something set afterwards: a completion queue is told at birth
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
        let slots = (QUEUE_SLOTS - 1) as u32;

        // 0x05 create completion queue. Bit 0 of cdw11 says the queue
        // is physically contiguous, which ours is because it is one
        // frame; bit 1 says it raises an interrupt; the top half is
        // which entry of the message table to raise it through.
        let cdw11 = match interrupt {
            Some(entry) => ((entry as u32) << 16) | 0b11,
            None => 1,
        };
        self.submit(true, Command {
            opcode: 0x05, prp1: cq_phys,
            cdw10: (slots << 16) | 1, cdw11, ..Default::default()
        })?;

        // 0x01 create submission queue, pointed at completion queue 1.
        self.submit(true, Command {
            opcode: 0x01, prp1: sq_phys,
            cdw10: (slots << 16) | 1, cdw11: (1 << 16) | 1, ..Default::default()
        })?;

        self.io = Some(Queue {
            sq, cq, sq_phys, cq_phys, tail: 0, head: 0, phase: true, id: 1,
            signals: interrupt.is_some(),
        });
        Some(())
    }

    /// Reads blocks into a frame. Capped at one page, because anything
    /// larger needs a PRP list and there is nothing yet that wants one.
    pub fn read(&mut self, lba: u64, blocks: u16, phys: u64) -> Option<()> {
        self.submit(false, Command {
            opcode: 0x02, nsid: 1, prp1: phys,
            cdw10: lba as u32, cdw11: (lba >> 32) as u32,
            cdw12: (blocks.saturating_sub(1)) as u32,
            ..Default::default()
        })?;
        Some(())
    }

    pub fn write(&mut self, lba: u64, blocks: u16, phys: u64) -> Option<()> {
        self.submit(false, Command {
            opcode: 0x01, nsid: 1, prp1: phys,
            cdw10: lba as u32, cdw11: (lba >> 32) as u32,
            cdw12: (blocks.saturating_sub(1)) as u32,
            ..Default::default()
        })?;
        Some(())
    }

    /// Stop the controller, so the next boot does not find it running.
    ///
    /// A warm reboot out of a kernel that left this enabled comes back
    /// to a drive whose ready bit will not clear, and that reads from
    /// the next boot as hardware that has broken.
    pub fn quiesce(&mut self) {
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

// ---- the one disk, where anyone can reach it ------------------------

/// The internal disk, after bring-up.
///
/// It used to be a local in `main`, passed down by reference to
/// everything that wanted it. That works for code the boot calls and
/// not at all for a system call, which arrives from ring 3 with no
/// borrow of anything. A file system call cannot be written against a
/// disk that only `main` can name.
///
/// So it lives here, with the scratch page it needs for transfers,
/// and the boot hands it over once it is working.
pub static DISK: spin::Mutex<Option<Nvme>> = spin::Mutex::new(None);
static SCRATCH_AT: spin::Mutex<Option<(VirtAddr, u64)>> = spin::Mutex::new(None);

pub fn install(disk: Nvme, scratch: (VirtAddr, u64)) {
    *crate::thread::hold(&DISK) = Some(disk);
    *SCRATCH_AT.lock() = Some(scratch);
}

pub fn present() -> bool {
    crate::thread::hold(&DISK).is_some()
}

/// Runs `f` with block access to the internal disk, if there is one.
///
/// The lock is held for the whole of `f`, which is what makes a
/// multi-sector read safe against anything else touching the queue.
pub fn with_blocks<T>(f: impl FnOnce(&mut dyn crate::fat::Blocks) -> T) -> Option<T> {
    let mut held = crate::thread::hold(&DISK);
    let disk = held.as_mut()?;
    let (buf, phys) = (*SCRATCH_AT.lock())?;
    let mut shim = Shim { nvme: disk, buf, phys };
    Some(f(&mut shim))
}

/// Block access over the controller, through one page of scratch.
///
/// The same shim `main` had, moved here so the disk and the thing that
/// knows how to talk to it are in one place.
pub struct Shim<'a> {
    pub nvme: &'a mut Nvme,
    pub buf: VirtAddr,
    pub phys: u64,
}

impl crate::fat::Blocks for Shim<'_> {
    fn read(&mut self, lba: u64, into: &mut [u8]) -> bool {
        let bs = self.nvme.block_size.max(512);
        let per_page = (4096 / bs).max(1) as u16;
        if self.nvme.read(lba, per_page, self.phys).is_none() {
            return false;
        }
        let n = into.len().min(bs as usize);
        unsafe {
            core::ptr::copy_nonoverlapping(self.buf.as_ptr::<u8>(), into.as_mut_ptr(), n);
        }
        true
    }

    fn block_size(&self) -> u32 {
        self.nvme.block_size.max(512)
    }

    fn write(&mut self, lba: u64, from: &[u8]) -> bool {
        let bs = self.nvme.block_size.max(512) as usize;
        // Read, patch, write back. The controller moves whole pages and
        // the filesystem thinks in sectors, so the rest of the page has
        // to survive the trip - writing a page of mostly zeros over
        // four sectors is how a filesystem loses three of them.
        let per_page = (4096 / bs).max(1) as u16;
        if self.nvme.read(lba, per_page, self.phys).is_none() {
            return false;
        }
        let n = from.len().min(bs);
        unsafe {
            core::ptr::copy_nonoverlapping(from.as_ptr(), self.buf.as_mut_ptr::<u8>(), n);
        }
        self.nvme.write(lba, per_page, self.phys).is_some()
    }
}
