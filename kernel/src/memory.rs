//! Physical memory.
//!
//! Two allocators live here, for a reason the plan commits to: huge pages
//! are supported from day one rather than retrofitted. 2MiB pages need
//! 2MiB-aligned contiguous physical memory, which a 4KiB free list cannot
//! produce once it has been shuffled. So the aligned runs are carved out
//! of the memory map first, and whatever is left becomes the 4KiB pool.

use bootloader_api::info::{MemoryRegionKind, MemoryRegions};
use x86_64::structures::paging::{
    FrameAllocator, FrameDeallocator, OffsetPageTable, PageTable, PhysFrame, Size2MiB, Size4KiB,
};
use x86_64::{PhysAddr, VirtAddr};

pub const PAGE: u64 = 4096;
pub const HUGE: u64 = 2 * 1024 * 1024;
/// Everything under this stays untouched. See the comment in `new`.
pub const LOW_RESERVED: u64 = 1024 * 1024;

/// # Safety
/// `phys_offset` must be where the bootloader mapped all of physical memory,
/// and this must be called once.
/// Where the bootloader mapped physical memory, kept for the paths
/// that need to walk the page tables and were not handed it.
pub static PHYS_OFFSET: core::sync::atomic::AtomicU64 =
    core::sync::atomic::AtomicU64::new(0);

pub fn phys_offset() -> VirtAddr {
    VirtAddr::new(PHYS_OFFSET.load(core::sync::atomic::Ordering::Relaxed))
}

pub unsafe fn page_table(phys_offset: VirtAddr) -> OffsetPageTable<'static> {
    PHYS_OFFSET.store(phys_offset.as_u64(), core::sync::atomic::Ordering::Relaxed);
    let (frame, _) = x86_64::registers::control::Cr3::read();
    let virt = phys_offset + frame.start_address().as_u64();
    let table: *mut PageTable = virt.as_mut_ptr();
    unsafe { OffsetPageTable::new(&mut *table, phys_offset) }
}

/// Frames, 4KiB at a time.
///
/// Two sources, because threading a free list through every frame at boot
/// means touching all of them, and the first version of this cost 121
/// million cycles — forty milliseconds — faulting in memory nothing had
/// read yet.
///
/// So memory that has never been handed out is taken by bumping a cursor
/// through the regions, which touches nothing. Only frames that come
/// *back* go on the free list, and that list lives inside the free frames
/// themselves, so it costs no memory of its own. Returned frames are
/// handed out first: they are already warm.
pub struct FrameAlloc {
    /// Frames that were freed. Stored in the frames themselves.
    head: Option<PhysFrame<Size4KiB>>,
    phys_offset: VirtAddr,
    /// Never-touched memory, taken by bumping.
    regions: [Run; MAX_RUNS],
    runs: usize,
    cursor: usize,
    /// Regions that did not fit, so truncation is visible rather than
    /// silent. This is how the 12-percent bug hid.
    pub dropped: u32,
    pub dropped_bytes: u64,
    /// 2MiB-aligned runs carved out before anything else.
    huge_head: Option<PhysFrame<Size2MiB>>,
    huge_left: u64,
    pub free: u64,
    pub total: u64,
}

/// A real UEFI memory map has far more entries than a virtual machine's.
/// At 32 this silently kept 1829 MiB of a 15 GiB laptop — 12 percent —
/// because it took the first regions it saw and dropped the rest.
const MAX_RUNS: usize = 256;

#[derive(Clone, Copy, Default)]
struct Run {
    next: u64,
    end: u64,
}

