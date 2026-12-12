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
pub unsafe fn page_table(phys_offset: VirtAddr) -> OffsetPageTable<'static> {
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
    /// 2MiB-aligned runs carved out before anything else.
    huge_head: Option<PhysFrame<Size2MiB>>,
    huge_left: u64,
    pub free: u64,
    pub total: u64,
}

const MAX_RUNS: usize = 32;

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
            let take = (avail / HUGE).min(8) * HUGE;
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
                if e0 > s0 && a.runs < MAX_RUNS {
                    a.regions[a.runs] = Run { next: s0, end: e0 };
                    a.runs += 1;
                    a.free += e0 - s0;
                }
            }
        }
        a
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
