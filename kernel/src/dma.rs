//! Memory a device can be handed.
//!
//! Every allocation in this kernel so far has been for the processor,
//! and the processor has page tables. A device does not. When a graphics
//! adapter is told where its command ring is, that address goes straight
//! onto the bus - so it has to be a physical address, the memory behind
//! it has to be contiguous in physical terms rather than merely in
//! virtual ones, and it has to stay where it was put for as long as the
//! device believes in it.
//!
//! None of which the heap provides. `Vec` gives contiguous *virtual*
//! memory out of pages that may be scattered anywhere, which is exactly
//! right for a program and exactly wrong for a device.
//!
//! What has stood in for this until now: single scratch pages handed out
//! by index, one per caller, written down in whichever driver wanted
//! one. That works for a four-kilobyte queue and does not survive
//! contact with anything that wants sixteen megabytes.
//!
//! Three things a buffer here carries that an ordinary allocation does
//! not:
//!
//! **The physical address**, because that is what the device is told.
//!
//! **A caching mode.** A command ring the device polls must not sit in
//! write-back memory, where the processor is entitled to keep the write
//! in its cache and let the device read what was there before. A frame
//! being filled pixel by pixel wants write-combining, which gathers
//! small writes into whole bus transactions - the difference between
//! three hundred microseconds and forty for a screenful, measured in
//! this kernel already.
//!
//! **A promise not to move.** Nothing here is relocated or paged out,
//! because there is no way to tell a device that its ring has moved.

use x86_64::structures::paging::{Mapper, Page, PageTableFlags, PhysFrame, Size4KiB};
use x86_64::{PhysAddr, VirtAddr};

/// Where device buffers are mapped, below the window the register BARs
/// use and well clear of the heap.
const WINDOW: u64 = 0x_2222_0000_0000;
/// How far through that window the next buffer goes. Bumped and never
/// reused, because an address that was a device's and is now something
/// else is the kind of bug that corrupts memory quietly - and this
/// kernel allocates a handful of these for the life of the machine.
static NEXT: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// How the processor is allowed to cache it.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Caching {
    /// Neither cached nor gathered. For anything both sides poll, where
    /// a stale read is a wrong answer rather than a slow one.
    Uncached,
    /// Writes gathered into whole transactions, reads uncached. For
    /// memory the processor fills and the device then reads once: a
    /// frame, a texture, a command buffer written and then rung.
    WriteCombining,
    /// Ordinary memory. For buffers the device fills and the processor
    /// reads repeatedly, where caching is worth having and the driver
    /// takes care of the ordering itself.
    WriteBack,
}

impl Caching {
    fn flags(self) -> PageTableFlags {
        let base = PageTableFlags::PRESENT | PageTableFlags::WRITABLE;
        match self {
            // Both bits: cache disabled.
            Caching::Uncached => {
                base | PageTableFlags::NO_CACHE | PageTableFlags::WRITE_THROUGH
            }
            // Mapped uncached, then made write-combining by `alloc` once
            // the pages exist. Write-combining is index 4 of the page
            // attribute table, which `memory.rs` programs; an index is
            // PAT*4 + PCD*2 + PWT, so index 4 is the PAT bit alone - bit
            // 7 of a 4 KiB entry, which the paging crate will not set
            // because one level up the same bit means "huge page". This
            // used to set PCD alone, which is index 2: UC-, uncached.
            Caching::WriteCombining => {
                base | PageTableFlags::NO_CACHE | PageTableFlags::WRITE_THROUGH
            }
            Caching::WriteBack => base,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Caching::Uncached => "uncached",
            Caching::WriteCombining => "write-combining",
            Caching::WriteBack => "write-back",
        }
    }
}

/// Memory a device can be given.
pub struct Buffer {
    /// Where the processor sees it.
    pub at: VirtAddr,
    /// Where the device sees it. The number that goes on the bus.
    pub phys: u64,
    pub len: usize,
    pub caching: Caching,
}

impl Buffer {
    /// The bytes, for the processor.
    ///
    /// # Safety
    /// Nothing stops a device writing these at the same time. That is
    /// the point of the memory and the reason it is not an ordinary
    /// slice: who may touch it when is the driver's business, and this
    /// cannot check it.
    pub unsafe fn bytes(&mut self) -> &mut [u8] {
        unsafe { core::slice::from_raw_parts_mut(self.at.as_mut_ptr(), self.len) }
    }
}