impl FrameAlloc {
    /// # Safety
    /// The regions must genuinely be unused, and physical memory must be
    /// mapped at `phys_offset`.
    pub unsafe fn new(regions: &'static MemoryRegions, phys_offset: VirtAddr) -> Self {
        let mut a = Self {
            head: None,
            phys_offset,
            regions: [Run::default(); MAX_RUNS],
            runs: 0,
            cursor: 0,
            dropped: 0,
            dropped_bytes: 0,
            huge_head: None,
            huge_left: 0,
            free: 0,
            total: 0,
        };

        // Pass one: find the largest usable region and take a 2MiB-aligned
        // run out of it for huge-page use. One run is enough for now; a
        // real buddy allocator in a later phase replaces all of this.
        let mut best: Option<(u64, u64)> = None;
        for r in regions.iter().filter(|r| r.kind == MemoryRegionKind::Usable) {
            let start = r.start.max(LOW_RESERVED);
            if start >= r.end {
                continue;
            }
            let len = r.end - start;
            a.total += len;
            if best.map_or(true, |(_, bl)| len > bl) {
                best = Some((start, len));
            }
        }
        let mut reserved: Option<(u64, u64)> = None;
        if let Some((start, len)) = best {
            let aligned = (start + HUGE - 1) & !(HUGE - 1);
            let avail = (start + len).saturating_sub(aligned);
            // Enough for the heap, with room over. The heap is the only
            // thing that asks for these, and a reservation smaller than
            // it leaves the remainder on four kilobyte pages.
            let take = (avail / HUGE).min(160) * HUGE;
            if take > 0 && len - (aligned - start) - take > 8 * 1024 * 1024 {
                reserved = Some((aligned, take));
                a.huge_head = Some(PhysFrame::containing_address(PhysAddr::new(aligned)));
                a.huge_left = take / HUGE;
            }
        }

        // Pass two: record what is left as runs to bump through. No frame
        // is touched here, which is the whole point.
        for r in regions.iter().filter(|r| r.kind == MemoryRegionKind::Usable) {
            // Nothing below one megabyte. It holds BIOS structures, the
            // real-mode interrupt table, and the page the SMP trampoline
            // is copied to — and a startup interrupt can only name a page
            // down here, so that one is not negotiable. Handing these out
            // meant the trampoline landed on top of a live page table.
            let start = (r.start.max(LOW_RESERVED) + PAGE - 1) & !(PAGE - 1);
            let end = r.end & !(PAGE - 1);
            if start >= end {
                continue;
            }
            // The reserved huge run sits inside one region and splits it.
            let pieces: [(u64, u64); 2] = match reserved {
                Some((rs, rl)) if start < rs + rl && end > rs => {
                    [(start, rs.min(end)), ((rs + rl).max(start), end)]
                }
                _ => [(start, end), (0, 0)],
            };
            for (s0, e0) in pieces {
                if e0 > s0 {
                    a.add_run(s0, e0);
                }
            }
        }
        a
    }

    /// Records a run, merging it with the previous one where they touch
    /// and, if the table is full, displacing the smallest run it holds
    /// rather than dropping the new one on the floor. A map ordered badly
    /// should cost a few pages, not most of the machine.
    fn add_run(&mut self, start: u64, end: u64) {
        if self.runs > 0 {
            let last = &mut self.regions[self.runs - 1];
            if last.end == start {
                last.end = end;
                self.free += end - start;
                return;
            }
        }
        if self.runs < MAX_RUNS {
            self.regions[self.runs] = Run { next: start, end };
            self.runs += 1;
            self.free += end - start;
            return;
        }

        let len = end - start;
        let (i, smallest) = self
            .regions
            .iter()
            .enumerate()
            .map(|(i, r)| (i, r.end - r.next))
            .min_by_key(|(_, l)| *l)
            .unwrap();
        if len > smallest {
            self.free -= smallest;
            self.dropped_bytes += smallest;
            self.regions[i] = Run { next: start, end };
            self.free += len;
        } else {
            self.dropped_bytes += len;
        }
        self.dropped += 1;
    }

    /// Writes the current head into the frame and takes its place.
    unsafe fn push(&mut self, frame: PhysFrame<Size4KiB>) {
        let p: *mut u64 = (self.phys_offset + frame.start_address().as_u64()).as_mut_ptr();
        unsafe {
            p.write(self.head.map_or(0, |f| f.start_address().as_u64()));
        }
        self.head = Some(frame);
        self.free += PAGE;
    }

