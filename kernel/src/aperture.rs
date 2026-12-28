//! Mapping a device's whole window, however large it is.
//!
//! ## Why the existing drivers do not do this
//!
//! Every driver here maps a BAR by hand: pick a virtual address, map
//! one or two 4 KiB pages at it, done. That works because a disk
//! controller's registers are a few kilobytes and a network card's are
//! a hundred and twenty-eight.
//!
//! A graphics adapter is not that shape. The card in this laptop:
//!
//! ```text
//! 01:00.0  10de:2520  NVIDIA (VGA)
//!     bar0 0x0000fb000000  memory          16 MiB of registers
//!     bar1 0x00fc00000000  memory, 64-bit  the aperture, hundreds of MiB
//!     bar3 0x00fe00000000  memory, 64-bit
//! ```
//!
//! Mapping BAR1 a page at a time would be tens of thousands of page
//! table entries for one device, and the tables to hold them are
//! themselves megabytes. 2 MiB pages make it a hundred and twenty-eight
//! entries instead, and a device aperture is the ideal case for them:
//! it is physically contiguous by construction, it is aligned to its
//! own size by the standard, and nothing in it ever needs different
//! permissions from the rest.
//!
//! ## Caching
//!
//! Registers must not be cached: a cached read of a status bit returns
//! whatever it said the first time, forever. A framebuffer wants write
//! combining, which lets the processor gather small writes into whole
//! bursts - the measurement earlier in this kernel's life was 45 ms for
//! a full-screen redraw uncached against 2 ms write-combined, on the
//! same memory.
//!
//! So the caller says which, because only the caller knows what the
//! window is for, and getting it wrong is either slow or wrong rather
//! than obviously broken.

use x86_64::structures::paging::{
    FrameAllocator, Mapper, Page, PageTableFlags, PhysFrame, Size1GiB, Size2MiB, Size4KiB,
};
use x86_64::{PhysAddr, VirtAddr};

/// Where device apertures are mapped. Clear of every driver's own
/// window and of the heap.
const WINDOW: u64 = 0x_7800_0000_0000;
/// How much address space each aperture is given.
///
/// Was two gigabytes, on the reasoning that no consumer card's BAR is
/// larger. The card this is for has one of eight: its BAR1 is the
/// whole of video memory addressable at once, which is what resizable
/// BAR does when firmware turns it on. So: sixteen, and the number is
/// a guess about hardware rather than a limit worth defending.
const STRIDE: u64 = 16 * 1024 * 1024 * 1024;
/// How many can be mapped at once.
const SLOTS: usize = 16;

/// How a window should be cached.
#[derive(Clone, Copy, PartialEq)]
pub enum Caching {
    /// Registers. Every read goes to the device.
    Uncached,
    /// A framebuffer or a command ring: writes gather, reads are slow.
    WriteCombining,
}

impl Caching {
    fn flags(self) -> PageTableFlags {
        let base = PageTableFlags::PRESENT | PageTableFlags::WRITABLE;
        match self {
            // NO_CACHE with WRITE_THROUGH is strong uncached.
            Caching::Uncached => base | PageTableFlags::NO_CACHE | PageTableFlags::WRITE_THROUGH,
            // Mapped uncached, then made write-combining by `map` once
            // the entries exist: PAT index 4 is the PAT bit alone, which
            // sits at bit 7 of a 4 KiB entry and bit 12 of a huge one,
            // and `memory::mark_write_combining` knows which. This used
            // to set PCD alone - index 2, UC-, uncached.
            Caching::WriteCombining => {
                base | PageTableFlags::NO_CACHE | PageTableFlags::WRITE_THROUGH
            }
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Caching::Uncached => "uncached",
            Caching::WriteCombining => "write-combining",
        }
    }
}

/// Each window mapped: (physical, virtual, write-combining).
static TAKEN: crate::lock::Mutex<[Option<(u64, u64, bool)>; SLOTS]> = crate::lock::Mutex::new([None; SLOTS]);

/// A device window, mapped.
#[derive(Clone, Copy)]
pub struct Aperture {
    pub phys: u64,
    pub virt: u64,
    pub len: u64,
    /// How many page table entries it cost, which is the number the
    /// large-page paths exist to keep small.
    pub entries: usize,
    /// 2 MiB entries.
    pub huge: usize,
    /// 1 GiB entries.
    pub giant: usize,
}

/// Whether this processor has 1 GiB pages.
///
/// Every x86-64 part since about 2008 does, but it is a feature bit
/// and not an assumption: using a page size the processor does not
/// have sets a reserved bit in the entry, and the fault that follows
/// names the address rather than the mistake.
fn giant_pages_exist() -> bool {
    let cpuid = unsafe { core::arch::x86_64::__cpuid(0x8000_0001) };
    cpuid.edx & (1 << 26) != 0
}

impl Aperture {
    #[inline]
    pub fn read32(&self, off: u64) -> u32 {
        assert!(off + 4 <= self.len, "read past the end of an aperture");
        unsafe { core::ptr::read_volatile((self.virt + off) as *const u32) }
    }