/// Takes a buffer of at least `bytes`, aligned to `align`.
///
/// Rounded up to whole pages, because caching is a property of a page
/// and handing out half of one would make the other half uncached for
/// whoever got it next.
pub fn alloc(
    bytes: usize,
    align: u64,
    caching: Caching,
    mapper: &mut impl Mapper<Size4KiB>,
) -> Option<Buffer> {
    use core::sync::atomic::Ordering;
    if bytes == 0 {
        return None;
    }
    let pages = (bytes as u64).div_ceil(4096);
    let len = (pages * 4096) as usize;

    let first = crate::memory::allocate_run(pages, align)?;
    let phys = first.start_address().as_u64();

    let at = WINDOW + NEXT.fetch_add(len as u64, Ordering::Relaxed);
    let flags = caching.flags();
    for page in 0..pages {
        let to: Page<Size4KiB> = Page::containing_address(VirtAddr::new(at + page * 4096));
        let from: PhysFrame<Size4KiB> =
            PhysFrame::containing_address(PhysAddr::new(phys + page * 4096));
        let mapped = unsafe {
            mapper.map_to(to, from, flags, &mut crate::memory::GlobalFrames)
        };
        match mapped {
            Ok(flush) => flush.flush(),
            Err(_) => return None,
        }
    }

    if caching == Caching::WriteCombining {
        unsafe {
            crate::memory::mark_write_combining(crate::memory::phys_offset(),
                                                VirtAddr::new(at), len);
        }
    }

    Some(Buffer {
        at: VirtAddr::new(at),
        phys,
        len,
        caching,
    })
}

/// Gives a buffer back.
///
/// Until channels could be made after boot, nothing here was ever given
/// back - a handful of buffers lived as long as the machine. A channel a
/// program opens and closes is not that, and neither is anything it
/// allocates. Unmapped first, with every core's translations dropped,
/// so no processor can still write through the old address; then the
/// frames go back one at a time. The address range is not reused - the
/// window is bumped, which is what keeps a stale pointer from landing in
/// someone else's buffer.
///
/// # Safety
/// The device must be done with it. Freeing memory a device still
/// writes is the one mistake here nothing will report.
pub unsafe fn free(buffer: Buffer, mapper: &mut impl Mapper<Size4KiB>) {
    use x86_64::structures::paging::FrameDeallocator;
    let pages = buffer.len as u64 / 4096;
    for page in 0..pages {
        let at: Page<Size4KiB> =
            Page::containing_address(buffer.at + page * 4096);
        if let Ok((_, flush)) = mapper.unmap(at) {
            flush.flush();
        }
    }
    crate::tlb::everything();
    for page in 0..pages {
        let frame: PhysFrame<Size4KiB> =
            PhysFrame::containing_address(PhysAddr::new(buffer.phys + page * 4096));
        unsafe { crate::memory::GlobalFrames.deallocate_frame(frame) };
    }
}

/// Checks that the address handed to a device is the address the
/// processor just wrote to.
///
/// This is the only thing about a DMA buffer that can be wrong in a way
/// nothing else notices. A mapping that points somewhere else still
/// reads back whatever was written through it - the processor is
/// consistent with itself either way - and the device then reads memory
/// nobody wrote. So the test writes through the virtual mapping and
/// reads back through the kernel's own view of physical memory, which is
/// a different path to the same bytes. If they agree, the physical
/// address is the right one.
///
/// Also checks the run is contiguous, by writing a different value in
/// each page and finding them in order behind the one physical address.
pub fn physical_address_is_real(mapper: &mut impl Mapper<Size4KiB>) -> bool {
    const PAGES: usize = 8;
    let Some(mut buffer) = alloc(PAGES * 4096, 4096, Caching::WriteBack, mapper) else {
        return false;
    };
    let phys_offset = crate::memory::phys_offset();

    unsafe {
        let bytes = buffer.bytes();
        for page in 0..PAGES {
            // A value that could not be there by accident, different per
            // page.
            let mark = 0x5A_u8.wrapping_add(page as u8 * 17);
            bytes[page * 4096] = mark;
            bytes[page * 4096 + 4095] = mark ^ 0xFF;
        }
    }

    // The same memory, reached the other way.
    for page in 0..PAGES {
        let through_physical =
            (phys_offset + buffer.phys + (page * 4096) as u64).as_ptr::<u8>();
        let mark = 0x5A_u8.wrapping_add(page as u8 * 17);
        let first = unsafe { through_physical.read_volatile() };
        let last = unsafe { through_physical.add(4095).read_volatile() };
        if first != mark || last != (mark ^ 0xFF) {
            crate::serial_println!(
                "  page {} of the buffer is not where it says: wanted {:#04x}/{:#04x}, \
found {:#04x}/{:#04x}",
                page, mark, mark ^ 0xFF, first, last
            );
            return false;
        }
    }
    true
}