    /// The bump path with nothing wrapped around it, for isolating what
    /// the benchmark is actually measuring.
    #[inline]
    pub fn bump_raw(&mut self) -> Option<u64> {
        while self.cursor < self.runs {
            let run = &mut self.regions[self.cursor];
            if run.next + PAGE <= run.end {
                let addr = run.next;
                run.next += PAGE;
                self.free -= PAGE;
                return Some(addr);
            }
            self.cursor += 1;
        }
        None
    }

    /// A 2MiB frame out of the reserved aligned run.
    pub fn allocate_huge(&mut self) -> Option<PhysFrame<Size2MiB>> {
        if self.huge_left == 0 {
            return None;
        }
        let f = self.huge_head?;
        self.huge_left -= 1;
        self.huge_head = if self.huge_left == 0 {
            None
        } else {
            Some(PhysFrame::containing_address(PhysAddr::new(
                f.start_address().as_u64() + HUGE,
            )))
        };
        Some(f)
    }

    /// A run of physically contiguous frames, aligned.
    ///
    /// Every allocator above this hands out one page at a time, and a
    /// page at a time is useless to a device: a graphics adapter given a
    /// command ring needs one address and a length, not four thousand
    /// addresses. The device has no page tables - that is the whole
    /// difference between it and a program - so "contiguous" means
    /// contiguous in the physical addresses it will actually put on the
    /// bus.
    ///
    /// Taken by bumping a run rather than from the free list, because
    /// freed pages are in whatever order they were freed and a run of
    /// them is a coincidence rather than something to wait for.
    pub fn allocate_run(&mut self, pages: u64, align: u64) -> Option<PhysFrame<Size4KiB>> {
        if pages == 0 {
            return None;
        }
        let align = align.max(PAGE);
        let want = pages * PAGE;
        // Every run, not just the one the cursor is on: the cursor walks
        // forward for single pages and a large request that does not fit
        // where it happens to be standing should look further rather
        // than fail.
        for index in self.cursor..self.runs {
            let run = &mut self.regions[index];
            let start = (run.next + align - 1) & !(align - 1);
            if start >= run.end || run.end - start < want {
                continue;
            }
            // Whatever alignment skipped is lost rather than returned to
            // the free list. It is at most one alignment's worth per
            // request, these requests are rare and large, and a hole
            // handed back would be a page at a time anyway.
            let lost = start - run.next;
            run.next = start + want;
            self.free -= want + lost;
            return Some(PhysFrame::containing_address(PhysAddr::new(start)));
        }
        None
    }

    pub fn runs_used(&self) -> usize {
        self.runs
    }

    pub fn huge_available(&self) -> u64 {
        self.huge_left
    }
}

unsafe impl FrameAllocator<Size4KiB> for FrameAlloc {
    fn allocate_frame(&mut self) -> Option<PhysFrame<Size4KiB>> {
        // Recycled frames first. They are warm in cache and their contents
        // are already mapped and touched.
        if let Some(f) = self.head {
            let p: *const u64 = (self.phys_offset + f.start_address().as_u64()).as_ptr();
            let next = unsafe { p.read() };
            self.head = if next == 0 {
                None
            } else {
                Some(PhysFrame::containing_address(PhysAddr::new(next)))
            };
            self.free -= PAGE;
            return Some(f);
        }

        // Otherwise bump through untouched memory.
        while self.cursor < self.runs {
            let run = &mut self.regions[self.cursor];
            if run.next + PAGE <= run.end {
                let addr = run.next;
                run.next += PAGE;
                self.free -= PAGE;
                return Some(PhysFrame::containing_address(PhysAddr::new(addr)));
            }
            self.cursor += 1;
        }
        None
    }
}

impl FrameDeallocator<Size4KiB> for FrameAlloc {
    unsafe fn deallocate_frame(&mut self, frame: PhysFrame<Size4KiB>) {
        unsafe { self.push(frame) }
    }
}