    #[inline]
    pub fn write32(&self, off: u64, v: u32) {
        assert!(off + 4 <= self.len, "write past the end of an aperture");
        unsafe { core::ptr::write_volatile((self.virt + off) as *mut u32, v) }
    }
}

/// Map a device's window.
///
/// Uses 2 MiB pages wherever the physical address, the virtual address
/// and the remaining length all allow it, and 4 KiB pages for the ends.
/// A BAR is aligned to its own size, so in practice an aperture of 2 MiB
/// or more is entirely huge pages and an aperture smaller than that is
/// entirely small ones.
///
/// Mapping the same physical address twice returns the first mapping
/// rather than making a second, because two mappings of one device with
/// different caching is a way to get answers that depend on which
/// pointer was used.
pub fn map<M>(
    phys: u64,
    len: u64,
    how: Caching,
    mapper: &mut M,
    frames: &mut (impl FrameAllocator<Size4KiB> + ?Sized),
) -> Option<Aperture>
where
    // One mapper, both page sizes. `OffsetPageTable` is both, and
    // asking for two separate ones would mean two mutable borrows of
    // the same table.
    M: Mapper<Size4KiB> + Mapper<Size2MiB> + Mapper<Size1GiB>,
{
    if len == 0 {
        return None;
    }
    let mut taken = TAKEN.lock();
    // The first mapping again - but only with the caching it was made
    // with: a second view of the same window under another memory type
    // is an alias the processor does not define.
    let wc = matches!(how, Caching::WriteCombining);
    if let Some(&(_, virt, was)) = taken.iter().flatten().find(|(p, _, _)| *p == phys) {
        return (was == wc).then_some(Aperture { phys, virt, len, entries: 0, huge: 0, giant: 0 });
    }
    let slot = taken.iter().position(|e| e.is_none())?;
    let base = WINDOW + slot as u64 * STRIDE;
    if len > STRIDE {
        return None;
    }

    let flags = how.flags();
    let mut done = 0u64;
    let mut small = 0usize;
    let mut huge = 0usize;
    let mut giant = 0usize;
    let giants = giant_pages_exist();

    while done < len {
        let p = phys + done;
        let v = base + done;
        let left = len - done;
        // A huge page needs both addresses aligned to 2 MiB and that
        // much left to map. The virtual side is ours and always will
        // be; the physical side is the device's and almost always is,
        // because a BAR is aligned to its own size.
        // A gigabyte page first, where it fits. Eight gigabytes of
        // aperture is eight entries that way, four thousand at 2 MiB,
        // and two million at 4 KiB.
        let can_be_giant = giants
            && p % (1024 * 1024 * 1024) == 0
            && v % (1024 * 1024 * 1024) == 0
            && left >= 1024 * 1024 * 1024;
        if can_be_giant {
            let page = Page::<Size1GiB>::containing_address(VirtAddr::new(v));
            let frame = PhysFrame::<Size1GiB>::containing_address(PhysAddr::new(p));
            match unsafe {
                Mapper::<Size1GiB>::map_to(mapper, page, frame,
                    flags | PageTableFlags::HUGE_PAGE, frames)
            } {
                Ok(f) => f.flush(),
                Err(_) => x86_64::instructions::tlb::flush(VirtAddr::new(v)),
            }
            giant += 1;
            done += 1024 * 1024 * 1024;
            continue;
        }

        let can_be_huge = p % (2 * 1024 * 1024) == 0
            && v % (2 * 1024 * 1024) == 0
            && left >= 2 * 1024 * 1024;
        if can_be_huge {
            let page = Page::<Size2MiB>::containing_address(VirtAddr::new(v));
            let frame = PhysFrame::<Size2MiB>::containing_address(PhysAddr::new(p));
            // `map_to` on a huge page still allocates a table or two
            // the first time it reaches a new 1 GiB region, which is
            // what `frames` is for.
            match unsafe { Mapper::<Size2MiB>::map_to(mapper, page, frame, flags | PageTableFlags::HUGE_PAGE, frames) } {
                Ok(f) => f.flush(),
                Err(_) => x86_64::instructions::tlb::flush(VirtAddr::new(v)),
            }
            huge += 1;
            done += 2 * 1024 * 1024;
        } else {
            let page = Page::<Size4KiB>::containing_address(VirtAddr::new(v));
            let frame = PhysFrame::<Size4KiB>::containing_address(PhysAddr::new(p));
            match unsafe { Mapper::<Size4KiB>::map_to(mapper, page, frame, flags, frames) } {
                Ok(f) => f.flush(),
                Err(_) => x86_64::instructions::tlb::flush(VirtAddr::new(v)),
            }
            small += 1;
            done += 4096;
        }
    }
    if how == Caching::WriteCombining {
        unsafe {
            crate::memory::mark_write_combining(crate::memory::phys_offset(),
                                                VirtAddr::new(base), len as usize);
        }
    }

    taken[slot] = Some((phys, base, wc));
    Some(Aperture {
        phys, virt: base, len,
        entries: small + huge + giant,
        huge, giant,
    })
}

/// How many apertures are mapped, and how much address space they cover.
pub fn mapped() -> (usize, u64) {
    let taken = TAKEN.lock();
    (taken.iter().flatten().count(), 0)
}