use x86_64::structures::paging::page_table::PageTableEntry;

// ---- write combining -------------------------------------------------

/// Index 4 of the page attribute table, reprogrammed to write-combining.
///
/// Video memory is the reason. The bootloader maps the framebuffer along
/// with the rest of physical memory, which makes it write-back cached in
/// principle and uncached in practice - the firmware's own memory type
/// for that range wins, and for a display aperture that is uncached. An
/// uncached write goes to the bus one store at a time and waits, so a
/// full-screen copy of a 1280x720 surface - two and three quarter
/// megabytes - takes tens of milliseconds. That is why the boot log
/// appeared to inch down the screen: every scroll is a full-screen copy,
/// because after moving the contents up no row still holds what it held
/// before.
///
/// Write-combining exists for exactly this. Stores are gathered in a
/// buffer and flushed as full cache-line bursts, which is an order of
/// magnitude or more on the same hardware, and it is weakly ordered,
/// which a framebuffer does not care about: nothing reads it back and
/// nothing depends on the order pixels land in.
///
/// The default table has no write-combining entry at all, so one has to
/// be made. Entries 0-3 are left alone because other code may already
/// depend on them; entry 4 is write-back by default and nothing here
/// selects it, so it is the free one. Selecting it from a 4 KiB page
/// means setting bit 7 of the page table entry, which is the PAT bit at
/// that level and the huge-page bit one level up - the same bit meaning
/// two unrelated things depending on where it sits, which is worth
/// knowing before reading the code below.
const PAT_WC_INDEX: u64 = 4;
const IA32_PAT: u32 = 0x277;

/// Default: WB, WT, UC-, UC, WB, WT, UC-, UC, lowest entry first.
const PAT_DEFAULT: u64 = 0x0007_0406_0007_0406;
/// The same, with entry 4 changed from write-back to write-combining.
const PAT_WITH_WC: u64 = PAT_DEFAULT & !(0xFF << 32) | (0x01 << 32);

/// Reprograms the page attribute table so index 4 is write-combining.
///
/// Intel's sequence, and every step of it is load-bearing: the caches
/// have to be emptied before the meaning of a cache attribute changes
/// underneath them, or lines already held under the old meaning get
/// written back under the new one.
///
/// # Safety
/// Call once, early, with interrupts off, before anything depends on
/// index 4 meaning what it used to mean.
pub unsafe fn enable_write_combining() {
    use x86_64::registers::control::{Cr0, Cr0Flags, Cr4, Cr4Flags};
    use x86_64::registers::model_specific::Msr;

    unsafe {
        x86_64::instructions::interrupts::without_interrupts(|| {
            // Caches off, and emptied, so nothing survives the change.
            let cr0 = Cr0::read();
            Cr0::write(cr0 | Cr0Flags::CACHE_DISABLE);
            core::arch::asm!("wbinvd", options(nostack));

            // Global pages would survive a CR3 reload, so they go too.
            let cr4 = Cr4::read();
            let had_global = cr4.contains(Cr4Flags::PAGE_GLOBAL);
            if had_global {
                Cr4::write(cr4 & !Cr4Flags::PAGE_GLOBAL);
            }
            // Everything, under every tag. A CR3 reload would only
            // empty the tag currently loaded once the processor is
            // tagging entries at all, and the memory type of a range
            // changing affects what every address space cached for it.
            crate::tlb::everything();

            Msr::new(IA32_PAT).write(PAT_WITH_WC);

            crate::tlb::everything();
            core::arch::asm!("wbinvd", options(nostack));
            if had_global {
                Cr4::write(cr4);
            }
            Cr0::write(cr0);
        });
    }
}

/// The same attribute table on a core started after the first: every
/// core must agree on what each PAT index means, or a page that is
/// write-combining on one core is write-back on another - BAR1's
/// program views among them, whose stores would then sit in a cache and
/// land whenever evicted (2026-12-27). This core alone: nothing else is
/// told, because nothing else has this core's cached state.
///
/// # Safety
/// Once per core, early, before it maps or touches anything by index 4.
pub unsafe fn write_combining_on_this_core() {
    use x86_64::registers::control::{Cr0, Cr0Flags, Cr4, Cr4Flags};
    use x86_64::registers::model_specific::Msr;
    unsafe {
        x86_64::instructions::interrupts::without_interrupts(|| {
            let cr0 = Cr0::read();
            Cr0::write(cr0 | Cr0Flags::CACHE_DISABLE);
            core::arch::asm!("wbinvd", options(nostack));
            let cr4 = Cr4::read();
            let had_global = cr4.contains(Cr4Flags::PAGE_GLOBAL);
            if had_global {
                Cr4::write(cr4 & !Cr4Flags::PAGE_GLOBAL);
            }
            crate::tlb::everything_here();
            Msr::new(IA32_PAT).write(PAT_WITH_WC);
            crate::tlb::everything_here();
            core::arch::asm!("wbinvd", options(nostack));
            if had_global {
                Cr4::write(cr4);
            }
            Cr0::write(cr0);
        });
    }
}

/// Points a mapped range at the write-combining attribute, in place.
///
/// Walks to whichever entry actually maps each page rather than assuming
/// a level, because the bootloader is free to use 2 MiB pages for the
/// blanket physical mapping and does. Returns how many entries were
/// changed, which is the only way to tell "it worked" from "nothing here
/// was mapped the way I assumed".
///
/// # Safety
/// The range must be mapped, and must be memory where weak ordering and
/// write gathering are acceptable - a framebuffer, not a command ring.
pub unsafe fn mark_write_combining(phys_offset: VirtAddr, start: VirtAddr, len: usize) -> usize {
    unsafe { set_attribute(phys_offset, start, len, true) }
}

/// Puts a range back to the default attribute, so the two can be timed
/// against each other on the machine in question.
///
/// Worth having rather than inferring: the measured rate came out between
/// what uncached and what write-combining should look like, which means
/// the number alone cannot say whether the attribute took effect.
/// Firmware can override the page tables for a display aperture, so the
/// only way to know is to measure the same copy both ways.
///
/// # Safety
/// As `mark_write_combining`.
pub unsafe fn unmark_write_combining(phys_offset: VirtAddr, start: VirtAddr, len: usize) -> usize {
    unsafe { set_attribute(phys_offset, start, len, false) }
}

unsafe fn set_attribute(phys_offset: VirtAddr, start: VirtAddr, len: usize, wc: bool) -> usize {
    use x86_64::structures::paging::PageTableFlags as F;

    /// Bit 7. At the lowest level it selects the attribute table; above
    /// it, it says the entry is a huge page and the attribute bit moves
    /// to bit 12.
    const BIT7: u64 = 1 << 7;
    const BIT12: u64 = 1 << 12;
    let wc_low = if wc && PAT_WC_INDEX & 4 != 0 { BIT7 } else { 0 };
    let wc_huge = if wc && PAT_WC_INDEX & 4 != 0 { BIT12 } else { 0 };

    let mut changed = 0usize;
    let mut at = start.as_u64() & !0xFFF;
    let end = start.as_u64() + len as u64;

    while at < end {
        let root = x86_64::registers::control::Cr3::read().0.start_address();
        let mut table = (phys_offset + root.as_u64()).as_mut_ptr::<PageTable>();
        let indices = [
            (at >> 39) & 0x1FF,
            (at >> 30) & 0x1FF,
            (at >> 21) & 0x1FF,
            (at >> 12) & 0x1FF,
        ];

        let mut step = 0x1000u64;
        for (level, &i) in indices.iter().enumerate() {
            // Reached as an array rather than by indexing the table,
            // because indexing it goes through `Index` and that takes a
            // reference to the whole table through a raw pointer.
            let entries = table as *mut PageTableEntry;
            let entry = unsafe { &mut *entries.add(i as usize) };
            if !entry.flags().contains(F::PRESENT) {
                break;
            }
            let leaf = level == 3 || entry.flags().contains(F::HUGE_PAGE);
            if leaf {
                // Clear the two legacy bits as well. They select entries
                // 0-3, and leaving one set would pick a different row of
                // the table than the one just programmed.
                //
                // On the raw entry: a huge page's attribute bit is bit 12,
                // which the page-table type counts as address, not flag -
                // through `set_addr` and `from_bits_truncate` it was
                // dropped, the legacy bits cleared, and every 2 MiB and
                // 1 GiB page asked for write-combining came out write-back:
                // BAR1's kernel view cached, its reads stale
                // (2026-12-27).
                let raw = entry as *mut PageTableEntry as *mut u64;
                let mut bits = unsafe { core::ptr::read_volatile(raw) }
                    & !(F::WRITE_THROUGH.bits() | F::NO_CACHE.bits());
                if level == 3 {
                    bits &= !BIT7;
                } else {
                    bits &= !BIT12;
                }
                let want = if level == 3 { wc_low } else { wc_huge };
                unsafe { core::ptr::write_volatile(raw, bits | want) };
                changed += 1;
                step = match level {
                    1 => 1 << 30,
                    2 => 1 << 21,
                    _ => 1 << 12,
                };
                break;
            }
            table = (phys_offset + entry.addr().as_u64()).as_mut_ptr::<PageTable>();
        }
        at = (at & !(step - 1)) + step;
    }

    crate::tlb::everything();
    changed
}

// ---- the frame allocator, reachable from anywhere --------------------

/// The one frame allocator, owned here rather than by `main`.
///
/// It used to be a local in `main`, passed down by reference to whatever
/// needed it. That is the tidiest arrangement right up until something
/// in ring 3 needs a frame, and then it is a wall: a system call has no
/// path back to a local variable in the function that started the
/// kernel. Three separate features were shaped around that wall rather
/// than through it - thread stacks are pre-mapped with a hard limit of
/// four, the program heap is a bump allocator that can never free, and
/// nothing in ring 3 can ask for a new process at all.
static FRAMES: crate::lock::Mutex<Option<FrameAlloc>> = crate::lock::Mutex::new(None);

/// Hands the allocator over. Called once, during bring-up.
pub fn adopt(frames: FrameAlloc) {
    *FRAMES.lock() = Some(frames);
}

/// What the allocator says about itself: free, total, and how many 2 MiB
/// runs are left. For reporting, now that the fields are not reachable
/// directly.
pub fn frame_stats() -> (u64, u64, u64) {
    match FRAMES.lock().as_ref() {
        Some(f) => (f.free, f.total, f.huge_available()),
        None => (0, 0, 0),
    }
}

/// A run of contiguous frames from the one allocator.
///
/// Held for the length of one request and no longer, like everything
/// else that touches this lock - see `GlobalFrames` below for why
/// holding it across an operation is the arrangement that deadlocks.
pub fn allocate_run(pages: u64, align: u64) -> Option<PhysFrame<Size4KiB>> {
    let _held = crate::thread::NoPreempt::new();
    FRAMES.lock().as_mut()?.allocate_run(pages, align)
}

/// One frame, as a raw address, for the allocator benchmark. Kept
/// separate from `allocate_frame` because the benchmark wants the cost
/// of a bump and nothing else.
pub fn bump_raw() -> Option<u64> {
    let _held = crate::thread::NoPreempt::new();
    FRAMES.lock().as_mut()?.bump_raw()
}

/// A way to ask for frames that holds the lock for one frame at a time.
///
/// This is the whole design, and the alternative is worth stating
/// because it is the obvious one and it deadlocks. Holding the lock
/// across a whole operation - laying out a process, say - means holding
/// it while that process runs in ring 3, and the moment that program
/// asks for anything the kernel tries to take a lock it is already
/// holding and stops forever.
///
/// So nothing holds it. This is an empty type whose `allocate_frame`
/// locks, takes one frame, and unlocks. Anything that wants frames takes
/// `&mut GlobalFrames` and is none the wiser; the page table code in
/// `x86_64` asks for them one at a time anyway.
///
/// Preemption is held off for the duration of each lock. A thread
/// preempted while holding a spin lock, with the next thread wanting the
/// same lock, is a deadlock with a delay fuse - and the scheduler needs
/// frames too.
pub struct GlobalFrames;

/// One physically contiguous 2 MiB frame, by its physical address, for a
/// device that wants more than a page in a single transfer. From the
/// reserve the heap was built from; None when it is spent.
pub fn huge_frame() -> Option<u64> {
    let _held = crate::thread::NoPreempt::new();
    FRAMES.lock().as_mut()?.allocate_huge().map(|f| f.start_address().as_u64())
}

unsafe impl FrameAllocator<Size4KiB> for GlobalFrames {
    fn allocate_frame(&mut self) -> Option<PhysFrame<Size4KiB>> {
        let _held = crate::thread::NoPreempt::new();
        let one = || {
            let mut held = FRAMES.lock();
            let f = held.as_mut()?;
            <FrameAlloc as FrameAllocator<Size4KiB>>::allocate_frame(f)
        };
        // The last there is are what is kept of a stick that the stick has
        // too (`stick::give_back`), before anybody goes without.
        one().or_else(|| if crate::stick::give_back(1024) > 0 { one() } else { None })
    }
}

// No 2 MiB impl, because `FrameAlloc` has none: huge pages are carved
// out before anything else and handed over by a separate path used once,
// during bring-up, for the kernel heap. Nothing in ring 3 asks for one.

impl FrameDeallocator<Size4KiB> for GlobalFrames {
    unsafe fn deallocate_frame(&mut self, frame: PhysFrame<Size4KiB>) {
        let _held = crate::thread::NoPreempt::new();
        if let Some(f) = FRAMES.lock().as_mut() {
            unsafe { f.deallocate_frame(frame) };
        }
    }
}

/// The physical address behind a kernel virtual address, by walking the
/// page tables that are live on this core.
///
/// For devices. A controller that moves data by DMA is handed physical
/// addresses and nothing else, and a buffer that came from the heap has
/// only a virtual one. Copying through a page whose physical address is
/// known is the alternative, and it costs a copy of every byte that
/// crosses the bus - which for a disk is every byte there is.
///
/// Read-only and lock-free: it reads entries and changes none, so it is
/// safe from any context the page tables themselves are stable in. The
/// kernel half is shared by every address space, so which process is
/// current does not change the answer for a kernel address.
pub fn phys_of(virt: VirtAddr) -> Option<u64> {
    use x86_64::structures::paging::PageTableFlags as F;
    let offset = phys_offset().as_u64();
    if offset == 0 {
        return None;
    }
    let at = virt.as_u64();
    let mut table = x86_64::registers::control::Cr3::read().0.start_address().as_u64();
    // Level 4 down to level 1, with the bits of the address each level
    // leaves as offset when its entry is a leaf.
    for (shift, leaf_mask) in [(39u32, 0u64), (30, (1 << 30) - 1), (21, (1 << 21) - 1), (12, 0xFFF)] {
        let index = (at >> shift) & 0x1FF;
        let entry = unsafe {
            core::ptr::read_volatile((offset + table + index * 8) as *const u64)
        };
        let flags = F::from_bits_truncate(entry);
        if !flags.contains(F::PRESENT) {
            return None;
        }
        let frame = entry & 0x000F_FFFF_FFFF_F000;
        if shift == 12 {
            return Some(frame | (at & 0xFFF));
        }
        if shift != 39 && flags.contains(F::HUGE_PAGE) {
            return Some((frame & !leaf_mask) | (at & leaf_mask));
        }
        table = frame;
    }
    None
}
